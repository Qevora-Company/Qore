/* Minimal Qore runtime, compiled and linked into every program. */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* Layout of string literals emitted by the compiler. */
typedef struct {
    uint64_t len;
    char data[];
} qore_str;

static void newline_if(int64_t newline) {
    if (newline) putchar('\n');
}

void qore_print_int(int64_t v, int64_t newline) {
    printf("%lld", (long long)v);
    newline_if(newline);
}

void qore_print_float(double v, int64_t newline) {
    char buf[40];
    if (v != v) {
        strcpy(buf, "nan");
    } else if (v - v != 0) {
        strcpy(buf, v > 0 ? "inf" : "-inf");
    } else {
        /* Shortest form that reads back as the same value. */
        for (int precision = 1; precision <= 17; precision++) {
            snprintf(buf, sizeof buf, "%.*g", precision, v);
            if (strtod(buf, NULL) == v) break;
        }
        if (!strpbrk(buf, ".e")) strcat(buf, ".0");
    }
    fputs(buf, stdout);
    newline_if(newline);
}

void qore_print_bool(int64_t v, int64_t newline) {
    fputs(v ? "true" : "false", stdout);
    newline_if(newline);
}

void qore_print_str(const qore_str *s, int64_t newline) {
    fwrite(s->data, 1, (size_t)s->len, stdout);
    newline_if(newline);
}

int64_t qore_str_eq(const qore_str *a, const qore_str *b) {
    return a->len == b->len && memcmp(a->data, b->data, (size_t)a->len) == 0;
}

void qore_copy(void *dst, const void *src, int64_t words) {
    memmove(dst, src, (size_t)words * 8);
}

void qore_fill(int64_t *dst, int64_t value, int64_t count) {
    for (int64_t i = 0; i < count; i++) dst[i] = value;
}

static void fail(const char *message, size_t len, const qore_str *at) {
    fflush(stdout);
    fputs("qore panic: ", stderr);
    fwrite(message, 1, len, stderr);
    fputs(" at ", stderr);
    fwrite(at->data, 1, (size_t)at->len, stderr);
    fputc('\n', stderr);
    exit(101);
}

void qore_panic(const qore_str *message, const qore_str *at) {
    fail(message->data, (size_t)message->len, at);
}

/* Failed compiler-inserted checks. Codes match the backend's `Check` enum. */
void qore_trap(int64_t code, const qore_str *at) {
    static const char *const messages[] = {
        "integer overflow",
        "division by zero",
        "array index out of bounds",
        "float cannot be converted to int",
        "shift count must be 0..63",
    };
    const char *m = messages[code];
    fail(m, strlen(m), at);
}

extern int64_t qore_main(void);

int main(void) {
    int64_t status = qore_main();
    fflush(stdout);
    return (int)status;
}

/* Scoped heap owners. One element is eight bytes for vectors, one byte for
 * text. The compiler never exposes interior addresses to Qore expressions.
 * Accounting includes allocated capacity and headers, not allocator metadata. */
typedef struct qore_heap {
    size_t len, cap, width;
    unsigned char *data;
} qore_heap;

#define QORE_HEAP_LIMIT ((size_t)1024 * 1024 * 1024)
#define QORE_OBJECT_LIMIT ((size_t)256 * 1024 * 1024)
static size_t heap_bytes;

static void heap_fail(const char *message, const qore_str *at) {
    fail(message, strlen(message), at);
}

static qore_heap *heap_create(size_t width, const qore_str *at) {
    if (heap_bytes > QORE_HEAP_LIMIT - sizeof(qore_heap))
        heap_fail("heap allocation limit exceeded", at);
    qore_heap *h = (qore_heap *)calloc(1, sizeof *h);
    if (!h) heap_fail("heap allocation failed", at);
    h->width = width;
    heap_bytes += sizeof *h;
    return h;
}

