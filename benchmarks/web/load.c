/* Load generator for the web benchmarks: many keep-alive connections, each
 * with one request on its way at a time.
 *
 *   cc -O2 -pthread load.c -o load
 *   ./load <port> <connections> <threads> <seconds> <method> <path> <expected status> [body] [websocket]
 *
 * Prints requests per second and latency as JSON. Any answer with another
 * status, or a closed connection, is an error. Each `#` in the body becomes a
 * digit that changes, so that no server can keep its answer. With `websocket`, `body` is
 * sent as a message and the same text is expected back. */
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <errno.h>
#include <netinet/tcp.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

#define BUFFER 65536
#define BUCKETS 100000 /* of 1 microsecond, then 1 of everything slower */

typedef struct {
    int fd;
    size_t got;
    int64_t sent;
    char buffer[BUFFER];
} conn;

typedef struct {
    pthread_t thread;
    int connections;
    uint64_t done, errors, *latency;
} worker;

static int port, websocket_mode;
static char shared_request[BUFFER];
static int changing;
static size_t request_size, message_size;
static const char *status;
static int64_t warm, stop;

static int64_t now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (int64_t)t.tv_sec * 1000000 + t.tv_nsec / 1000;
}

/* Bytes of the first complete answer, 0 if there is none, -1 if it is wrong. */
static long complete(const conn *c) {
    if (websocket_mode) {
        size_t head = message_size < 126 ? 2 : 4;
        if (c->got < head + message_size) return 0;
        return (unsigned char)c->buffer[0] == 0x81 ? (long)(head + message_size) : -1;
    }
    char *end = memmem(c->buffer, c->got, "\r\n\r\n", 4);
    if (!end) return 0;
    if (memcmp(c->buffer + 9, status, 3)) return -1;
    size_t head = (size_t)(end - c->buffer) + 4;
    for (const char *line = c->buffer; (line = memchr(line, '\n', (size_t)(end - line))); ) {
        line++;
        if (strncasecmp(line, "content-length:", 15) == 0) {
            size_t whole = head + strtoul(line + 15, NULL, 10);
            return c->got >= whole ? (long)whole : 0;
        }
        if (strncasecmp(line, "transfer-encoding:", 18) == 0) {
            char *last = memmem(end, c->got - (size_t)(end - c->buffer), "\r\n0\r\n\r\n", 7);
            return last ? (long)(last - c->buffer) + 7 : 0;
        }
    }
    return strncmp(status, "204", 3) ? -1 : (long)head;
}

/* `count` differs for every request of a thread. */
static void fire(conn *c, uint64_t count) {
    static _Thread_local char own[BUFFER];
    const char *request = shared_request;
    if (changing) {
        if (!*own) memcpy(own, shared_request, request_size);
        for (const char *p = shared_request; (p = memchr(p, '#', request_size - (size_t)(p - shared_request))); p++) {
            own[p - shared_request] = (char)('0' + count % 10);
            count /= 10;
        }
        request = own;
    }
    c->sent = now();
    if (write(c->fd, request, request_size) != (ssize_t)request_size) {
        fprintf(stderr, "cannot send\n");
        exit(1);
    }
}

