/* Web server for `web::` functions: HTTP/1.1 and WebSocket on one thread.
 *
 * The program asks for the next event and answers it. Between two events
 * this file reads from every connection that has something to say, using
 * epoll on Linux and poll elsewhere. Only complete requests and messages
 * reach the program, and answers are written without ever waiting for a slow
 * client. */
#ifdef _WIN32
typedef SOCKET socket_t;
#define NO_SOCKET INVALID_SOCKET
#define poll WSAPoll
#define MSG_NOSIGNAL 0
#define SHUT_WR SD_SEND
#define again() (WSAGetLastError() == WSAEWOULDBLOCK)
#define close_socket closesocket
#else
#include <arpa/inet.h>
#include <netdb.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <signal.h>
#include <sys/socket.h>
#include <sys/wait.h>
typedef int socket_t;
#define NO_SOCKET (-1)
#define again() (errno == EAGAIN || errno == EWOULDBLOCK || errno == EINTR)
#define close_socket close
#ifdef __linux__
#include <sys/epoll.h>
#include <sys/prctl.h>
#else
#include <poll.h>
#ifndef MSG_NOSIGNAL
#define MSG_NOSIGNAL 0
#endif
#endif
#endif

#define READ_SIZE 16384
#define MAX_HEAD (64 * 1024)
#define MAX_BODY ((size_t)16 * 1024 * 1024)
#define MAX_HEADERS 100
#define MAX_PARAMS 16
/* Stop taking requests from a client that does not read its answers. */
#define OUT_PAUSE (1024 * 1024)
#define OUT_LIMIT ((size_t)32 * 1024 * 1024)
#define HEAD_TIMEOUT 30000
#define IDLE_TIMEOUT 75000
#define PING_AFTER 30000
#define SOCKET_TIMEOUT 90000
#define DRAIN_TIME 2000

typedef struct conn {
    socket_t fd;
    uint32_t slot, generation;
    enum { HTTP, SOCKET_OPEN, DRAINING } kind;
    buf in, out;
    size_t in_start, scanned, out_start;
    int64_t last, since, sent; /* times of input, of a request's start, of output */
    bool queued, dirty, blocked, ended, close_after, gone, tell_closed;
    unsigned interest;
    struct conn *next_ready, *next_dirty;
    char ip[46];
    /* WebSocket */
    char *target;
    size_t target_len;
    buf message;
    int fragments; /* opcode of the message being collected, or 0 */
    struct conn *next_socket, *previous_socket;
} conn;

typedef struct {
    view name, value;
} header;

enum event { NOTHING, REQUEST, OPENING, MESSAGE, CLOSED, TICK };

/* The event that the program is handling. Views point into the connection's
 * input, which stays where it is until the next event. */
static struct {
    enum event event;
    conn *c;
    view method, target, path, query, body;
    header headers[MAX_HEADERS];
    size_t header_count;
    view param_names[MAX_PARAMS], params[MAX_PARAMS];
    size_t param_count;
    size_t consumed; /* input bytes behind this event */
    int status;
    buf extra; /* header lines set by the program */
    bool answered, keep, accept, accepted, other_method;
} cur;

static struct {
    bool listening, stopping, starved;
    socket_t fd;
    int64_t port, now, swept, second;
    char date[40];
    conn **conns;
    uint32_t slots, *free_slots, free_count, free_capacity;
    conn *ready, **ready_end, *dirty, *sockets;
    int64_t every, next_tick;
    buf decoded; /* path without %-codes */
    buf origins; /* allowed ones, each after a zero */
#ifdef __linux__
    int epoll;
#endif
} web = {.fd = NO_SOCKET};

static int worker_index;

static int64_t steady_ms(void) {
#ifdef _WIN32
    return (int64_t)GetTickCount64();
#else
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (int64_t)t.tv_sec * 1000 + t.tv_nsec / 1000000;
#endif
}

/* ----- connections ----- */

static size_t pending(const conn *c) {
    return c->out.n - c->out_start;
}

static view input(const conn *c) {
    return (view){c->in.p ? c->in.p + c->in_start : "", c->in.n - c->in_start};
}

static void enqueue(conn *c) {
    if (c->queued) return;
    c->queued = true;
    c->next_ready = NULL;
    *web.ready_end = c;
    web.ready_end = &c->next_ready;
}

/* Tell the system what to wait for: input unless the client owes us reading,
 * and room for output if the last write did not fit. */
static void update_interest(conn *c) {
    unsigned wanted = (c->ended || pending(c) > OUT_PAUSE ? 0 : 1u) | (c->blocked ? 2u : 0);
    if (wanted == c->interest || c->gone) return;
    c->interest = wanted;
#ifdef __linux__
    struct epoll_event e = {.events = (wanted & 1 ? EPOLLIN : 0) | (wanted & 2 ? EPOLLOUT : 0)};
    e.data.u64 = (uint64_t)c->generation << 32 | c->slot;
    epoll_ctl(web.epoll, EPOLL_CTL_MOD, c->fd, &e);
#endif
}

static void release(conn *c) {
    if (c->queued || c == cur.c) return; /* whoever holds it releases it */
    for (conn **d = &web.dirty; c->dirty && *d; d = &(*d)->next_dirty) {
        if (*d == c) {
            *d = c->next_dirty;
            break;
        }
    }
    web.conns[c->slot] = NULL;
    if (web.free_count == web.free_capacity) {
        web.free_capacity = web.free_capacity ? web.free_capacity * 2 : 64;
        web.free_slots = must(realloc(web.free_slots, web.free_capacity * sizeof *web.free_slots));
    }
    web.free_slots[web.free_count++] = c->slot;
    free(c->in.p);
    free(c->out.p);
    free(c->message.p);
    free(c->target);
    free(c);
}

/* Close the network side now. The program hears about WebSockets it accepted
 * before their memory is released. */
static void drop(conn *c) {
    if (c->gone) return;
    c->gone = true;
    close_socket(c->fd); /* also leaves epoll */
    c->fd = NO_SOCKET;
    if (c->kind == SOCKET_OPEN) {
        if (c->next_socket) c->next_socket->previous_socket = c->previous_socket;
        if (c->previous_socket) c->previous_socket->next_socket = c->next_socket;
        else web.sockets = c->next_socket;
        c->tell_closed = true;
        enqueue(c);
    }
    release(c);
}

static void flush(conn *c) {
    if (c->gone) return;
    if (pending(c)) db_save();
    while (pending(c)) {
        size_t n = pending(c);
        if (n > 1 << 30) n = 1 << 30;
        long sent = (long)send(c->fd, c->out.p + c->out_start, (int)n, MSG_NOSIGNAL);
        if (sent < 0) {
            if (!again()) {
                drop(c);
                return;
            }
#ifndef _WIN32
            if (errno == EINTR) continue;
#endif
            c->blocked = true;
            update_interest(c);
            return;
        }
        c->out_start += (size_t)sent;
        c->sent = web.now;
    }
    c->out.n = c->out_start = 0;
    c->blocked = false;
    if (c->out.cap > OUT_PAUSE) {
        free(c->out.p);
        c->out = (buf){0};
    }
    if (c->close_after && c->kind != DRAINING) {
        /* Closing with unread input would destroy the answer on its way. */
        if (c->ended) {
            drop(c);
            return;
        }
        shutdown(c->fd, SHUT_WR);
        if (c->kind == SOCKET_OPEN) {
            drop(c);
            return;
        }
        c->kind = DRAINING;
        c->since = web.now;
    }
    update_interest(c);
}

/* Write soon: before waiting, or now if there is a lot. */
static void flush_later(conn *c) {
    if (pending(c) > OUT_LIMIT) {
        drop(c);
    } else if (pending(c) > 256 * 1024 && !c->blocked) {
        flush(c);
    } else if (!c->dirty) {
        c->dirty = true;
        c->next_dirty = web.dirty;
        web.dirty = c;
    }
}

static void flush_dirty(void) {
    while (web.dirty) {
        conn *c = web.dirty;
        web.dirty = c->next_dirty;
        c->dirty = false;
        if (!c->blocked) flush(c);
    }
}

static void nonblocking(socket_t fd) {
#ifdef _WIN32
    u_long yes = 1;
    ioctlsocket(fd, FIONBIO, &yes);
#else
    fcntl(fd, F_SETFL, fcntl(fd, F_GETFL) | O_NONBLOCK);
    fcntl(fd, F_SETFD, FD_CLOEXEC);
#endif
}

static void watch_listener(bool on) {
    web.starved = !on;
#ifdef __linux__
    struct epoll_event e = {.events = on ? EPOLLIN : 0};
    e.data.u64 = UINT64_MAX;
    epoll_ctl(web.epoll, EPOLL_CTL_MOD, web.fd, &e);
#endif
}

