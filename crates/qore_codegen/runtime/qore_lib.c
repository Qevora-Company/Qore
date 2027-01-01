/* The part of Qore's library that is not needed by every program: text, JSON,
 * files, the clock, random numbers and the key-value store. Compiled together
 * with qore_rt.c, and only into programs that use it.
 *
 * `crates/qore_sema/src/library.rs` declares these functions. A `str`
 * parameter is a pointer and a flag that says whether it is a `text`. Every
 * function ends with the place of the call, for panics. */
#include <errno.h>
#include <math.h>
#include <stdbool.h>
#include <sys/stat.h>
#include <time.h>
#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <shellapi.h>
#include <io.h>
#ifndef S_IFMT
#define S_IFMT _S_IFMT
#define S_IFREG _S_IFREG
#define S_IFDIR _S_IFDIR
#endif
#else
#include <fcntl.h>
#include <unistd.h>
#endif

typedef struct {
    const char *p;
    size_t n;
} view;

#define STR(name) const void *name, int64_t name##_is_text
#define VIEW(name) view_of(name, name##_is_text)
#define AT const qore_str *at
/* The server and the store belong to the first thread. */
#ifdef QORE_THREADS
#define QORE_LIBRARY 1
QORE_LOCAL bool in_task;
#define FIRST_THREAD(at) \
    if (in_task) fail_in_task(at)
static void fail_in_task(const qore_str *at) {
    static const char message[] = "`web::` and `db::` work only outside of tasks; return a value from the task instead";
    fail(message, sizeof message - 1, at);
}
#else
#define FIRST_THREAD(at) (void)at
#endif
#define LIT(s) ((view){"" s, sizeof(s) - 1})

static view view_of(const void *p, int64_t is_text) {
    if (is_text) {
        const qore_heap *h = p;
        return (view){h->len ? (const char *)h->data : "", h->len};
    }
    const qore_str *s = p;
    return (view){s->data, (size_t)s->len};
}

static bool same(view a, view b) {
    return a.n == b.n && memcmp(a.p, b.p, a.n) == 0;
}

static qore_heap *new_text(view v, AT) {
    qore_heap *h = heap_create(1, at);
    if (v.n) append_chars(h, v.p, v.n, at);
    return h;
}

static void append_view(qore_heap *h, view v, AT) {
    if (v.n) append_chars(h, v.p, v.n, at);
}

/* A panic that names what it was about. */
static QORE_COLD void fail_about(const char *message, view about, const char *reason, AT) {
    char text[600];
    int n = snprintf(text, sizeof text, "%s `%.*s`%s%s", message, (int)(about.n < 300 ? about.n : 300), about.p,
                     reason ? ": " : "", reason ? reason : "");
    fail(text, (size_t)(n < (int)sizeof text ? n : (int)sizeof text - 1), at);
}

static QORE_COLD void fail_with(const char *message, AT) {
    fail(message, strlen(message), at);
}

/* A growing buffer of the library's own, which does not count as program
 * memory. */
typedef struct {
    char *p;
    size_t n, cap;
} buf;

static QORE_COLD void out_of_memory(void) {
    fflush(stdout);
    fputs("qore panic: out of memory\n", stderr);
    exit(101);
}

static void *must(void *p) {
    if (!p) out_of_memory();
    return p;
}

static char *room(buf *b, size_t more) {
    if (b->cap - b->n < more) {
        size_t cap = b->cap ? b->cap : 256;
        while (cap - b->n < more) cap *= 2;
        b->p = must(realloc(b->p, cap));
        b->cap = cap;
    }
    return b->p + b->n;
}

static void put(buf *b, const void *p, size_t n) {
    if (!n) return;
    memcpy(room(b, n), p, n);
    b->n += n;
}

static void put_view(buf *b, view v) {
    put(b, v.p, v.n);
}

static void put_int(buf *b, int64_t v) {
    char digits[24], *end = digits + sizeof digits, *first = format_int(end, v);
    put(b, first, (size_t)(end - first));
}

/* `v` with a zero at the end, to be freed. */
static char *c_string(view v) {
    char *s = must(malloc(v.n + 1));
    memcpy(s, v.p, v.n);
    s[v.n] = 0;
    return s;
}

/* ----- names of files -----
 *
 * They are UTF-8 everywhere. Windows wants them wide. */

#ifdef _WIN32
typedef struct _stat64 file_info;

/* `s` as Windows writes it, to be freed. */
static wchar_t *wide(const char *s) {
    int n = MultiByteToWideChar(CP_UTF8, 0, s, -1, NULL, 0);
    wchar_t *w = must(malloc((size_t)(n < 1 ? 1 : n) * sizeof *w));
    w[0] = 0;
    MultiByteToWideChar(CP_UTF8, 0, s, -1, w, n);
    return w;
}

static void put_wide(buf *b, const wchar_t *w) {
    int n = WideCharToMultiByte(CP_UTF8, 0, w, -1, NULL, 0, NULL, NULL);
    if (n < 2) return;
    WideCharToMultiByte(CP_UTF8, 0, w, -1, room(b, (size_t)n), n, NULL, NULL);
    b->n += (size_t)n - 1;
}

static FILE *open_file(const char *path, const char *mode) {
    wchar_t *p = wide(path), *m = wide(mode);
    FILE *f = _wfopen(p, m);
    free(p);
    free(m);
    return f;
}

static bool find_file(const char *path, file_info *info) {
    wchar_t *p = wide(path);
    int result = _wstat64(p, info);
    free(p);
    return result == 0;
}

static bool move_file(const char *from, const char *to) {
    wchar_t *a = wide(from), *b = wide(to);
    bool fine = MoveFileExW(a, b, MOVEFILE_REPLACE_EXISTING) != 0;
    if (!fine) errno = EACCES;
    free(a);
    free(b);
    return fine;
}
#else
typedef struct stat file_info;

static FILE *open_file(const char *path, const char *mode) {
#ifdef __GLIBC__
    char with[8]; /* so that started programs do not inherit it */
    snprintf(with, sizeof with, "%se", mode);
    mode = with;
#endif
    return fopen(path, mode);
}

static bool find_file(const char *path, file_info *info) {
    return stat(path, info) == 0;
}