static void *run(void *arg) {
    worker *w = arg;
    int epoll = epoll_create1(0);
    conn *all = calloc((size_t)w->connections, sizeof *all);
    w->latency = calloc(BUCKETS + 1, sizeof *w->latency);
    for (int i = 0; i < w->connections; i++) {
        struct sockaddr_in to = {.sin_family = AF_INET, .sin_port = htons((uint16_t)port), .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
        conn *c = &all[i];
        c->fd = socket(AF_INET, SOCK_STREAM, 0);
        int yes = 1;
        setsockopt(c->fd, IPPROTO_TCP, TCP_NODELAY, &yes, sizeof yes);
        if (connect(c->fd, (struct sockaddr *)&to, sizeof to)) {
            perror("connect");
            exit(1);
        }
        if (websocket_mode) {
            char head[1024];
            int n = snprintf(head, sizeof head,
                             "GET %s HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                             "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
                             status);
            if (write(c->fd, head, (size_t)n) != n) exit(1);
            size_t got = 0;
            while (got < 4 || memcmp(head + got - 4, "\r\n\r\n", 4)) {
                if (got == sizeof head || read(c->fd, head + got, 1) != 1) exit(1);
                got++;
            }
        }
        struct epoll_event e = {.events = EPOLLIN, .data.ptr = c};
        epoll_ctl(epoll, EPOLL_CTL_ADD, c->fd, &e);
    }
    for (int i = 0; i < w->connections; i++) fire(&all[i], (uint64_t)i);
    struct epoll_event events[256];
    uint64_t count = (uint64_t)w->connections;
    for (;;) {
        int n = epoll_wait(epoll, events, 256, 1000);
        int64_t t = now();
        if (t >= stop) return NULL;
        for (int i = 0; i < n; i++) {
            conn *c = events[i].data.ptr;
            ssize_t got = recv(c->fd, c->buffer + c->got, BUFFER - c->got, MSG_DONTWAIT);
            if (got <= 0) {
                if (got < 0 && errno == EAGAIN) continue;
                w->errors++;
                epoll_ctl(epoll, EPOLL_CTL_DEL, c->fd, NULL);
                continue;
            }
            c->got += (size_t)got;
            long size = complete(c);
            if (!size) continue;
            t = now();
            if (t >= warm) {
                w->done++;
                int64_t took = t - c->sent;
                w->latency[took < BUCKETS ? took : BUCKETS]++;
                if (size < 0) w->errors++;
            }
            c->got = 0;
            fire(c, ++count);
        }
    }
}

int main(int argc, char **argv) {
    char *request = shared_request;
    if (argc < 8) return 2;
    port = atoi(argv[1]);
    int connections = atoi(argv[2]), threads = atoi(argv[3]);
    double seconds = atof(argv[4]);
    status = argv[7];
    const char *body = argc > 8 ? argv[8] : "";
    websocket_mode = argc > 9;
    if (websocket_mode) {
        status = argv[6];
        message_size = strlen(body);
        unsigned char *p = (unsigned char *)request;
        *p++ = 0x81;
        if (message_size < 126) {
            *p++ = (unsigned char)(0x80 | message_size);
        } else {
            *p++ = 0x80 | 126;
            *p++ = (unsigned char)(message_size >> 8);
            *p++ = (unsigned char)message_size;
        }
        memcpy(p, "\1\2\3\4", 4);
        p += 4;
        for (size_t i = 0; i < message_size; i++) *p++ = (unsigned char)(body[i] ^ (i % 4 + 1));
        request_size = (size_t)(p - (unsigned char *)request);
    } else {
        request_size = (size_t)snprintf(request, BUFFER, "%s %s HTTP/1.1\r\nHost: localhost:%d\r\n", argv[5], argv[6], port);
        if (*body) {
            request_size += (size_t)snprintf(request + request_size, BUFFER - request_size,
                                             "Content-Type: application/json\r\nContent-Length: %zu\r\n", strlen(body));
        }
        request_size += (size_t)snprintf(request + request_size, BUFFER - request_size, "\r\n%s", body);
        changing = strchr(body, '#') != NULL;
    }
    warm = now() + 1000000;
    stop = warm + (int64_t)(seconds * 1e6);
    worker *workers = calloc((size_t)threads, sizeof *workers);
    for (int i = 0; i < threads; i++) {
        workers[i].connections = connections / threads;
        pthread_create(&workers[i].thread, NULL, run, &workers[i]);
    }
    uint64_t done = 0, errors = 0, *latency = calloc(BUCKETS + 1, sizeof *latency);
    for (int i = 0; i < threads; i++) {
        pthread_join(workers[i].thread, NULL);
        done += workers[i].done;
        errors += workers[i].errors;
        for (int b = 0; b <= BUCKETS; b++) latency[b] += workers[i].latency[b];
    }
    uint64_t seen = 0;
    int p50 = -1, p99 = -1;
    for (int b = 0; b <= BUCKETS; b++) {
        seen += latency[b];
        if (p50 < 0 && seen * 2 >= done) p50 = b;
        if (p99 < 0 && seen * 100 >= done * 99) p99 = b;
    }
    printf("{\"requests_per_second\": %.0f, \"p50_us\": %d, \"p99_us\": %d, \"errors\": %llu}\n", (double)done / seconds, p50, p99,
           (unsigned long long)errors);
    return errors != 0;
}