static void accept_all(void) {
    static uint32_t generation;
    for (int i = 0; i < 256; i++) {
        struct sockaddr_storage address;
        socklen_t size = sizeof address;
        socket_t fd = accept(web.fd, (struct sockaddr *)&address, &size);
        if (fd == NO_SOCKET) {
#ifdef _WIN32
            if (WSAGetLastError() == WSAEMFILE) watch_listener(false);
#else
            /* Out of file handles: try again in a second. */
            if (errno == EMFILE || errno == ENFILE || errno == ENOBUFS || errno == ENOMEM) watch_listener(false);
#endif
            return;
        }
        nonblocking(fd);
        int yes = 1;
        setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, (const char *)&yes, sizeof yes);
#ifdef SO_NOSIGPIPE
        setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &yes, sizeof yes);
#endif
        conn *c = must(calloc(1, sizeof *c));
        c->fd = fd;
        c->generation = generation = (generation + 1) & 0x3fffffff;
        c->last = c->since = c->sent = web.now;
        c->interest = 1;
        getnameinfo((struct sockaddr *)&address, size, c->ip, sizeof c->ip, NULL, 0, NI_NUMERICHOST);
        if (web.free_count) {
            c->slot = web.free_slots[--web.free_count];
        } else {
            c->slot = web.slots++;
            if ((c->slot & (c->slot - 1)) == 0) {
                web.conns = must(realloc(web.conns, (c->slot ? (size_t)c->slot * 2 : 1) * sizeof *web.conns));
            }
        }
        web.conns[c->slot] = c;
#ifdef __linux__
        struct epoll_event e = {.events = EPOLLIN};
        e.data.u64 = (uint64_t)c->generation << 32 | c->slot;
        epoll_ctl(web.epoll, EPOLL_CTL_ADD, fd, &e);
#endif
    }
}

static void receive(conn *c) {
    if (c->kind == DRAINING) {
        char ignored[4096];
        long n = (long)recv(c->fd, ignored, sizeof ignored, 0);
        if (n == 0 || (n < 0 && !again())) drop(c);
        return;
    }
    if (c->in_start == c->in.n) {
        c->in.n = c->in_start = c->scanned = 0;
        if (c->in.cap > 1024 * 1024) {
            free(c->in.p);
            c->in = (buf){0};
        }
        c->since = web.now;
    } else if (c->in_start > READ_SIZE && c->in_start * 2 > c->in.n) {
        memmove(c->in.p, c->in.p + c->in_start, c->in.n - c->in_start);
        c->in.n -= c->in_start;
        c->in_start = 0;
    }
    char *into = room(&c->in, READ_SIZE);
    size_t space = c->in.cap - c->in.n;
    long n = (long)recv(c->fd, into, (int)(space > 1 << 20 ? 1 << 20 : space), 0);
    if (n < 0) {
        if (!again()) drop(c);
        return;
    }
    c->last = web.now;
    if (n == 0) {
        c->ended = true;
        update_interest(c);
    }
    c->in.n += (size_t)n;
    enqueue(c);
}

/* Drop clients that take too long, and keep WebSockets alive. */
static void sweep(void) {
    if (web.starved) watch_listener(true);
    for (uint32_t i = 0; i < web.slots; i++) {
        conn *c = web.conns[i];
        if (!c || c->gone || c == cur.c) continue;
        int64_t quiet = web.now - c->last;
        if (c->kind == DRAINING) {
            if (web.now - c->since > DRAIN_TIME) drop(c);
        } else if (pending(c)) {
            if (web.now - c->sent > IDLE_TIMEOUT && c->blocked) drop(c);
        } else if (c->kind == SOCKET_OPEN) {
            if (quiet > SOCKET_TIMEOUT) {
                drop(c);
            } else if (quiet > PING_AFTER) {
                put(&c->out, "\x89\0", 2);
                flush_later(c);
            }
        } else if (c->in.n > c->in_start ? web.now - c->since > HEAD_TIMEOUT + (int64_t)(c->in.n >> 6) : quiet > IDLE_TIMEOUT) {
            drop(c);
        }
    }
}

static void happened(conn *c, bool readable, bool writable) {
    if (writable && c->blocked) {
        c->blocked = false;
        flush(c);
        if (c->gone) return;
        if (!c->blocked) enqueue(c); /* it may have been paused */
    }
    if (readable) receive(c);
}

static void set_now(void) {
    web.now = steady_ms();
}

static void wait_for_events(void) {
    flush_dirty();
    if (web.ready) return;
    db_save();
    fflush(stdout);
    int64_t timeout = 1000;
    if (web.every) {
        int64_t left = web.next_tick - steady_ms();
        if (left < 0) left = 0;
        if (left < timeout) timeout = left;
    }
#ifdef __linux__
    struct epoll_event events[256];
    int n = epoll_wait(web.epoll, events, 256, (int)timeout);
    set_now();
    for (int i = 0; i < n; i++) {
        uint64_t id = events[i].data.u64;
        if (id == UINT64_MAX) {
            accept_all();
            continue;
        }
        conn *c = web.conns[(uint32_t)id];
        if (!c || c->generation != id >> 32 || c->gone) continue;
        unsigned e = events[i].events;
        if ((e & (EPOLLERR | EPOLLHUP)) && !(e & EPOLLIN)) {
            drop(c);
        } else {
            happened(c, (e & EPOLLIN) != 0, (e & EPOLLOUT) != 0);
        }
    }
#else
    static struct pollfd *polls;
    static size_t capacity;
    if (capacity < (size_t)web.slots + 1) {
        capacity = ((size_t)web.slots + 1) * 2;
        polls = must(realloc(polls, capacity * sizeof *polls));
        for (size_t i = 0; i < capacity; i++) polls[i] = (struct pollfd){0};
    }
    uint32_t count = web.slots;
    /* Entries stay in the order of slots; unused ones wait for nothing. */
    unsigned long used = 0;
    static uint32_t *owners;
    static size_t owner_capacity;
    if (owner_capacity < capacity) {
        owner_capacity = capacity;
        owners = must(realloc(owners, owner_capacity * sizeof *owners));
    }
    if (!web.starved) {
        owners[used] = UINT32_MAX;
        polls[used++] = (struct pollfd){.fd = web.fd, .events = POLLIN};
    }
    for (uint32_t i = 0; i < count; i++) {
        conn *c = web.conns[i];
        if (!c || c->gone) continue;
        owners[used] = i;
        polls[used++] = (struct pollfd){.fd = c->fd, .events = (short)((c->interest & 1 ? POLLIN : 0) | (c->interest & 2 ? POLLOUT : 0))};
    }
    int n = 0;
#ifdef _WIN32
    /* WSAPoll refuses an empty list. */
    if (!used) Sleep((DWORD)timeout);
    else
#endif
        n = poll(polls, used, (int)timeout);
    set_now();
    for (unsigned long i = 0; n > 0 && i < used; i++) {
        short e = polls[i].revents;
        if (!e) continue;
        if (owners[i] == UINT32_MAX) {
            accept_all();
            continue;
        }
        conn *c = web.conns[owners[i]];
        if (!c || c->gone) continue;
        if ((e & (POLLERR | POLLHUP | POLLNVAL)) && !(e & POLLIN)) {
            drop(c);
        } else {
            happened(c, (e & POLLIN) != 0, (e & POLLOUT) != 0);
        }
    }
#endif
    if (web.now - web.swept >= 1000) {
        web.swept = web.now;
        sweep();
    }
}

/* ----- answers ----- */

static const char *reason_of(int status) {
    switch (status) {
    case 200: return "OK";
    case 201: return "Created";
    case 202: return "Accepted";
    case 204: return "No Content";
    case 206: return "Partial Content";
    case 301: return "Moved Permanently";
    case 302: return "Found";
    case 303: return "See Other";
    case 304: return "Not Modified";
    case 307: return "Temporary Redirect";
    case 308: return "Permanent Redirect";
    case 400: return "Bad Request";
    case 401: return "Unauthorized";
    case 403: return "Forbidden";
    case 404: return "Not Found";
    case 405: return "Method Not Allowed";
    case 409: return "Conflict";
    case 410: return "Gone";
    case 413: return "Content Too Large";
    case 415: return "Unsupported Media Type";
    case 416: return "Range Not Satisfiable";
    case 422: return "Unprocessable Content";
    case 429: return "Too Many Requests";
    case 431: return "Request Header Fields Too Large";
    case 500: return "Internal Server Error";
    case 501: return "Not Implemented";
    case 503: return "Service Unavailable";
    case 505: return "HTTP Version Not Supported";
    default: return "Status";
    }
}

/* `Date: ...` for this second. */
static view date_line(void) {
    int64_t second = web.now / 1000;
    if (second != web.second || !web.date[0]) {
        static const char days[] = "SunMonTueWedThuFriSat", months[] = "JanFebMarAprMayJunJulAugSepOctNovDec";
        web.second = second;
        struct tm t = utc(clock_ms());
        snprintf(web.date, sizeof web.date, "Date: %.3s, %02d %.3s %04d %02d:%02d:%02d GMT\r\n", days + 3 * t.tm_wday, t.tm_mday,
                 months + 3 * t.tm_mon, (t.tm_year + 1900) % 10000, t.tm_hour, t.tm_min, t.tm_sec);
    }
    return (view){web.date, 37};
}