static void reserve_elements(qore_heap *h, size_t need, const qore_str *at) {
    size_t max = QORE_OBJECT_LIMIT / h->width;
    if (need > max) heap_fail("heap object capacity limit exceeded", at);
    if (need <= h->cap) return;
    size_t cap = h->cap ? h->cap : 8;
    while (cap < need) {
        if (cap > max / 2) { cap = max; break; }
        cap *= 2;
    }
    size_t delta = (cap - h->cap) * h->width;
    if (delta > QORE_HEAP_LIMIT - heap_bytes) {
        cap = need;
        delta = (cap - h->cap) * h->width;
        if (delta > QORE_HEAP_LIMIT - heap_bytes)
            heap_fail("heap allocation limit exceeded", at);
    }
    unsigned char *p = (unsigned char *)realloc(h->data, cap * h->width);
    if (!p) heap_fail("heap allocation failed", at);
    h->data = p;
    h->cap = cap;
    heap_bytes += delta;
}

qore_heap *qore_vec_new(const qore_str *at) {
    return heap_create(8, at);
}

void qore_heap_drop(qore_heap *h) {
    if (!h) return;
    heap_bytes -= sizeof *h + h->cap * h->width;
    free(h->data);
    free(h);
}

qore_heap *qore_heap_clone(const qore_heap *h, const qore_str *at) {
    qore_heap *copy = heap_create(h->width, at);
    reserve_elements(copy, h->len, at);
    if (h->len) memcpy(copy->data, h->data, h->len * h->width);
    copy->len = h->len;
    return copy;
}

int64_t qore_heap_len(const qore_heap *h) { return (int64_t)h->len; }
int64_t qore_heap_capacity(const qore_heap *h) { return (int64_t)h->cap; }
int64_t qore_heap_bytes(void) { return (int64_t)heap_bytes; }
void qore_heap_clear(qore_heap *h) { h->len = 0; }

void qore_heap_reserve(qore_heap *h, int64_t count, const qore_str *at) {
    if (count < 0 || (uint64_t)count > QORE_OBJECT_LIMIT / h->width)
        heap_fail("heap object capacity limit exceeded", at);
    reserve_elements(h, (size_t)count, at);
}

static size_t vec_offset(const qore_heap *h, int64_t index, const qore_str *at) {
    if (index < 0 || (uint64_t)index >= h->len)
        heap_fail("vector index out of bounds", at);
    return (size_t)index * 8;
}

void qore_vec_push(qore_heap *h, const void *value, const qore_str *at) {
    reserve_elements(h, h->len + 1, at);
    memcpy(h->data + h->len * 8, value, 8);
    h->len++;
}

void qore_vec_get(const qore_heap *h, int64_t index, void *out, const qore_str *at) {
    size_t offset = vec_offset(h, index, at);
    memcpy(out, h->data + offset, 8);
}

void qore_vec_set(qore_heap *h, int64_t index, const void *value, const qore_str *at) {
    size_t offset = vec_offset(h, index, at);
    memcpy(h->data + offset, value, 8);
}

void qore_vec_pop(qore_heap *h, void *out, const qore_str *at) {
    if (!h->len) heap_fail("pop from empty vector", at);
    h->len--;
    memcpy(out, h->data + h->len * 8, 8);
}

void qore_text_append(qore_heap *h, const qore_str *s, const qore_str *at) {
    if (s->len > QORE_OBJECT_LIMIT - h->len)
        heap_fail("heap object capacity limit exceeded", at);
    size_t n = (size_t)s->len;
    reserve_elements(h, h->len + n, at);
    if (n) memcpy(h->data + h->len, s->data, n);
    h->len += n;
}

qore_heap *qore_text_new(const qore_str *s, const qore_str *at) {
    qore_heap *h = heap_create(1, at);
    qore_text_append(h, s, at);
    return h;
}

void qore_text_append_text(qore_heap *h, const qore_heap *other, const qore_str *at) {
    size_t n = other->len;
    if (n > QORE_OBJECT_LIMIT - h->len)
        heap_fail("heap object capacity limit exceeded", at);
    reserve_elements(h, h->len + n, at);
    /* May append to itself, including after realloc: read other->data only
       after growing the buffer. */
    if (n) memmove(h->data + h->len, other->data, n);
    h->len += n;
}

int64_t qore_text_eq(const qore_heap *h, const qore_str *s) {
    return h->len == s->len && (!h->len || memcmp(h->data, s->data, h->len) == 0);
}

void qore_print_text(const qore_heap *h, int64_t newline) {
    if (h->len) fwrite(h->data, 1, h->len, stdout);
    newline_if(newline);
}
