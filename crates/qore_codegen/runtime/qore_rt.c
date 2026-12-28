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