static view request_header(view name) {
    for (size_t i = 0; i < cur.header_count; i++) {
        if (same_word(cur.headers[i].name, name)) return cur.headers[i].value;
    }
    return (view){0};
}

static bool origin_allowed(view origin) {
    view list = {web.origins.p, web.origins.n};
    while (list.n) {
        view one = {list.p + 1, strlen(list.p + 1)};
        if (same(one, LIT("*")) || same_word(one, origin)) return true;
        list.p += one.n + 2, list.n -= one.n + 2;
    }
    return false;
}

/* The start of an answer to the current request, up to and including the
 * empty line. */
static void put_head(int status, view type, size_t length) {
    buf *out = &cur.c->out;
    char line[96];
    if (status == 200) {
        put_view(out, LIT("HTTP/1.1 200 OK\r\n"));
    } else {
        int n = snprintf(line, sizeof line, "HTTP/1.1 %d %s\r\n", status, reason_of(status));
        put(out, line, (size_t)n);
    }
    if (type.n) {
        put_view(out, LIT("Content-Type: "));
        put_view(out, type);
        put_view(out, LIT("\r\n"));
    }
    if (status != 204 && status != 304) {
        put_view(out, LIT("Content-Length: "));
        put_int(out, (int64_t)length);
        put_view(out, LIT("\r\n"));
    }
    put_view(out, date_line());
    if (!cur.keep) put_view(out, LIT("Connection: close\r\n"));
    if (web.origins.n) {
        view origin = request_header(LIT("origin"));
        if (origin.n && origin_allowed(origin)) {
            put_view(out, LIT("Access-Control-Allow-Origin: "));
            put_view(out, origin);
            put_view(out, LIT("\r\nVary: Origin\r\n"));
        }
    }
    put_view(out, (view){cur.extra.p, cur.extra.n});
    put_view(out, LIT("X-Content-Type-Options: nosniff\r\n\r\n"));
}

static bool is_head(void) {
    return same(cur.method, LIT("HEAD"));
}

static void answer(int status, view type, view body) {
    cur.answered = true;
    if (cur.c->gone) return;
    put_head(status, type, body.n);
    if (!is_head() && status != 204 && status != 304) put_view(&cur.c->out, body);
}

/* An answer from the program. */
static void respond(view type, view body, AT) {
    if ((cur.event != REQUEST && cur.event != OPENING) || !cur.c) fail_with("there is no request to answer", at);
    if (cur.answered || cur.accepted) fail_with("this request was already answered", at);
    answer(cur.status, type, body);
}

static void plain_answer(int status) {
    const char *reason = reason_of(status);
    answer(status, LIT("text/plain; charset=utf-8"), (view){reason, strlen(reason)});
}

/* ----- WebSocket ----- */

static uint32_t rotate(uint32_t x, int by) {
    return x << by | x >> (32 - by);
}

/* The answer that proves a WebSocket handshake was understood: base64 of the
 * SHA-1 of the key and a fixed text. */
static void socket_proof(view key, char out[28]) {
    unsigned char block[128] = {0}, digest[21] = {0};
    static const char magic[] = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
    memcpy(block, key.p, 24);
    memcpy(block + 24, magic, 36);
    block[60] = 0x80;
    block[126] = 480 >> 8;
    block[127] = 480 & 255;
    uint32_t h[5] = {0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0};
    for (int part = 0; part < 2; part++) {
        uint32_t w[80], a = h[0], b = h[1], c = h[2], d = h[3], e = h[4];
        for (int i = 0; i < 16; i++) {
            const unsigned char *p = block + part * 64 + i * 4;
            w[i] = (uint32_t)p[0] << 24 | (uint32_t)p[1] << 16 | (uint32_t)p[2] << 8 | p[3];
        }
        for (int i = 16; i < 80; i++) w[i] = rotate(w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16], 1);
        for (int i = 0; i < 80; i++) {
            uint32_t f = i < 20 ? ((b & c) | (~b & d)) + 0x5A827999
                : i < 40        ? (b ^ c ^ d) + 0x6ED9EBA1
                : i < 60        ? ((b & c) | (b & d) | (c & d)) + 0x8F1BBCDC
                                : (b ^ c ^ d) + 0xCA62C1D6;
            uint32_t next = rotate(a, 5) + f + e + w[i];
            e = d, d = c, c = rotate(b, 30), b = a, a = next;
        }
        h[0] += a, h[1] += b, h[2] += c, h[3] += d, h[4] += e;
    }
    for (int i = 0; i < 20; i++) digest[i] = (unsigned char)(h[i / 4] >> (24 - i % 4 * 8));
    static const char letters[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    for (int i = 0; i < 7; i++) {
        const unsigned char *p = digest + i * 3;
        out[i * 4] = letters[p[0] >> 2];
        out[i * 4 + 1] = letters[(p[0] & 3) << 4 | p[1] >> 4];
        out[i * 4 + 2] = letters[(p[1] & 15) << 2 | p[2] >> 6];
        out[i * 4 + 3] = letters[p[2] & 63];
    }
    out[27] = '=';
}

static bool valid_utf8(view v) {
    const unsigned char *p = (const unsigned char *)v.p, *end = p + v.n;
    while (p < end) {
        if (end - p >= 8) {
            uint64_t word;
            memcpy(&word, p, 8);
            if (!(word & 0x8080808080808080u)) {
                p += 8;
                continue;
            }
        }
        unsigned c = *p;
        int more = c < 0x80 ? 0 : c >= 0xC2 && c < 0xE0 ? 1 : c >= 0xE0 && c < 0xF0 ? 2 : c >= 0xF0 && c < 0xF5 ? 3 : -1;
        if (more < 0 || end - p <= more) return false;
        for (int i = 1; i <= more; i++) {
            if ((p[i] & 0xC0) != 0x80) return false;
        }
        if ((c == 0xE0 && p[1] < 0xA0) || (c == 0xED && p[1] > 0x9F) || (c == 0xF0 && p[1] < 0x90) || (c == 0xF4 && p[1] > 0x8F)) {
            return false;
        }
        p += more + 1;
    }
    return true;
}

static size_t frame_head(unsigned char head[10], int opcode, size_t n) {
    head[0] = (unsigned char)(0x80 | opcode);
    if (n < 126) {
        head[1] = (unsigned char)n;
        return 2;
    }
    if (n < 65536) {
        head[1] = 126;
        head[2] = (unsigned char)(n >> 8);
        head[3] = (unsigned char)n;
        return 4;
    }
    head[1] = 127;
    for (int i = 0; i < 8; i++) head[2 + i] = (unsigned char)((uint64_t)n >> (56 - 8 * i));
    return 10;
}

static void put_frame(conn *c, int opcode, view v) {
    unsigned char head[10];
    size_t n = frame_head(head, opcode, v.n);
    put(&c->out, head, n);
    put_view(&c->out, v);
}

/* Say goodbye and close once that is written. */
static void close_socket_with(conn *c, int code) {
    if (c->close_after || c->gone) return;
    char reason[2] = {(char)(code >> 8), (char)code};
    put_frame(c, 8, (view){reason, 2});
    c->close_after = true;
    flush_later(c);
}

/* Complete the handshake of the connection that is being opened. */
static void accept_socket(void) {
    conn *c = cur.c;
    if (cur.accepted || cur.answered || !cur.accept || c->gone) return;
    cur.accepted = true;
    char proof[28];
    socket_proof(request_header(LIT("sec-websocket-key")), proof);
    put_view(&c->out, LIT("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: "));
    put(&c->out, proof, sizeof proof);
    put_view(&c->out, LIT("\r\n"));
    put_view(&c->out, (view){cur.extra.p, cur.extra.n});
    put_view(&c->out, LIT("\r\n"));
    c->target = c_string(cur.target);
    c->target_len = cur.target.n;
    c->kind = SOCKET_OPEN;
    c->previous_socket = NULL;
    c->next_socket = web.sockets;
    if (web.sockets) web.sockets->previous_socket = c;
    web.sockets = c;
    flush_later(c);
}

static void set_target(view target) {
    cur.target = target;
    const char *mark = memchr(target.p, '?', target.n);
    cur.path = (view){target.p, mark ? (size_t)(mark - target.p) : target.n};
    cur.query = mark ? (view){mark + 1, target.n - cur.path.n - 1} : LIT("");
}

static void socket_event(conn *c, enum event event, view body) {
    cur.event = event;
    cur.c = c;
    cur.body = body;
    cur.method = LIT("");
    set_target((view){c->target, c->target_len});
}