static bool move_file(const char *from, const char *to) {
    return rename(from, to) == 0;
}
#endif

/* ----- text ----- */

static const char *find_bytes(view in, view what) {
    if (!what.n) return in.p;
    if (in.n < what.n) return NULL;
    const char *p = in.p, *last = in.p + (in.n - what.n);
    while (p <= last && (p = memchr(p, what.p[0], (size_t)(last - p) + 1))) {
        if (memcmp(p, what.p, what.n) == 0) return p;
        p++;
    }
    return NULL;
}

static bool is_space(char c) {
    return c == ' ' || (c >= '\t' && c <= '\r');
}

static view trimmed(view v) {
    while (v.n && is_space(v.p[0])) v.p++, v.n--;
    while (v.n && is_space(v.p[v.n - 1])) v.n--;
    return v;
}

int64_t qore_text_contains(STR(self), STR(what), AT) {
    (void)at;
    return find_bytes(VIEW(self), VIEW(what)) != NULL;
}

int64_t qore_text_starts_with(STR(self), STR(what), AT) {
    (void)at;
    view s = VIEW(self), w = VIEW(what);
    return s.n >= w.n && memcmp(s.p, w.p, w.n) == 0;
}

int64_t qore_text_ends_with(STR(self), STR(what), AT) {
    (void)at;
    view s = VIEW(self), w = VIEW(what);
    return s.n >= w.n && memcmp(s.p + (s.n - w.n), w.p, w.n) == 0;
}

int64_t qore_text_find(STR(self), STR(what), AT) {
    (void)at;
    view s = VIEW(self);
    const char *p = find_bytes(s, VIEW(what));
    return p ? p - s.p : -1;
}

int64_t qore_text_byte(STR(self), int64_t index, AT) {
    view s = VIEW(self);
    if ((uint64_t)index >= s.n) fail_with("text index out of bounds", at);
    return (unsigned char)s.p[index];
}

qore_heap *qore_text_slice(STR(self), int64_t start, int64_t end, AT) {
    view s = VIEW(self);
    if (start < 0 || end < start || (uint64_t)end > s.n) fail_with("text slice out of bounds", at);
    return new_text((view){s.p + start, (size_t)(end - start)}, at);
}

qore_heap *qore_text_trim(STR(self), AT) {
    return new_text(trimmed(VIEW(self)), at);
}

static char lower_char(char c) {
    return c >= 'A' && c <= 'Z' ? (char)(c + 32) : c;
}

static bool same_word(view a, view b) {
    if (a.n != b.n) return false;
    for (size_t i = 0; i < a.n; i++) {
        if (lower_char(a.p[i]) != lower_char(b.p[i])) return false;
    }
    return true;
}

qore_heap *qore_text_lower(STR(self), AT) {
    qore_heap *h = new_text(VIEW(self), at);
    for (size_t i = 0; i < h->len; i++) h->data[i] = (unsigned char)lower_char((char)h->data[i]);
    return h;
}

qore_heap *qore_text_upper(STR(self), AT) {
    qore_heap *h = new_text(VIEW(self), at);
    for (size_t i = 0; i < h->len; i++) {
        if (h->data[i] >= 'a' && h->data[i] <= 'z') h->data[i] -= 32;
    }
    return h;
}

qore_heap *qore_text_replace(STR(self), STR(what), STR(with), AT) {
    view s = VIEW(self), w = VIEW(what), by = VIEW(with);
    if (!w.n) return new_text(s, at);
    qore_heap *h = heap_create(1, at);
    const char *p;
    while ((p = find_bytes(s, w))) {
        size_t before = (size_t)(p - s.p);
        append_view(h, (view){s.p, before}, at);
        append_view(h, by, at);
        s.p = p + w.n;
        s.n -= before + w.n;
    }
    append_view(h, s, at);
    return h;
}

int64_t qore_text_parts(STR(self), STR(separator), AT) {
    view s = VIEW(self), w = VIEW(separator);
    if (!w.n) fail_with("the separator is empty", at);
    int64_t count = 1;
    const char *p;
    while ((p = find_bytes(s, w))) {
        s.n -= (size_t)(p - s.p) + w.n;
        s.p = p + w.n;
        count++;
    }
    return count;
}

qore_heap *qore_text_part(STR(self), STR(separator), int64_t index, AT) {
    view s = VIEW(self), w = VIEW(separator);
    if (!w.n) fail_with("the separator is empty", at);
    if (index < 0) return heap_create(1, at);
    for (;;) {
        const char *p = find_bytes(s, w);
        size_t n = p ? (size_t)(p - s.p) : s.n;
        if (index-- == 0) return new_text((view){s.p, n}, at);
        if (!p) return heap_create(1, at);
        s.p += n + w.n;
        s.n -= n + w.n;
    }
}

/* An element of a `vec[text]`. Eight bytes also where addresses are shorter. */
typedef struct {
    _Alignas(8) qore_heap *text;
} word_slot;

static void push_text(qore_heap *list, view v, AT) {
    qore_heap *text = new_text(v, at);
    reserve_elements(list, list->len + 1, at);
    ((word_slot *)list->data)[list->len++].text = text;
}

qore_heap *qore_text_split(STR(self), STR(separator), AT) {
    view s = VIEW(self), w = VIEW(separator);
    if (!w.n) fail_with("the separator is empty", at);
    qore_heap *list = heap_create(sizeof(word_slot), at);
    const char *p;
    while ((p = find_bytes(s, w))) {
        size_t n = (size_t)(p - s.p);
        push_text(list, (view){s.p, n}, at);
        s.p = p + w.n;
        s.n -= n + w.n;
    }
    push_text(list, s, at);
    return list;
}

qore_heap *qore_text_lines(STR(self), AT) {
    view s = VIEW(self);
    qore_heap *list = heap_create(sizeof(word_slot), at);
    while (s.n) {
        const char *p = memchr(s.p, '\n', s.n);
        size_t n = p ? (size_t)(p - s.p) : s.n;
        push_text(list, (view){s.p, n && s.p[n - 1] == '\r' ? n - 1 : n}, at);
        n += p != NULL;
        s.p += n;
        s.n -= n;
    }
    return list;
}