/* Take the next message out of the input. 1: an event, 0: nothing yet. */
static int read_frame(conn *c) {
    for (;;) {
        view in = input(c);
        if (in.n < 2 || c->close_after) return 0;
        const unsigned char *p = (const unsigned char *)in.p;
        int opcode = p[0] & 15;
        bool final = p[0] >> 7, control = opcode >= 8;
        uint64_t n = p[1] & 127;
        size_t head = 2;
        if ((p[0] & 0x70) || !(p[1] & 0x80) || (opcode > 2 && opcode < 8) || opcode > 10 || (control && (!final || n > 125))) {
            close_socket_with(c, 1002);
            return 0;
        }
        if (n >= 126) {
            size_t bytes = n == 126 ? 2 : 8;
            if (in.n < 2 + bytes) return 0;
            n = 0;
            for (size_t i = 0; i < bytes; i++) n = n << 8 | p[2 + i];
            head += bytes;
        }
        if (n > MAX_BODY || c->message.n + n > MAX_BODY) {
            close_socket_with(c, 1009);
            return 0;
        }
        head += 4;
        if (in.n < head + n) return 0;
        unsigned char *data = (unsigned char *)c->in.p + c->in_start + head, mask[8];
        memcpy(mask, data - 4, 4);
        memcpy(mask + 4, mask, 4);
        uint64_t wide;
        memcpy(&wide, mask, 8);
        size_t i = 0;
        for (; i + 8 <= n; i += 8) {
            uint64_t word;
            memcpy(&word, data + i, 8);
            word ^= wide;
            memcpy(data + i, &word, 8);
        }
        for (; i < n; i++) data[i] ^= mask[i & 7];
        view body = {(const char *)data, (size_t)n};
        size_t whole = head + (size_t)n;
        if (control) {
            c->in_start += whole;
            if (opcode == 9) {
                put_frame(c, 10, body);
                flush_later(c);
            } else if (opcode == 8) {
                close_socket_with(c, 1000);
                return 0;
            }
            if (c->gone) return 0;
            continue;
        }
        if ((opcode == 0) != (c->fragments != 0)) {
            close_socket_with(c, 1002);
            return 0;
        }
        if (opcode) c->fragments = opcode;
        if (!final || opcode == 0) {
            put_view(&c->message, body);
            c->in_start += whole;
            if (!final) continue;
            body = (view){c->message.p ? c->message.p : "", c->message.n};
            whole = 0;
        }
        bool text = c->fragments == 1;
        c->fragments = 0;
        if (text && !valid_utf8(body)) {
            close_socket_with(c, 1007);
            return 0;
        }
        socket_event(c, MESSAGE, body);
        cur.consumed = whole;
        return 1;
    }
}

/* ----- requests ----- */

static bool token_char(char c) {
    return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || (c && strchr("!#$%&'*+-.^_`|~", c));
}

/* Whether a comma-separated header has this word. */
static bool lists(view value, view word) {
    while (value.n) {
        const char *comma = memchr(value.p, ',', value.n);
        size_t n = comma ? (size_t)(comma - value.p) : value.n;
        if (same_word(trimmed((view){value.p, n}), word)) return true;
        value.p += n + (comma != NULL), value.n -= n + (comma != NULL);
    }
    return false;
}

/* Undo chunked encoding in place. 1: complete, 0: not yet, -1: broken,
 * -2: too long. */
static int read_chunks(char *start, size_t n, view *body, size_t *consumed) {
    size_t from = 0, to = 0;
    for (int pass = 0; pass < 2; pass++) {
        /* First see whether all of it is there, then move it. */
        from = to = 0;
        for (;;) {
            size_t size = 0, digits = 0;
            while (from < n && hex_digit(start[from]) >= 0) {
                if (++digits > 8) return -2;
                size = size * 16 + (size_t)hex_digit(start[from++]);
            }
            size_t line = from;
            while (from < n && start[from] != '\n') from++;
            if (from == n) return n - line > 1024 ? -1 : 0;
            if (!digits || from == line || start[from - 1] != '\r') return -1;
            if (start[line] != '\r' && start[line] != ';' && start[line] != ' ') return -1;
            from++;
            if (!size) break;
            if (to + size > MAX_BODY) return -2;
            if (n - from < size + 2) return 0;
            if (start[from + size] != '\r' || start[from + size + 1] != '\n') return -1;
            if (pass) memmove(start + to, start + from, size);
            from += size + 2, to += size;
        }
        /* Trailers, up to an empty line. */
        for (;;) {
            size_t line = from;
            while (from < n && start[from] != '\n') from++;
            if (from == n) return n - line > 8192 ? -1 : 0;
            from++;
            if (from - line == 2 && start[line] == '\r') break;
            if (from - line < 2) return -1;
        }
    }
    *body = (view){start, to};
    *consumed = from;
    return 1;
}

static void clear_event(void) {
    cur.c = NULL;
    cur.event = NOTHING;
    cur.consumed = cur.header_count = cur.param_count = cur.extra.n = 0;
    cur.status = 200;
    cur.answered = cur.accept = cur.accepted = cur.other_method = false;
    cur.body = cur.method = cur.target = cur.path = cur.query = LIT("");
}

/* Refuse a request that cannot be understood, and the connection with it. */
static int refuse(conn *c, int status) {
    cur.c = c;
    cur.event = REQUEST;
    cur.keep = false;
    cur.header_count = 0;
    cur.method = LIT("");
    plain_answer(status);
    c->close_after = true;
    c->in_start = c->in.n;
    return 0;
}

/* Take the next request out of the input. 1: an event, 0: nothing yet. */
static int read_request(conn *c) {
    /* Clients may put empty lines between requests. */
    while (c->in_start < c->in.n && (c->in.p[c->in_start] == '\r' || c->in.p[c->in_start] == '\n')) c->in_start++;
    view in = input(c);
    if (!in.n) return 0;
    size_t from = c->scanned > c->in_start + 3 ? c->scanned - c->in_start - 3 : 0;
    const char *stop = find_bytes((view){in.p + from, in.n - from}, LIT("\r\n\r\n"));
    if (!stop) {
        c->scanned = c->in.n;
        return in.n > MAX_HEAD ? refuse(c, 431) : 0;
    }
    size_t head = (size_t)(stop - in.p) + 4;
    if (head > MAX_HEAD) return refuse(c, 431);

    /* Request line. */
    const char *p = in.p, *line = memchr(p, '\r', head);
    const char *space = memchr(p, ' ', (size_t)(line - p));
    if (!space || line[1] != '\n') return refuse(c, 400);
    cur.method = (view){p, (size_t)(space - p)};
    for (const char *m = p; m < space; m++) {
        if (!token_char(*m)) return refuse(c, 400);
    }
    const char *target = space + 1, *second = memchr(target, ' ', (size_t)(line - target));
    if (!second || line - second != 9 || memcmp(second + 1, "HTTP/", 5)) return refuse(c, 400);
    if (memcmp(second + 6, "1.", 2)) return refuse(c, 505);
    bool old = second[8] == '0';
    view t = {target, (size_t)(second - target)};
    for (size_t i = 0; i < t.n; i++) {
        if ((unsigned char)t.p[i] <= 0x20 || t.p[i] == 0x7f) return refuse(c, 400);
    }
    if (t.n > 7 && same_word((view){t.p, 7}, LIT("http://"))) {
        const char *slash = memchr(t.p + 7, '/', t.n - 7);
        t = slash ? (view){slash, t.n - (size_t)(slash - t.p)} : LIT("/");
    }
    if (!t.n || (t.p[0] != '/' && !same(t, LIT("*")))) return refuse(c, 400);

    /* Headers. */
    cur.header_count = 0;
    view length = {0}, coding = {0}, connection = {0}, upgrade = {0}, expect = {0};
    int hosts = 0;
    for (p = line + 2; p < stop + 2;) {
        const char *end = memchr(p, '\n', (size_t)(stop + 2 - p));
        if (!end || end == p || end[-1] != '\r') return refuse(c, 400);
        const char *colon = p;
        while (token_char(*colon)) colon++;
        if (*colon != ':' || colon == p) return refuse(c, 400);
        view name = {p, (size_t)(colon - p)}, value = trimmed((view){colon + 1, (size_t)(end - colon - 2)});
        for (size_t i = 0; i < value.n; i++) {
            if ((unsigned char)value.p[i] < 0x20 && value.p[i] != '\t') return refuse(c, 400);
        }
        if (cur.header_count == MAX_HEADERS) return refuse(c, 431);
        cur.headers[cur.header_count++] = (header){name, value};
        switch (name.n) {
        case 4: hosts += same_word(name, LIT("host")); break;
        case 6: if (same_word(name, LIT("expect"))) expect = value; break;
        case 7: if (same_word(name, LIT("upgrade"))) upgrade = value; break;
        case 10: if (same_word(name, LIT("connection"))) connection = value; break;
        case 14:
            if (same_word(name, LIT("content-length"))) {
                /* Two lengths mean that someone before us may disagree on
                   where this request ends. */
                if (length.p && !same(length, value)) return refuse(c, 400);
                length = value;
            }
            break;
        case 17:
            if (same_word(name, LIT("transfer-encoding"))) {
                if (coding.p) return refuse(c, 400);
                coding = value;
            }
            break;
        default: break;
        }
        p = end + 1;
    }
    if (hosts > 1 || (!hosts && !old)) return refuse(c, 400);

    /* Body. */
    size_t after = c->in_start + head;
    cur.body = LIT("");
    cur.consumed = head;
    bool waiting = false;
    if (coding.p) {
        if (length.p || old) return refuse(c, 400);
        if (!same_word(coding, LIT("chunked"))) return refuse(c, 501);
        size_t used;
        int state = read_chunks(c->in.p + after, c->in.n - after, &cur.body, &used);
        if (state == -1) return refuse(c, 400);
        if (state == -2 || (!state && c->in.n - after > MAX_BODY + MAX_BODY / 4)) return refuse(c, 413);
        waiting = !state;
        if (state) cur.consumed += used;
    } else if (length.p) {
        int64_t n;
        if (!length.n || length.p[0] < '0' || length.p[0] > '9' || !parse_int(length, &n)) return refuse(c, 400);
        if ((uint64_t)n > MAX_BODY) return refuse(c, 413);
        waiting = c->in.n - after < (size_t)n;
        cur.body = (view){c->in.p + after, waiting ? 0 : (size_t)n};
        cur.consumed += (size_t)n;
    }
    if (waiting) {
        if (expect.n && c->in.n == after && !pending(c)) {
            if (!same_word(expect, LIT("100-continue"))) return refuse(c, 400);
            put_view(&c->out, LIT("HTTP/1.1 100 Continue\r\n\r\n"));
        }
        /* The head is read again once more has come. */
        return 0;
    }
    cur.c = c;
    cur.event = REQUEST;
    cur.keep = old ? lists(connection, LIT("keep-alive")) : !connection.p || !lists(connection, LIT("close"));
    set_target(t);

    if (upgrade.p && lists(upgrade, LIT("websocket")) && lists(connection, LIT("upgrade"))) {
        view key = request_header(LIT("sec-websocket-key")), origin = request_header(LIT("origin"));
        if (!same(cur.method, LIT("GET")) || key.n != 24 || !same(request_header(LIT("sec-websocket-version")), LIT("13"))) {
            return refuse(c, 400);
        }
        /* Browsers let any website open a WebSocket with the visitor's
           cookies, so only pages of this server are welcome by default. */
        if (origin.n) {
            const char *host = find_bytes(origin, LIT("://"));
            view from_host = host ? (view){host + 3, origin.n - (size_t)(host + 3 - origin.p)} : origin;
            if (!same_word(from_host, request_header(LIT("host"))) && !origin_allowed(origin)) return refuse(c, 403);
        }
        cur.event = OPENING;
        cur.keep = false;
    } else if (web.origins.n && same(cur.method, LIT("OPTIONS")) && request_header(LIT("access-control-request-method")).n) {
        /* A browser asks whether a page of another site may send this. */
        view origin = request_header(LIT("origin")), headers = request_header(LIT("access-control-request-headers"));
        if (origin_allowed(origin)) {
            put_view(&cur.extra, LIT("Access-Control-Allow-Methods: GET, POST, PUT, PATCH, DELETE\r\nAccess-Control-Max-Age: 600\r\n"));
            if (headers.n) {
                put_view(&cur.extra, LIT("Access-Control-Allow-Headers: "));
                put_view(&cur.extra, headers);
                put_view(&cur.extra, LIT("\r\n"));
            }
            answer(204, LIT(""), LIT(""));
        }
    }
    return 1;
}

/* Close the books on the event that the program just handled. */
static void finish(void) {
    conn *c = cur.c;
    if (c) {
        if (!c->gone) {
            if (cur.event == OPENING) accept_socket();
            if ((cur.event == REQUEST || cur.event == OPENING) && !cur.answered && !cur.accepted) {
                plain_answer(cur.other_method ? 405 : 404);
            }
            if ((cur.event == REQUEST || cur.event == OPENING) && !cur.accepted && !cur.keep) c->close_after = true;
            if (cur.event == MESSAGE && !cur.consumed) {
                c->message.n = 0;
                if (c->message.cap > 1024 * 1024) {
                    free(c->message.p);
                    c->message = (buf){0};
                }
            }
            c->in_start += cur.consumed;
            c->since = web.now;
        }
        cur.c = NULL;
        if (!c->gone) enqueue(c);
        release(c);
    }
    clear_event();
}

/* Look for the next event of one connection. */
static bool advance(conn *c) {
    if (c->gone) {
        if (c->tell_closed) {
            c->tell_closed = false;
            socket_event(c, CLOSED, LIT(""));
            return true;
        }
        release(c);
        return false;
    }
    if (c->kind == DRAINING) return false;
    if (pending(c) > OUT_PAUSE && !c->blocked) flush(c);
    if (c->gone) return false;
    if (!c->close_after && pending(c) <= OUT_PAUSE) {
        if (c->kind == SOCKET_OPEN ? read_frame(c) : read_request(c)) return true;
        clear_event();
        if (c->gone) return false;
    }
    if (c->ended && pending(c) <= OUT_PAUSE) c->close_after = true;
    if (!c->blocked) flush(c);
    return false;
}

#ifndef _WIN32
static void stop_signal(int signal) {
    (void)signal;
    web.stopping = true;
}
#endif

/* The program is about to stop with a panic: tell the client that waits. */
static void answer_panic(void) {
    if (cur.c && !cur.c->gone && (cur.event == REQUEST || cur.event == OPENING) && !cur.answered && !cur.accepted) {
        cur.extra.n = 0;
        cur.keep = false;
        plain_answer(500);
        flush(cur.c);
    }
}

int64_t qore_web_next(AT) {
    FIRST_THREAD(at);
    if (!web.listening) fail_with("call web::listen before web::next", at);
    finish();
    for (;;) {
        if (web.stopping) {
            for (uint32_t i = 0; i < web.slots; i++) {
                if (web.conns[i]) flush(web.conns[i]);
            }
            db_save();
            return 0;
        }
        while (web.ready) {
            conn *c = web.ready;
            web.ready = c->next_ready;
            if (!web.ready) web.ready_end = &web.ready;
            c->queued = false;
            if (!advance(c)) continue;
            if (cur.answered) {
                finish();
                continue;
            }
            return 1;
        }
        if (web.every && steady_ms() >= web.next_tick) {
            /* Ticks that were missed are not made up for. */
            int64_t now = steady_ms();
            web.next_tick += web.every;
            if (web.next_tick <= now) web.next_tick = now + web.every;
            cur.event = TICK;
            return 1;
        }
        wait_for_events();
    }
}

/* Linux spreads connections over the sockets that listen on one port. Others,
   such as macOS, give all of them to one, so there the workers share a socket
   that is made before they start. It is bound by the first that listens. */
#if !defined __linux__ && !defined _WIN32
#define QORE_ONE_SOCKET 1
static int web_shared[2] = {NO_SOCKET, NO_SOCKET};
#endif