qore_heap *qore_text_words(STR(self), AT) {
    view s = VIEW(self);
    qore_heap *list = heap_create(sizeof(word_slot), at);
    for (size_t i = 0; i < s.n;) {
        while (i < s.n && is_space(s.p[i])) i++;
        size_t start = i;
        while (i < s.n && !is_space(s.p[i])) i++;
        if (i > start) push_text(list, (view){s.p + start, i - start}, at);
    }
    return list;
}

qore_heap *qore__list_join(const qore_heap *list, STR(between), AT) {
    const word_slot *words = (const word_slot *)list->data;
    qore_heap *h = heap_create(1, at);
    for (size_t i = 0; i < list->len; i++) {
        if (i) append_view(h, VIEW(between), at);
        append_view(h, view_of(words[i].text, 1), at);
    }
    return h;
}

static void *sort_room(size_t n, AT) {
    void *p = malloc(n * 8);
    if (!p) fail_with("heap allocation failed", at);
    return p;
}

/* What compiled programs keep numbers in. To C, `long` is another type. */
typedef long long list_word;

static void sort_words(list_word *list, size_t n, AT) {
    enum { SMALL = 32, MANY = 1024 };
    if (n < MANY) {
        list_word room[MANY], *from = list, *to = room;
        for (size_t start = 0; start < n; start += SMALL) {
            size_t end = start + SMALL < n ? start + SMALL : n;
            for (size_t i = start + 1; i < end; i++) {
                list_word x = list[i];
                size_t j = i;
                for (; j > start && list[j - 1] > x; j--) list[j] = list[j - 1];
                list[j] = x;
            }
        }
        for (size_t run = SMALL; run < n; run *= 2) {
            for (size_t start = 0; start < n; start += 2 * run) {
                size_t a = start, middle = start + run < n ? start + run : n, b = middle;
                size_t end = middle + run < n ? middle + run : n, out = start;
                while (a < middle && b < end) {
                    bool second = from[b] < from[a];
                    to[out++] = second ? from[b] : from[a];
                    b += second;
                    a += !second;
                }
                while (a < middle) to[out++] = from[a++];
                while (b < end) to[out++] = from[b++];
            }
            list_word *other = from;
            from = to;
            to = other;
        }
        if (from != list) memcpy(list, from, n * 8);
        return;
    }
    /* By one byte after the other, from the lowest. Most numbers are small, so
     * most of the higher bytes are equal and cost nothing. */
    size_t (*counts)[256] = calloc(8, sizeof *counts);
    if (!counts) fail_with("heap allocation failed", at);
    bool sorted = true;
    for (size_t i = 0; i < n; i++) {
        uint64_t x = (uint64_t)list[i] ^ (1ULL << 63);
        for (int byte = 0; byte < 8; byte++) counts[byte][x >> (8 * byte) & 255]++;
        sorted &= !i || list[i - 1] <= list[i];
    }
    if (!sorted) {
        list_word *room = sort_room(n, at), *from = list, *to = room;
        for (int byte = 0; byte < 8; byte++) {
            size_t *count = counts[byte], before = 0;
            if (count[((uint64_t)from[0] ^ (1ULL << 63)) >> (8 * byte) & 255] == n) continue;
            for (int i = 0; i < 256; i++) {
                size_t here = count[i];
                count[i] = before;
                before += here;
            }
            for (size_t i = 0; i < n; i++) {
                uint64_t x = (uint64_t)from[i] ^ (1ULL << 63);
                to[count[x >> (8 * byte) & 255]++] = from[i];
            }
            list_word *other = from;
            from = to;
            to = other;
        }
        if (from != list) memcpy(list, from, n * 8);
        free(room);
    }
    free(counts);
}

void qore__list_sort_int(qore_heap *list, AT) {
    sort_words((list_word *)list->data, list->len, at);
}

/* The bits of numbers sort like an `int` once those of negative ones are
 * turned around. What is not a number goes to one of the ends. */
void qore__list_sort_float(qore_heap *list, AT) {
    list_word *bits = (list_word *)list->data;
    for (size_t i = 0; i < list->len; i++) bits[i] ^= (list_word)((uint64_t)(bits[i] >> 63) >> 1);
    sort_words(bits, list->len, at);
    for (size_t i = 0; i < list->len; i++) bits[i] ^= (list_word)((uint64_t)(bits[i] >> 63) >> 1);
}

static bool text_before(const word_slot *a, const word_slot *b) {
    view x = view_of(a->text, 1), y = view_of(b->text, 1);
    int order = memcmp(x.p, y.p, x.n < y.n ? x.n : y.n);
    return order < 0 || (!order && x.n < y.n);
}

/* In the order of their bytes, which is also that of Unicode. */
void qore__list_sort_text(qore_heap *list, AT) {
    size_t n = list->len;
    if (n < 2) return;
    word_slot *own = (word_slot *)list->data, *room = sort_room(n, at), *from = own, *to = room;
    for (size_t run = 1; run < n; run *= 2) {
        for (size_t start = 0; start < n; start += 2 * run) {
            size_t a = start, middle = start + run < n ? start + run : n, b = middle;
            size_t end = middle + run < n ? middle + run : n, out = start;
            while (a < middle && b < end) to[out++] = text_before(&from[b], &from[a]) ? from[b++] : from[a++];
            while (a < middle) to[out++] = from[a++];
            while (b < end) to[out++] = from[b++];
        }
        word_slot *other = from;
        from = to;
        to = other;
    }
    if (from != own) memcpy(own, from, n * sizeof *own);
    free(room);
}

static bool parse_int(view v, int64_t *out) {
    bool negative = v.n && v.p[0] == '-';
    size_t i = v.n && (v.p[0] == '-' || v.p[0] == '+');
    if (i == v.n) return false;
    uint64_t n = 0, most = (uint64_t)INT64_MAX + negative;
    for (; i < v.n; i++) {
        unsigned digit = (unsigned char)v.p[i] - (unsigned)'0';
        if (digit > 9 || n > (most - digit) / 10) return false;
        n = n * 10 + digit;
    }
    *out = negative ? (int64_t)(0 - n) : (int64_t)n;
    return true;
}