void qore_web_listen(int64_t port, AT) {
    FIRST_THREAD(at);
    if (web.listening) fail_with("web::listen was already called", at);
    if (port < 0 || port > 65535) fail_with("a port is a number from 0 to 65535", at);
#ifdef _WIN32
    WSADATA data;
    if (WSAStartup(MAKEWORD(2, 2), &data)) fail_with("cannot start networking", at);
#endif
    /* Other computers can connect only if the person who runs the program
       says so. */
    const char *host = getenv("HOST");
    if (!host || !*host) host = "127.0.0.1";
    char number[8];
    snprintf(number, sizeof number, "%d", (int)port);
    struct addrinfo wanted = {.ai_flags = AI_PASSIVE | AI_NUMERICHOST, .ai_socktype = SOCK_STREAM}, *found = NULL;
    if (strcmp(host, "localhost") == 0) host = "127.0.0.1";
    if (getaddrinfo(host, number, &wanted, &found) || !found) {
        /* Some systems set HOST to the computer's name. */
        if (getaddrinfo("127.0.0.1", number, &wanted, &found) || !found) fail_with("cannot find an address to listen on", at);
    }
#ifdef QORE_ONE_SOCKET
    web.fd = db.shared ? web_shared[found->ai_family == AF_INET6] : socket(found->ai_family, SOCK_STREAM, 0);
#else
    web.fd = socket(found->ai_family, SOCK_STREAM, 0);
#endif
    int yes = 1;
#ifdef _WIN32
    setsockopt(web.fd, SOL_SOCKET, SO_EXCLUSIVEADDRUSE, (const char *)&yes, sizeof yes);
#else
    setsockopt(web.fd, SOL_SOCKET, SO_REUSEADDR, &yes, sizeof yes);
#if defined SO_REUSEPORT && !defined QORE_ONE_SOCKET
    if (db.shared) setsockopt(web.fd, SOL_SOCKET, SO_REUSEPORT, &yes, sizeof yes);
#endif
#endif
    bool bound = web.fd != NO_SOCKET && !bind(web.fd, found->ai_addr, (socklen_t)found->ai_addrlen);
#ifdef QORE_ONE_SOCKET
    /* Another worker came first. */
    if (!bound && db.shared && web.fd != NO_SOCKET && errno == EINVAL) bound = true;
#endif
    if (!bound || listen(web.fd, 4096)) {
        char message[120];
#ifdef _WIN32
        int code = WSAGetLastError();
        const char *why = code == WSAEADDRINUSE || code == WSAEACCES ? "the port is in use" : "the system refused";
#else
        const char *why = strerror(errno);
#endif
        snprintf(message, sizeof message, "cannot listen on port %d: %s", (int)port, why);
        fail_with(message, at);
    }
    freeaddrinfo(found);
    struct sockaddr_storage address;
    socklen_t size = sizeof address;
    getsockname(web.fd, (struct sockaddr *)&address, &size);
    web.port = ntohs(address.ss_family == AF_INET6 ? ((struct sockaddr_in6 *)&address)->sin6_port
                                                   : ((struct sockaddr_in *)&address)->sin_port);
    nonblocking(web.fd);
#ifdef __linux__
    web.epoll = epoll_create1(EPOLL_CLOEXEC);
    struct epoll_event e = {.events = EPOLLIN};
    e.data.u64 = UINT64_MAX;
    if (web.epoll < 0 || epoll_ctl(web.epoll, EPOLL_CTL_ADD, web.fd, &e)) fail_with("cannot wait for connections", at);
#endif
#ifndef _WIN32
    /* Finish cleanly the first time, and at once the second time. */
    struct sigaction action = {0};
    action.sa_handler = stop_signal;
    action.sa_flags = (int)SA_RESETHAND;
    sigaction(SIGINT, &action, NULL);
    sigaction(SIGTERM, &action, NULL);
#endif
    web.ready_end = &web.ready;
    web.listening = true;
    set_now();
    clear_event();
    qore_on_fail = answer_panic;
}

/* ----- workers ----- */

#ifndef _WIN32
static void worker_ended(int number) { (void)number; }
#endif

void qore_web_workers(int64_t count, AT) {
    FIRST_THREAD(at);
    if (web.listening) fail_with("call web::workers before web::listen", at);
    if (count < 0 || count > 1024) fail_with("web::workers takes a number from 0 to 1024", at);
#ifdef _WIN32
    (void)at;
#else
    if (count == 0) count = sysconf(_SC_NPROCESSORS_ONLN);
    if (count > 1 && (db.file || db.count)) db.shared = true, db_check(at);
    db.shared = count > 1;
    fflush(stdout);
#ifdef QORE_ONE_SOCKET
    if (db.shared) web_shared[0] = socket(AF_INET, SOCK_STREAM, 0), web_shared[1] = socket(AF_INET6, SOCK_STREAM, 0);
#endif
    pid_t *workers = must(calloc((size_t)count, sizeof *workers));
    int64_t *started = must(calloc((size_t)count, sizeof *started));
    /* Signals that arrive while a worker starts are kept for later. */
    sigset_t stops, before;
    sigemptyset(&stops);
    sigaddset(&stops, SIGINT);
    sigaddset(&stops, SIGTERM);
    sigaddset(&stops, SIGCHLD);
    sigprocmask(SIG_BLOCK, &stops, &before);
    /* macOS only keeps this signal for later if something handles it. */
    signal(SIGCHLD, worker_ended);
    int status = 0;
    int64_t alive = 0;
    bool stopping = false;
    for (int64_t i = 0; i < count; i++) workers[i] = 0;
    for (;;) {
        for (int64_t i = 0; i < count && !stopping; i++) {
            if (workers[i]) continue;
            /* A worker that cannot run for a second waits before the next try. */
            if (started[i] && steady_ms() - started[i] < 1000) usleep(300000);
            started[i] = steady_ms();
            pid_t parent = getpid(), pid = fork();
            if (pid < 0) fail_with("cannot start a worker", at);
            if (pid == 0) {
#ifdef __linux__
                prctl(PR_SET_PDEATHSIG, SIGTERM);
                if (getppid() != parent) _exit(0);
#else
                (void)parent;
#endif
                signal(SIGCHLD, SIG_DFL);
                sigprocmask(SIG_SETMASK, &before, NULL);
                free(workers);
                free(started);
                worker_index = (int)i;
                return;
            }
            workers[i] = pid;
            alive++;
        }
        if (!alive) exit(status);
        int got = 0;
        sigwait(&stops, &got);
        if (got != SIGCHLD) {
            stopping = true;
            for (int64_t i = 0; i < count; i++) {
                if (workers[i]) kill(workers[i], SIGTERM);
            }
            continue;
        }
        int result;
        pid_t pid;
        while ((pid = waitpid(-1, &result, WNOHANG)) > 0) {
            for (int64_t i = 0; i < count; i++) {
                if (workers[i] != pid) continue;
                alive--;
                workers[i] = 0;
                if (WIFEXITED(result) && WEXITSTATUS(result) == 0) stopping = true;
                else if (!stopping) fprintf(stderr, "qore: worker %d stopped; starting another\n", (int)i);
            }
        }
        if (stopping) {
            /* One worker finished, so the program is over. */
            for (int64_t i = 0; i < count; i++) {
                if (workers[i]) kill(workers[i], SIGTERM);
            }
        }
    }
#endif
}

int64_t qore_web_worker(AT) {
    FIRST_THREAD(at);
    (void)at;
    return worker_index;
}

int64_t qore_web_port(AT) {
    FIRST_THREAD(at);
    (void)at;
    return web.port;
}

void qore_web_stop(AT) {
    FIRST_THREAD(at);
    (void)at;
    web.stopping = true;
}

void qore_web_every(int64_t ms, AT) {
    FIRST_THREAD(at);
    if (ms < 1) fail_with("web::every needs at least 1 millisecond", at);
    web.every = ms;
    web.next_tick = steady_ms() + ms;
}

int64_t qore_web_tick(AT) {
    FIRST_THREAD(at);
    (void)at;
    return cur.event == TICK;
}

void qore_web_allow(STR(origin), AT) {
    FIRST_THREAD(at);
    view v = VIEW(origin);
    if (!v.n || memchr(v.p, 0, v.n)) fail_with("web::allow needs an origin such as `https://example.com`, or `*`", at);
    put(&web.origins, "", 1);
    put_view(&web.origins, v);
    put(&web.origins, "", 1);
}

/* ----- routes ----- */

/* Whether a part of a path, which may have %-codes, is this text. */
static bool part_is(view part, view wanted, bool plus) {
    if (!memchr(part.p, '%', part.n) && !(plus && memchr(part.p, '+', part.n))) return same(part, wanted);
    buf plain = {0};
    url_decode(&plain, part, plus);
    bool result = same((view){plain.p ? plain.p : "", plain.n}, wanted);
    free(plain.p);
    return result;
}

/* `/users/:id` has a parameter, `/files/ *rest` takes everything left. */
static bool path_is(view pattern) {
    view path = cur.path;
    if (same(pattern, path)) {
        cur.param_count = 0;
        return true;
    }
    size_t count = 0;
    for (;;) {
        if (!pattern.n || !path.n || pattern.p[0] != '/' || path.p[0] != '/') return !pattern.n && !path.n && (cur.param_count = count, true);
        pattern.p++, pattern.n--, path.p++, path.n--;
        const char *slash = memchr(pattern.p, '/', pattern.n);
        view want = {pattern.p, slash ? (size_t)(slash - pattern.p) : pattern.n};
        slash = memchr(path.p, '/', path.n);
        view have = {path.p, slash ? (size_t)(slash - path.p) : path.n};
        if (want.n && (want.p[0] == ':' || want.p[0] == '*')) {
            if (want.p[0] == '*') have = path;
            if (!have.n && want.p[0] == ':') return false;
            if (count == MAX_PARAMS) return false;
            cur.param_names[count] = (view){want.p + 1, want.n - 1};
            cur.params[count++] = have;
            if (want.p[0] == '*') {
                cur.param_count = count;
                return true;
            }
        } else if (!part_is(have, want, false)) {
            return false;
        }
        pattern.p += want.n, pattern.n -= want.n;
        path.p += have.n, path.n -= have.n;
    }
}

static int64_t route(view method, view pattern) {
    if (cur.event != REQUEST || cur.answered || !path_is(pattern)) return 0;
    if (same(method, cur.method) || (is_head() && same(method, LIT("GET")))) return 1;
    cur.other_method = true;
    return 0;
}

int64_t qore_web_route(STR(method), STR(path), AT) {
    FIRST_THREAD(at);
    (void)at;
    return route(VIEW(method), VIEW(path));
}

#define ROUTE(name, method) \
    int64_t qore_web_##name(STR(path), AT) { \
        (void)at; \
        return route(LIT(method), VIEW(path)); \
    }
ROUTE(get, "GET")
ROUTE(post, "POST")
ROUTE(put, "PUT")
ROUTE(patch, "PATCH")
ROUTE(delete, "DELETE")

int64_t qore_web_opened(STR(path), AT) {
    FIRST_THREAD(at);
    (void)at;
    if (cur.event != OPENING || cur.answered || !path_is(VIEW(path))) return 0;
    cur.accept = true;
    return 1;
}

int64_t qore_web_message(STR(path), AT) {
    FIRST_THREAD(at);
    (void)at;
    return cur.event == MESSAGE && path_is(VIEW(path));
}

int64_t qore_web_closed(STR(path), AT) {
    FIRST_THREAD(at);
    (void)at;
    return cur.event == CLOSED && path_is(VIEW(path));
}

/* ----- reading a request ----- */

static qore_heap *decoded_text(view v, bool plus, AT) {
    if (!memchr(v.p, '%', v.n) && !(plus && memchr(v.p, '+', v.n))) return new_text(v, at);
    buf plain = {0};
    url_decode(&plain, v, plus);
    qore_heap *h = new_text((view){plain.p, plain.n}, at);
    free(plain.p);
    return h;
}

/* A value in `a=1&b=2`, or nothing. */
static view field_of(view s, view name) {
    while (s.n) {
        const char *end = memchr(s.p, '&', s.n);
        view pair = {s.p, end ? (size_t)(end - s.p) : s.n};
        const char *equals = memchr(pair.p, '=', pair.n);
        view key = {pair.p, equals ? (size_t)(equals - pair.p) : pair.n};
        if (part_is(key, name, true)) return equals ? (view){equals + 1, pair.n - key.n - 1} : LIT("");
        s.p += pair.n + (end != NULL), s.n -= pair.n + (end != NULL);
    }
    return LIT("");
}

qore_heap *qore_web_method(AT) {
    FIRST_THREAD(at);
    return new_text(cur.method, at);
}

qore_heap *qore_web_path(AT) {
    FIRST_THREAD(at);
    return decoded_text(cur.path, false, at);
}

qore_heap *qore_web_body(AT) {
    FIRST_THREAD(at);
    return new_text(cur.body, at);
}

qore_heap *qore_web_ip(AT) {
    FIRST_THREAD(at);
    return new_text(cur.c ? (view){cur.c->ip, strlen(cur.c->ip)} : LIT(""), at);
}

qore_heap *qore_web_param(STR(name), AT) {
    FIRST_THREAD(at);
    view wanted = VIEW(name);
    for (size_t i = 0; i < cur.param_count; i++) {
        if (same(cur.param_names[i], wanted)) return decoded_text(cur.params[i], false, at);
    }
    fail_about("the route has no parameter", wanted, NULL, at);
    return NULL;
}

qore_heap *qore_web_query(STR(name), AT) {
    FIRST_THREAD(at);
    return decoded_text(field_of(cur.query, VIEW(name)), true, at);
}

qore_heap *qore_web_form(STR(name), AT) {
    FIRST_THREAD(at);
    return decoded_text(field_of(cur.body, VIEW(name)), true, at);
}

qore_heap *qore_web_header(STR(name), AT) {
    FIRST_THREAD(at);
    return new_text(request_header(VIEW(name)), at);
}

qore_heap *qore_web_cookie(STR(name), AT) {
    FIRST_THREAD(at);
    view wanted = VIEW(name);
    for (size_t i = 0; i < cur.header_count; i++) {
        if (!same_word(cur.headers[i].name, LIT("cookie"))) continue;
        view s = cur.headers[i].value;
        while (s.n) {
            const char *end = memchr(s.p, ';', s.n);
            view pair = {s.p, end ? (size_t)(end - s.p) : s.n};
            s.p += pair.n + (end != NULL), s.n -= pair.n + (end != NULL);
            pair = trimmed(pair);
            const char *equals = memchr(pair.p, '=', pair.n);
            if (equals && same((view){pair.p, (size_t)(equals - pair.p)}, wanted)) {
                return decoded_text((view){equals + 1, (size_t)(pair.p + pair.n - equals - 1)}, false, at);
            }
        }
    }
    return new_text(LIT(""), at);
}

/* ----- answering ----- */

void qore_web_status(int64_t status, AT) {
    FIRST_THREAD(at);
    if (status < 200 || status > 599) fail_with("an HTTP status is a number from 200 to 599", at);
    cur.status = (int)status;
}

/* Line breaks in a header would let a visitor write headers of their own. */
static void put_header(view name, view value, AT) {
    bool fine = name.n > 0;
    for (size_t i = 0; i < name.n; i++) fine &= token_char(name.p[i]);
    for (size_t i = 0; i < value.n; i++) fine &= (unsigned char)value.p[i] >= 0x20 && value.p[i] != 0x7f;
    if (!fine) fail_about("invalid header", name, NULL, at);
    put_view(&cur.extra, name);
    put(&cur.extra, ": ", 2);
    put_view(&cur.extra, value);
    put(&cur.extra, "\r\n", 2);
}

void qore_web_set_header(STR(name), STR(value), AT) {
    FIRST_THREAD(at);
    put_header(VIEW(name), VIEW(value), at);
}

void qore_web_set_cookie(STR(name), STR(value), int64_t seconds, AT) {
    FIRST_THREAD(at);
    static const char hex[] = "0123456789ABCDEF";
    view n = VIEW(name), v = VIEW(value);
    bool fine = n.n > 0;
    for (size_t i = 0; i < n.n; i++) fine &= token_char(n.p[i]);
    if (!fine) fail_about("invalid cookie name", n, NULL, at);
    buf line = {0};
    put_view(&line, n);
    put(&line, "=", 1);
    for (size_t i = 0; i < v.n; i++) {
        unsigned char c = (unsigned char)v.p[i];
        char code[3] = {'%', hex[c >> 4], hex[c & 15]};
        if (c <= 0x20 || c >= 0x7f || strchr("\",;\\%", c)) put(&line, code, 3);
        else put(&line, &v.p[i], 1);
    }
    put_view(&line, LIT("; Path=/; HttpOnly; SameSite=Lax; Max-Age="));
    put_int(&line, seconds);
    put_header(LIT("Set-Cookie"), (view){line.p, line.n}, at);
    free(line.p);
}

void qore_web_text(STR(body), AT) {
    FIRST_THREAD(at);
    respond(LIT("text/plain; charset=utf-8"), VIEW(body), at);
}

void qore_web_html(STR(body), AT) {
    FIRST_THREAD(at);
    respond(LIT("text/html; charset=utf-8"), VIEW(body), at);
}

void qore_web_json(STR(body), AT) {
    FIRST_THREAD(at);
    respond(LIT("application/json"), VIEW(body), at);
}

void qore_web_answer(STR(type), STR(body), AT) {
    FIRST_THREAD(at);
    view t = VIEW(type);
    for (size_t i = 0; i < t.n; i++) {
        if ((unsigned char)t.p[i] < 0x20) fail_with("invalid content type", at);
    }
    respond(t, VIEW(body), at);
}

void qore_web_redirect(STR(url), AT) {
    FIRST_THREAD(at);
    put_header(LIT("Location"), VIEW(url), at);
    if (cur.status == 200) cur.status = 303;
    respond(LIT(""), LIT(""), at);
}

/* ----- files ----- */

static view type_of(view path) {
    static const struct {
        const char *end, *type;
    } types[] = {
        {".html", "text/html; charset=utf-8"},
        {".css", "text/css; charset=utf-8"},
        {".js", "text/javascript; charset=utf-8"},
        {".mjs", "text/javascript; charset=utf-8"},
        {".json", "application/json"},
        {".svg", "image/svg+xml"},
        {".png", "image/png"},
        {".jpg", "image/jpeg"},
        {".jpeg", "image/jpeg"},
        {".gif", "image/gif"},
        {".webp", "image/webp"},
        {".avif", "image/avif"},
        {".ico", "image/x-icon"},
        {".woff2", "font/woff2"},
        {".woff", "font/woff"},
        {".ttf", "font/ttf"},
        {".txt", "text/plain; charset=utf-8"},
        {".md", "text/plain; charset=utf-8"},
        {".xml", "application/xml"},
        {".pdf", "application/pdf"},
        {".wasm", "application/wasm"},
        {".mp4", "video/mp4"},
        {".webm", "video/webm"},
        {".mp3", "audio/mpeg"},
        {".webmanifest", "application/manifest+json"},
    };
    for (size_t i = 0; i < sizeof types / sizeof types[0]; i++) {
        size_t n = strlen(types[i].end);
        if (path.n > n && same_word((view){path.p + path.n - n, n}, (view){types[i].end, n})) {
            return (view){types[i].type, strlen(types[i].type)};
        }
    }
    return LIT("application/octet-stream");
}

/* Small files stay in memory until they change. */
typedef struct {
    char *path, *content;
    size_t size;
    int64_t changed;
} cached;