static bool parse_float(view v, double *out) {
    char text[400];
    if (!v.n || v.n >= sizeof text) return false;
    for (size_t i = 0; i < v.n; i++) {
        if (!strchr("0123456789+-.eE", v.p[i]) || !v.p[i]) return false;
    }
    memcpy(text, v.p, v.n);
    text[v.n] = 0;
    char *end;
    double value = strtod(text, &end);
    if (end != text + v.n || value - value != 0) return false;
    *out = value;
    return true;
}

int64_t qore_text_to_int(STR(self), int64_t otherwise, AT) {
    (void)at;
    int64_t n;
    return parse_int(trimmed(VIEW(self)), &n) ? n : otherwise;
}

double qore_text_to_float(STR(self), double otherwise, AT) {
    (void)at;
    double x;
    return parse_float(trimmed(VIEW(self)), &x) ? x : otherwise;
}

int64_t qore_text_is_int(STR(self), AT) {
    (void)at;
    int64_t n;
    return parse_int(trimmed(VIEW(self)), &n);
}

qore_heap *qore_text_html(STR(self), AT) {
    view s = VIEW(self);
    qore_heap *h = heap_create(1, at);
    size_t done = 0;
    for (size_t i = 0; i < s.n; i++) {
        view by;
        switch (s.p[i]) {
        case '&': by = LIT("&amp;"); break;
        case '<': by = LIT("&lt;"); break;
        case '>': by = LIT("&gt;"); break;
        case '"': by = LIT("&quot;"); break;
        case '\'': by = LIT("&#39;"); break;
        default: continue;
        }
        append_view(h, (view){s.p + done, i - done}, at);
        append_view(h, by, at);
        done = i + 1;
    }
    append_view(h, (view){s.p + done, s.n - done}, at);
    return h;
}