#define CACHE_SLOTS 256
#define CACHE_FILE (256 * 1024)
static cached files[CACHE_SLOTS];

/* `bytes=a-b` of a file with `size` bytes. */
static bool parse_range(view range, size_t size, size_t *from, size_t *to) {
    if (range.n < 8 || memcmp(range.p, "bytes=", 6) || memchr(range.p, ',', range.n)) return false;
    view first = {range.p + 6, range.n - 6};
    const char *dash = memchr(first.p, '-', first.n);
    if (!dash) return false;
    view last = {dash + 1, first.n - (size_t)(dash + 1 - first.p)};
    first.n = (size_t)(dash - first.p);
    int64_t a = 0, b = (int64_t)size - 1;
    if (first.n && !parse_int(first, &a)) return false;
    if (last.n && !parse_int(last, &b)) return false;
    if (!first.n) {
        if (!last.n || b <= 0) return false;
        a = b < (int64_t)size ? (int64_t)size - b : 0;
        b = (int64_t)size - 1;
    }
    if (b >= (int64_t)size) b = (int64_t)size - 1;
    if (a < 0 || a > b) return false;
    *from = (size_t)a, *to = (size_t)b + 1;
    return true;
}

/* Answer with a file. False if there is none. */
static bool send_file(const char *path, AT) {
    file_info info;
    if (!find_file(path, &info) || (info.st_mode & S_IFMT) != S_IFREG) return false;
    if (cur.event != REQUEST || cur.answered) fail_with("there is no request to answer", at);
    view name = {path, strlen(path)};
    size_t size = (size_t)info.st_size;
    char tag[64];
    int tag_len = snprintf(tag, sizeof tag, "\"%llx-%llx\"", (unsigned long long)info.st_mtime, (unsigned long long)size);
    view etag = {tag, (size_t)tag_len};
    put_header(LIT("ETag"), etag, at);
    put_header(LIT("Cache-Control"), LIT("no-cache"), at);
    if (cur.status == 200 && same(request_header(LIT("if-none-match")), etag)) {
        answer(304, LIT(""), LIT(""));
        return true;
    }
    size_t from = 0, to = size;
    view range = request_header(LIT("range"));
    if (range.n && cur.status == 200 && !request_header(LIT("if-range")).n && parse_range(range, size, &from, &to)) {
        char text[96];
        int n = snprintf(text, sizeof text, "bytes %zu-%zu/%zu", from, to - 1, size);
        put_header(LIT("Content-Range"), (view){text, (size_t)n}, at);
        cur.status = 206;
    }
    cached *slot = &files[hash_bytes(name) % CACHE_SLOTS];
    if (slot->path && slot->size == size && slot->changed == (int64_t)info.st_mtime && strcmp(slot->path, path) == 0) {
        answer(cur.status, type_of(name), (view){slot->content + from, to - from});
        return true;
    }
    FILE *f = open_file(path, "rb");
    if (!f) return false;
    buf *out = &cur.c->out;
    size_t before = out->n;
    cur.answered = true;
    put_head(cur.status, type_of(name), to - from);
    size_t start = out->n, wanted = is_head() ? 0 : to - from;
    room(out, wanted);
    if (from) {
#ifdef _WIN32
        _fseeki64(f, (long long)from, SEEK_SET);
#else
        fseeko(f, (off_t)from, SEEK_SET);
#endif
    }
    size_t got = fread(out->p + start, 1, wanted, f);
    fclose(f);
    if (got != wanted) {
        /* It changed while it was read. */
        out->n = before;
        cur.extra.n = 0;
        plain_answer(500);
        return true;
    }
    out->n += got;
    /* A file changed within this second may change again without a new time. */
    if (wanted == size && size <= CACHE_FILE && clock_ms() / 1000 > (int64_t)info.st_mtime + 1) {
        free(slot->path);
        free(slot->content);
        *slot = (cached){c_string(name), must(malloc(size + 1)), size, (int64_t)info.st_mtime};
        memcpy(slot->content, out->p + start, size);
    }
    return true;
}

int64_t qore_web_file(STR(path), AT) {
    FIRST_THREAD(at);
    char *p = path_string(VIEW(path), at);
    bool found = send_file(p, at);
    free(p);
    return found;
}

/* Names that leave the folder, hidden files and Windows devices or streams
 * are not for visitors. */
static bool safe_path(view path) {
    if (!path.n || path.p[0] != '/') return false;
    for (size_t i = 0; i < path.n; i++) {
        char c = path.p[i];
        if ((unsigned char)c < 0x20 || c == '\\' || c == ':') return false;
        if (c == '/' && i + 1 < path.n && (path.p[i + 1] == '.' || path.p[i + 1] == '/')) return false;
    }
    return true;
}

int64_t qore_web_files(STR(folder), AT) {
    FIRST_THREAD(at);
    if (cur.event != REQUEST || cur.answered || !(same(cur.method, LIT("GET")) || is_head())) return 0;
    web.decoded.n = 0;
    url_decode(&web.decoded, cur.path, false);
    view path = {web.decoded.p, web.decoded.n};
    if (!safe_path(path)) return 0;
    buf name = {0};
    put_view(&name, VIEW(folder));
    if (!name.n || memchr(name.p, 0, name.n)) fail_with("invalid folder", at);
    put_view(&name, path);
    size_t base = name.n;
    static const char *const endings[] = {"", ".html", "/index.html"};
    bool found = false;
    for (int i = 0; i < 3 && !found; i++) {
        bool folder_path = path.p[path.n - 1] == '/';
        if (folder_path && i < 2) continue;
        name.n = base;
        put(&name, endings[i] + folder_path, strlen(endings[i]) - folder_path + 1);
        if (i == 2 && !folder_path) {
            /* Links in the page are relative to the folder, so go there. */
            file_info info;
            if (find_file(name.p, &info)) {
                buf to = {0};
                put_view(&to, cur.path);
                put(&to, "/", 1);
                put_header(LIT("Location"), (view){to.p, to.n}, at);
                free(to.p);
                answer(308, LIT(""), LIT(""));
                found = true;
            }
            break;
        }
        found = send_file(name.p, at);
    }
    free(name.p);
    return found;
}

/* ----- realtime ----- */

/* A client's number is its place and generation, so numbers of clients that
 * left are never used again. */
int64_t qore_web_client(AT) {
    FIRST_THREAD(at);
    (void)at;
    return cur.c ? (int64_t)((uint64_t)cur.c->generation << 32 | cur.c->slot) : -1;
}

static conn *client(int64_t id) {
    uint32_t slot = (uint32_t)id;
    if (id < 0 || slot >= web.slots) return NULL;
    conn *c = web.conns[slot];
    if (!c || c->gone || c->close_after || c->generation != (uint64_t)id >> 32) return NULL;
    if (c == cur.c && cur.event == OPENING) accept_socket();
    return c->kind == SOCKET_OPEN ? c : NULL;
}

int64_t qore_web_send(int64_t to, STR(message), AT) {
    FIRST_THREAD(at);
    (void)at;
    conn *c = client(to);
    if (!c) return 0;
    view v = VIEW(message);
    put_frame(c, valid_utf8(v) ? 1 : 2, v);
    flush_later(c);
    return !c->gone;
}

void qore_web_reply(STR(message), AT) {
    FIRST_THREAD(at);
    if (cur.event != MESSAGE && !(cur.event == OPENING && cur.accept)) {
        fail_with("web::reply answers a WebSocket; answer a request with web::text, web::json or web::html", at);
    }
    qore_web_send(qore_web_client(at), message, message_is_text, at);
}

int64_t qore_web_broadcast(STR(path), STR(message), AT) {
    FIRST_THREAD(at);
    (void)at;
    view wanted = VIEW(path), v = VIEW(message);
    if (cur.event == OPENING) accept_socket();
    unsigned char head[10];
    size_t n = frame_head(head, valid_utf8(v) ? 1 : 2, v.n);
    int64_t count = 0;
    for (conn *c = web.sockets, *next; c; c = next) {
        next = c->next_socket;
        const char *mark = memchr(c->target, '?', c->target_len);
        if (c->close_after || !part_is((view){c->target, mark ? (size_t)(mark - c->target) : c->target_len}, wanted, false)) continue;
        put(&c->out, head, n);
        put_view(&c->out, v);
        flush_later(c);
        count++;
    }
    return count;
}

void qore_web_close(int64_t id, AT) {
    FIRST_THREAD(at);
    (void)at;
    conn *c = client(id);
    if (c) close_socket_with(c, 1000);
}

int64_t qore_web_clients(STR(path), AT) {
    FIRST_THREAD(at);
    (void)at;
    view wanted = VIEW(path);
    int64_t count = 0;
    for (conn *c = web.sockets; c; c = c->next_socket) {
        const char *mark = memchr(c->target, '?', c->target_len);
        count += !c->close_after && part_is((view){c->target, mark ? (size_t)(mark - c->target) : c->target_len}, wanted, false);
    }
    return count;
}