qore_heap *qore_text_url_encode(STR(self), AT) {
    static const char hex[] = "0123456789ABCDEF";
    view s = VIEW(self);
    qore_heap *h = heap_create(1, at);
    for (size_t i = 0; i < s.n; i++) {
        unsigned char c = (unsigned char)s.p[i];
        bool plain = (c >= '0' && c <= '9') || (c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z') || (c && strchr("-_.~", c));
        char code[3] = {'%', hex[c >> 4], hex[c & 15]};
        append_view(h, plain ? (view){s.p + i, 1} : (view){code, 3}, at);
    }
    return h;
}

static int hex_digit(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    c = lower_char(c);
    return c >= 'a' && c <= 'f' ? c - 'a' + 10 : -1;
}

/* Undo `%41` and, in forms and queries, `+`. */
static void url_decode(buf *out, view s, bool plus) {
    for (size_t i = 0; i < s.n; i++) {
        char c = s.p[i];
        if (c == '%' && i + 2 < s.n && hex_digit(s.p[i + 1]) >= 0 && hex_digit(s.p[i + 2]) >= 0) {
            c = (char)(hex_digit(s.p[i + 1]) * 16 + hex_digit(s.p[i + 2]));
            i += 2;
        } else if (c == '+' && plus) {
            c = ' ';
        }
        put(out, &c, 1);
    }
}

qore_heap *qore_text_url_decode(STR(self), AT) {
    buf out = {0};
    url_decode(&out, VIEW(self), true);
    qore_heap *h = new_text((view){out.p, out.n}, at);
    free(out.p);
    return h;
}

/* ----- JSON ----- */

void qore__json_text(STR(value), qore_heap *out, AT) {
    static const char hex[] = "0123456789abcdef";
    view s = VIEW(value);
    size_t done = 0;
    append_chars(out, "\"", 1, at);
    for (size_t i = 0; i < s.n; i++) {
        unsigned char c = (unsigned char)s.p[i];
        if (c >= 0x20 && c != '"' && c != '\\') continue;
        char code[6] = {'\\', (char)c, '0', '0', hex[c >> 4], hex[c & 15]};
        size_t n = 2;
        switch (c) {
        case '"': case '\\': break;
        case '\n': code[1] = 'n'; break;
        case '\r': code[1] = 'r'; break;
        case '\t': code[1] = 't'; break;
        default: code[1] = 'u'; n = 6;
        }
        append_view(out, (view){s.p + done, i - done}, at);
        append_view(out, (view){code, n}, at);
        done = i + 1;
    }
    append_view(out, (view){s.p + done, s.n - done}, at);
    append_chars(out, "\"", 1, at);
}

/* JSON has no infinity and no NaN. */
void qore__json_float(double value, qore_heap *out, AT) {
    if (value - value != 0) {
        append_chars(out, "null", 4, at);
    } else {
        qore_text_append_float(out, value, at);
    }
}

qore_heap *qore_json_raw(STR(value), AT) {
    return new_text(VIEW(value), at);
}

/* One value of a document that was read before. The values inside a list or an
 * object follow it; `next` is the first node after them. */
typedef struct {
    uint32_t start, size, key, key_size, next;
    int32_t count;
} json_node;

typedef struct {
    const char *p, *end;
    /* Where to note every value, or null. */
    buf *nodes;
    const char *document;
} cursor;

static void json_space(cursor *c) {
    while (c->p < c->end && (*c->p == ' ' || *c->p == '\n' || *c->p == '\r' || *c->p == '\t')) c->p++;
}

static bool json_take(cursor *c, char wanted) {
    json_space(c);
    if (c->p == c->end || *c->p != wanted) return false;
    c->p++;
    return true;
}

/* Skip a string and report what is between its quotes. */
static bool json_string(cursor *c, view *inside) {
    if (!json_take(c, '"')) return false;
    const char *start = c->p;
    while (c->p < c->end) {
        unsigned char ch = (unsigned char)*c->p++;
        if (ch == '"') {
            *inside = (view){start, (size_t)(c->p - 1 - start)};
            return true;
        }
        if (ch < 0x20) return false;
        if (ch == '\\') {
            if (c->p == c->end) return false;
            char e = *c->p++;
            if (e == 'u') {
                for (int i = 0; i < 4; i++) {
                    if (c->p == c->end || hex_digit(*c->p++) < 0) return false;
                }
            } else if (!e || !strchr("\"\\/bfnrt", e)) {
                return false;
            }
        }
    }
    return false;
}

static bool json_digits(cursor *c) {
    const char *start = c->p;
    while (c->p < c->end && *c->p >= '0' && *c->p <= '9') c->p++;
    return c->p > start;
}

static bool json_number(cursor *c) {
    if (c->p < c->end && *c->p == '-') c->p++;
    const char *first = c->p;
    if (!json_digits(c) || (*first == '0' && c->p - first > 1)) return false;
    if (c->p < c->end && *c->p == '.') {
        c->p++;
        if (!json_digits(c)) return false;
    }
    if (c->p < c->end && (*c->p == 'e' || *c->p == 'E')) {
        c->p++;
        if (c->p < c->end && (*c->p == '+' || *c->p == '-')) c->p++;
        if (!json_digits(c)) return false;
    }
    return true;
}

/* Copy a string, undoing its escapes. */
static void json_unescape(buf *out, view s) {
    for (size_t i = 0; i < s.n; i++) {
        char c = s.p[i];
        if (c != '\\') {
            put(out, &c, 1);
            continue;
        }
        c = s.p[++i];
        switch (c) {
        case 'b': c = '\b'; break;
        case 'f': c = '\f'; break;
        case 'n': c = '\n'; break;
        case 'r': c = '\r'; break;
        case 't': c = '\t'; break;
        case 'u': {
            uint32_t code = 0;
            for (int k = 1; k <= 4; k++) code = code * 16 + (uint32_t)hex_digit(s.p[i + (size_t)k]);
            i += 4;
            if (code >= 0xD800 && code < 0xDC00 && i + 6 < s.n && s.p[i + 1] == '\\' && s.p[i + 2] == 'u') {
                uint32_t low = 0;
                for (int k = 3; k <= 6; k++) low = low * 16 + (uint32_t)hex_digit(s.p[i + (size_t)k]);
                if (low >= 0xDC00 && low < 0xE000) {
                    code = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                    i += 6;
                }
            }
            if (code >= 0xD800 && code < 0xE000) code = 0xFFFD;
            char utf8[4];
            size_t n;
            if (code < 0x80) {
                utf8[0] = (char)code, n = 1;
            } else if (code < 0x800) {
                utf8[0] = (char)(0xC0 | code >> 6), utf8[1] = (char)(0x80 | (code & 63)), n = 2;
            } else if (code < 0x10000) {
                utf8[0] = (char)(0xE0 | code >> 12), utf8[1] = (char)(0x80 | (code >> 6 & 63));
                utf8[2] = (char)(0x80 | (code & 63)), n = 3;
            } else {
                utf8[0] = (char)(0xF0 | code >> 18), utf8[1] = (char)(0x80 | (code >> 12 & 63));
                utf8[2] = (char)(0x80 | (code >> 6 & 63)), utf8[3] = (char)(0x80 | (code & 63)), n = 4;
            }
            put(out, utf8, n);
            continue;
        }
        default: break;
        }
        put(out, &c, 1);
    }
}

static bool json_key_is(view key, view wanted) {
    /* An escape is longer than what it stands for. */
    if (key.n < wanted.n) return false;
    if (key.n == wanted.n) return same(key, wanted) && !memchr(key.p, '\\', key.n);
    if (!memchr(key.p, '\\', key.n)) return false;
    buf plain = {0};
    json_unescape(&plain, key);
    bool result = same((view){plain.p ? plain.p : "", plain.n}, wanted);
    free(plain.p);
    return result;
}

#define JSON_DEPTH 200

/* Skip one value, checking it. With a path, also find what it names: a field
 * or an index for each part. As in JavaScript, the last of equal keys wins. */
static bool json_value(cursor *c, int depth, view name, const view *path, view *found, int64_t *count) {
    json_space(c);
    if (c->p == c->end || depth > JSON_DEPTH) return false;
    const char *start = c->p;
    size_t place = 0;
    if (c->nodes) {
        json_node node = {.start = (uint32_t)(start - c->document), .key_size = (uint32_t)name.n};
        if (name.p) node.key = (uint32_t)(name.p - c->document);
        place = c->nodes->n;
        put(c->nodes, (const char *)&node, sizeof node);
    }
    int64_t n = 0;
    view next = {0}, wanted = {0};
    bool deeper = path && path->n;
    if (deeper) {
        const char *dot = memchr(path->p, '.', path->n);
        wanted = (view){path->p, dot ? (size_t)(dot - path->p) : path->n};
        next = dot ? (view){dot + 1, path->n - wanted.n - 1} : (view){path->p + path->n, 0};
    }
    char open = *c->p;
    if (open == '{' || open == '[') {
        char close = open == '{' ? '}' : ']';
        int64_t index = -1;
        if (deeper && open == '[' && !parse_int(wanted, &index)) index = -1;
        c->p++;
        if (!json_take(c, close)) {
            do {
                bool match = deeper && open == '[' && n == index;
                view key = {0};
                if (open == '{') {
                    if (!json_string(c, &key) || !json_take(c, ':')) return false;
                    match = deeper && json_key_is(key, wanted);
                }
                if (match) *found = (view){0};
                if (!json_value(c, depth + 1, key, match ? &next : NULL, found, count)) return false;
                n++;
            } while (json_take(c, ','));
            if (!json_take(c, close)) return false;
        }
    } else if (open == '"') {
        view inside;
        if (!json_string(c, &inside)) return false;
        n = -1;
    } else if (open == '-' || (open >= '0' && open <= '9')) {
        if (!json_number(c)) return false;
        n = -1;
    } else {
        view left = {c->p, (size_t)(c->end - c->p)}, word = LIT("null");
        if (open == 't') word = LIT("true");
        if (open == 'f') word = LIT("false");
        if (left.n < word.n || memcmp(left.p, word.p, word.n)) return false;
        c->p += word.n;
        n = -1;
    }
    if (c->nodes) {
        json_node *node = (json_node *)(void *)(c->nodes->p + place);
        node->size = (uint32_t)(c->p - start);
        node->count = (int32_t)n;
        node->next = (uint32_t)(c->nodes->n / sizeof *node);
    }
    if (path && !path->n) {
        *found = (view){start, (size_t)(c->p - start)};
        *count = n;
    }
    return true;
}

/* Documents up to this size are kept with their nodes, so that the next look at
 * the same document does not read it again. */
#define JSON_KEEP (1 << 20)

QORE_LOCAL struct {
    buf document, nodes;
    bool filled, sound;
    /* The element of a list that was last asked for: the next one is near. */
    uint32_t list, element;
    int64_t index;
} seen;

static void json_note(view document) {
    seen.filled = false;
    seen.document.n = seen.nodes.n = 0;
    put(&seen.document, document.p, document.n);
    cursor c = {seen.document.p, seen.document.p + document.n, &seen.nodes, seen.document.p};
    seen.sound = json_value(&c, 0, (view){0}, NULL, NULL, NULL);
    json_space(&c);
    if (c.p != c.end) seen.sound = false;
    seen.index = -1;
    seen.filled = true;
}

/* The node that `path` names, or null. */
static const json_node *json_find(view path) {
    const json_node *nodes = (const json_node *)(const void *)seen.nodes.p;
    uint32_t at = 0;
    while (path.n) {
        const char *dot = memchr(path.p, '.', path.n);
        view wanted = {path.p, dot ? (size_t)(dot - path.p) : path.n};
        path = dot ? (view){dot + 1, path.n - wanted.n - 1} : (view){0};
        const json_node *in = &nodes[at];
        uint32_t child = at + 1, match = 0;
        if (seen.document.p[in->start] == '[') {
            int64_t index, from = 0;
            if (!parse_int(wanted, &index) || index < 0 || index >= in->count) return NULL;
            if (seen.index >= 0 && seen.list == at && seen.index <= index) child = seen.element, from = seen.index;
            for (; from < index; from++) child = nodes[child].next;
            seen.list = at, seen.element = match = child, seen.index = index;
        } else if (seen.document.p[in->start] == '{') {
            for (; child < in->next; child = nodes[child].next) {
                if (json_key_is((view){seen.document.p + nodes[child].key, nodes[child].key_size}, wanted)) match = child;
            }
        }
        if (!match) return NULL;
        at = match;
    }
    return &nodes[at];
}

/* The value that `path` names, or nothing if there is none or the document is
 * broken anywhere. */
static view json_at(view document, view path, int64_t *count) {
    if (!document.n) return (view){0};
    if (document.n <= JSON_KEEP) {
        if (!seen.filled || !same(document, (view){seen.document.p, seen.document.n})) json_note(document);
        const json_node *node = seen.sound ? json_find(path) : NULL;
        if (!node) return (view){0};
        if (count) *count = node->count;
        return (view){document.p + node->start, node->size};
    }
    cursor c = {document.p, document.p + document.n, NULL, NULL};
    view found = {0};
    int64_t n = -1;
    if (!json_value(&c, 0, (view){0}, &path, &found, &n)) return (view){0};
    json_space(&c);
    if (c.p != c.end) return (view){0};
    if (count) *count = n;
    return found;
}

int64_t qore_text_is_json(STR(self), AT) {
    (void)at;
    return json_at(VIEW(self), LIT(""), NULL).p != NULL;
}

int64_t qore_text_json_has(STR(self), STR(path), AT) {
    (void)at;
    return json_at(VIEW(self), VIEW(path), NULL).p != NULL;
}

int64_t qore_text_json_len(STR(self), STR(path), AT) {
    (void)at;
    int64_t count = -1;
    return json_at(VIEW(self), VIEW(path), &count).p ? count : -1;
}

qore_heap *qore_text_json_get(STR(self), STR(path), AT) {
    view v = json_at(VIEW(self), VIEW(path), NULL);
    if (!v.p || v.p[0] != '"') return new_text(v, at);
    buf plain = {0};
    json_unescape(&plain, (view){v.p + 1, v.n - 2});
    qore_heap *h = new_text((view){plain.p, plain.n}, at);
    free(plain.p);
    return h;
}

int64_t qore_text_json_int(STR(self), STR(path), int64_t otherwise, AT) {
    (void)at;
    int64_t n;
    return parse_int(json_at(VIEW(self), VIEW(path), NULL), &n) ? n : otherwise;
}

double qore_text_json_float(STR(self), STR(path), double otherwise, AT) {
    (void)at;
    double x;
    return parse_float(json_at(VIEW(self), VIEW(path), NULL), &x) ? x : otherwise;
}

int64_t qore_text_json_bool(STR(self), STR(path), int64_t otherwise, AT) {
    (void)at;
    view v = json_at(VIEW(self), VIEW(path), NULL);
    return v.p && v.p[0] == 't' ? 1 : v.p && v.p[0] == 'f' ? 0 : otherwise;
}

/* ----- files and environment ----- */

/* Read a whole file. False if there is none. */
static bool read_file(const char *path, buf *out) {
    file_info info;
    if (!find_file(path, &info) || (info.st_mode & S_IFMT) != S_IFREG) return false;
    FILE *f = open_file(path, "rb");
    if (!f) return false;
    size_t got;
    do {
        got = fread(room(out, 65536), 1, 65536, f);
        out->n += got;
    } while (got);
    bool fine = !ferror(f);
    fclose(f);
    return fine;
}

/* Paths with a zero inside would name another file. */
static char *path_string(view path, AT) {
    if (!path.n || memchr(path.p, 0, path.n)) fail_with("invalid file path", at);
    return c_string(path);
}

qore_heap *qore_file_read(STR(path), AT) {
    view name = VIEW(path);
    char *p = path_string(name, at);
    buf content = {0};
    errno = 0;
    if (!read_file(p, &content)) fail_about("cannot read file", name, errno ? strerror(errno) : "not a file", at);
    free(p);
    qore_heap *h = new_text((view){content.p, content.n}, at);
    free(content.p);
    return h;
}

int64_t qore_file_exists(STR(path), AT) {
    char *p = path_string(VIEW(path), at);
    file_info info;
    bool found = find_file(p, &info);
    free(p);
    return found;
}

static int64_t write_file(view path, view content, const char *mode, AT) {
    char *p = path_string(path, at);
    FILE *f = open_file(p, mode);
    free(p);
    if (!f) return 0;
    bool fine = fwrite(content.p, 1, content.n, f) == content.n;
    return fclose(f) == 0 && fine;
}

int64_t qore_file_write(STR(path), STR(content), AT) {
    return write_file(VIEW(path), VIEW(content), "wb", at);
}

int64_t qore_file_append(STR(path), STR(content), AT) {
    return write_file(VIEW(path), VIEW(content), "ab", at);
}

qore_heap *qore_env_get(STR(name), STR(otherwise), AT) {
    char *n = c_string(VIEW(name));
#ifdef _WIN32
    wchar_t *w = wide(n);
    const wchar_t *value = _wgetenv(w);
    free(w);
    free(n);
    buf plain = {0};
    if (value) put_wide(&plain, value);
    qore_heap *h = new_text(value ? (view){plain.p, plain.n} : VIEW(otherwise), at);
    free(plain.p);
    return h;
#else
    const char *value = getenv(n);
    free(n);
    return new_text(value ? (view){value, strlen(value)} : VIEW(otherwise), at);
#endif
}

/* ----- time and random numbers ----- */

static int64_t clock_ms(void) {
#ifdef _WIN32
    FILETIME t; /* in steps of 100 ns since 1601 */
    GetSystemTimeAsFileTime(&t);
    return (int64_t)(((uint64_t)t.dwHighDateTime << 32 | t.dwLowDateTime) / 10000) - 11644473600000;
#else
    struct timespec t;
    timespec_get(&t, TIME_UTC);
    return (int64_t)t.tv_sec * 1000 + t.tv_nsec / 1000000;
#endif
}

int64_t qore_time_now(AT) {
    (void)at;
    return clock_ms();
}

static struct tm utc(int64_t ms) {
    time_t seconds = (time_t)(ms / 1000);
    struct tm parts = {0};
#ifdef _WIN32
    gmtime_s(&parts, &seconds);
#else
    gmtime_r(&seconds, &parts);
#endif
    return parts;
}

qore_heap *qore_time_format(int64_t ms, AT) {
    if (ms < 0 || ms > 253402300799999) fail_with("time out of range", at);
    struct tm t = utc(ms);
    char text[80];
    int n = snprintf(text, sizeof text, "%04d-%02d-%02dT%02d:%02d:%02d.%03dZ", t.tm_year + 1900, t.tm_mon + 1, t.tm_mday,
                     t.tm_hour, t.tm_min, t.tm_sec, (int)(ms % 1000));
    return new_text((view){text, (size_t)n}, at);
}

#ifdef _WIN32
extern int rand_s(unsigned int *);
#elif defined(__linux__)
#include <sys/random.h>
#endif

/* Random bytes that nobody can predict. */
static void random_bytes(unsigned char *out, size_t n) {
#ifdef _WIN32
    for (size_t i = 0; i < n; i++) {
        unsigned int word;
        if (rand_s(&word)) out_of_memory();
        out[i] = (unsigned char)word;
    }
#elif defined(__linux__)
    while (n) {
        ssize_t got = getrandom(out, n, 0);
        if (got < 0 && errno != EINTR) {
            fputs("qore panic: the system has no random numbers\n", stderr);
            exit(101);
        }
        if (got > 0) out += got, n -= (size_t)got;
    }
#else
    arc4random_buf(out, n);
#endif
}

int64_t qore_random_int(int64_t low, int64_t high, AT) {
    if (low >= high) fail_with("random::int needs low < high", at);
    uint64_t span = (uint64_t)high - (uint64_t)low, n;
    /* Drop the values that would make some results more likely. */
    uint64_t reject = (0 - span) % span;
    do random_bytes((unsigned char *)&n, sizeof n);
    while (n < reject);
    return (int64_t)((uint64_t)low + n % span);
}

qore_heap *qore_random_token(AT) {
    static const char hex[] = "0123456789abcdef";
    unsigned char bytes[16];
    char text[32];
    random_bytes(bytes, sizeof bytes);
    for (int i = 0; i < 16; i++) text[2 * i] = hex[bytes[i] >> 4], text[2 * i + 1] = hex[bytes[i] & 15];
    return new_text((view){text, 32}, at);
}

/* ----- key-value store -----
 *
 * Entries are in the order they were first set. Removed ones leave a hole
 * until the next time they are counted off by `db::key`. With a file, every
 * change is added to its end, so a program that stops half way loses at most
 * the change it was writing. */

typedef struct {
    char *key, *value; /* key is NULL in a hole */
    size_t key_len, value_len, hash;
} db_entry;

static struct {
    db_entry *entries;
    uint32_t *index; /* entry + 1, or 0 */
    size_t count, used, capacity, slots;
    FILE *file;
    bool unsaved, shared;
} db;

static size_t hash_bytes(view v) {
    uint64_t h = 0x9E3779B97F4A7C15u ^ v.n;
    while (v.n >= 8) {
        uint64_t word;
        memcpy(&word, v.p, 8);
        h = (h ^ word) * 0xff51afd7ed558ccdu;
        h ^= h >> 32;
        v.p += 8, v.n -= 8;
    }
    while (v.n--) h = (h ^ (unsigned char)*v.p++) * 0x100000001b3u;
    h ^= h >> 29;
    return (size_t)(h * 0xbf58476d1ce4e5b9u >> 16);
}

/* The slot of `key`, or the empty slot where it belongs. */
static size_t db_slot(view key, size_t hash) {
    size_t slot = hash & (db.slots - 1);
    while (db.index[slot]) {
        const db_entry *e = &db.entries[db.index[slot] - 1];
        if (e->key && e->hash == hash && same((view){e->key, e->key_len}, key)) break;
        slot = (slot + 1) & (db.slots - 1);
    }
    return slot;
}

/* Close the holes and make the index fit. */
static void db_rebuild(void) {
    size_t kept = 0;
    for (size_t i = 0; i < db.used; i++) {
        if (db.entries[i].key) db.entries[kept++] = db.entries[i];
    }
    db.used = kept;
    size_t slots = 64;
    while (slots < (kept + 1) * 4) slots *= 2;
    free(db.index);
    db.index = must(calloc(slots, sizeof *db.index));
    db.slots = slots;
    for (size_t i = 0; i < kept; i++) {
        db.index[db_slot((view){db.entries[i].key, db.entries[i].key_len}, db.entries[i].hash)] = (uint32_t)i + 1;
    }
}

static db_entry *db_find(view key) {
    if (!db.count) return NULL;
    uint32_t at = db.index[db_slot(key, hash_bytes(key))];
    return at ? &db.entries[at - 1] : NULL;
}

static void db_put(view key, view value) {
    char *copy = must(malloc(value.n + 1));
    memcpy(copy, value.p, value.n);
    db_entry *e = db_find(key);
    if (e) {
        free(e->value);
    } else {
        if ((db.used + 1) * 2 > db.slots) db_rebuild();
        if (db.used >= UINT32_MAX - 1) out_of_memory();
        if (db.used == db.capacity) {
            db.capacity = db.capacity ? db.capacity * 2 : 64;
            db.entries = must(realloc(db.entries, db.capacity * sizeof *db.entries));
        }
        size_t hash = hash_bytes(key), slot = db_slot(key, hash);
        e = &db.entries[db.used++];
        *e = (db_entry){.key = c_string(key), .key_len = key.n, .hash = hash};
        db.index[slot] = (uint32_t)db.used;
        db.count++;
    }
    e->value = copy;
    e->value_len = value.n;
}

static bool db_drop(view key) {
    db_entry *e = db_find(key);
    if (!e) return false;
    free(e->key);
    free(e->value);
    e->key = e->value = NULL; /* its slot keeps the search going past it */
    db.count--;
    return true;
}

static void db_line(FILE *f, char kind, view key, view value) {
    fprintf(f, "%c %zu %zu\n", kind, key.n, value.n);
    fwrite(key.p, 1, key.n, f);
    fwrite(value.p, 1, value.n, f);
    fputc('\n', f);
}

static void db_log(char kind, view key, view value) {
    if (!db.file) return;
    db_line(db.file, kind, key, value);
    db.unsaved = true;
}

/* Hand changes to the system before anyone is told about them. */
static void db_save(void) {
    if (!db.unsaved) return;
    db.unsaved = false;
    if (fflush(db.file) != 0) {
        fputs("qore panic: cannot save the db file\n", stderr);
        _exit(101);
    }
}

static void db_check(AT) {
    if (db.shared) fail_with("db:: cannot be used with several web::workers, which do not share memory", at);
}

/* Read `<digits><stop>`. */
static bool db_number(view *s, char stop, size_t *out) {
    size_t n = 0, i = 0;
    while (i < s->n && i < 12 && s->p[i] >= '0' && s->p[i] <= '9') n = n * 10 + (size_t)(s->p[i++] - '0');
    if (!i || i >= s->n || s->p[i] != stop) return false;
    s->p += i + 1, s->n -= i + 1;
    *out = n;
    return true;
}

void qore_db_open(STR(path), AT) {
    FIRST_THREAD(at);
    db_check(at);
    view name = VIEW(path);
    if (db.file || db.count) fail_with("db::open must come first, and only once", at);
    char *p = path_string(name, at);
    buf old = {0};
    file_info info;
    bool known = find_file(p, &info);
    (void)known;
    if (known && !read_file(p, &old)) fail_about("cannot read", name, NULL, at);
    view header = LIT("qore-db 1\n"), s = {old.p ? old.p : "", old.n};
    if (s.n >= header.n && memcmp(s.p, header.p, header.n) == 0) {
        s.p += header.n, s.n -= header.n;
    } else if (s.n) {
        fail_about("not a db file:", name, NULL, at);
    }
    size_t changes = 0;
    while (s.n > 2 && s.p[1] == ' ') {
        view line = {s.p + 2, s.n - 2};
        size_t key, value;
        if (!db_number(&line, ' ', &key) || !db_number(&line, '\n', &value) || line.n < key + value + 1) break;
        if (line.p[key + value] != '\n') break;
        view k = {line.p, key};
        if (s.p[0] == '=') {
            db_put(k, (view){line.p + key, value});
        } else if (s.p[0] == '-') {
            db_drop(k);
        } else {
            break;
        }
        changes++;
        s.p = line.p + key + value + 1, s.n = line.n - key - value - 1;
    }
    /* Start again from what is left if much of the file is out of date, or if
       its end is damaged. */
    if (!old.n || s.n || changes > db.count * 2 + 100) {
        char *next = must(malloc(strlen(p) + 5));
        strcat(strcpy(next, p), ".new");
        FILE *f = open_file(next, "wb");
        if (!f) fail_about("cannot write", name, strerror(errno), at);
#ifndef _WIN32
        /* A new store may hold secrets: only its owner can read it. */
        fchmod(fileno(f), known ? info.st_mode & 0777 : 0600);
#endif
        fwrite(header.p, 1, header.n, f);
        for (size_t i = 0; i < db.used; i++) {
            db_entry *e = &db.entries[i];
            if (e->key) db_line(f, '=', (view){e->key, e->key_len}, (view){e->value, e->value_len});
        }
        bool fine = !ferror(f);
        fine = fclose(f) == 0 && fine;
        if (!fine || !move_file(next, p)) fail_about("cannot write", name, strerror(errno), at);
        free(next);
    }
    db.file = open_file(p, "ab");
    if (!db.file) fail_about("cannot write", name, strerror(errno), at);
    free(old.p);
    free(p);
}

void qore_db_set(STR(key), STR(value), AT) {
    FIRST_THREAD(at);
    db_check(at);
    db_put(VIEW(key), VIEW(value));
    db_log('=', VIEW(key), VIEW(value));
}

qore_heap *qore_db_get(STR(key), AT) {
    FIRST_THREAD(at);
    db_check(at);
    const db_entry *e = db_find(VIEW(key));
    return new_text(e ? (view){e->value, e->value_len} : LIT(""), at);
}

int64_t qore_db_has(STR(key), AT) {
    FIRST_THREAD(at);
    db_check(at);
    return db_find(VIEW(key)) != NULL;
}

int64_t qore_db_remove(STR(key), AT) {
    FIRST_THREAD(at);
    db_check(at);
    if (!db_drop(VIEW(key))) return 0;
    db_log('-', VIEW(key), LIT(""));
    return 1;
}

int64_t qore_db_len(AT) {
    FIRST_THREAD(at);
    db_check(at);
    return (int64_t)db.count;
}

qore_heap *qore_db_key(int64_t index, AT) {
    FIRST_THREAD(at);
    db_check(at);
    if ((uint64_t)index >= db.count) fail_with("db::key index out of bounds", at);
    if (db.used != db.count) db_rebuild();
    const db_entry *e = &db.entries[index];
    return new_text((view){e->key, e->key_len}, at);
}
