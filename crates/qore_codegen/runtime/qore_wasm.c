/* What programs for the browser have instead of a C library. It comes before
 * the runtime, whose `#include` lines find empty files. The page does what
 * WebAssembly cannot: show text, tell the time, wait, and read and write
 * numbers exactly. */
#include <stdarg.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#define JS(name) __attribute__((import_module("qore"), import_name(#name)))
JS(out) void js_out(const void *p, size_t n, int problem);
JS(stop) _Noreturn void js_stop(int status);
JS(number) int js_number(double v, int decimals, int exponent, char *to);
JS(parse) double js_parse(const char *p, size_t n);
JS(now) double js_now(void);
JS(wait) void js_wait(double ms);
JS(random) void js_random(void *p, size_t n);
JS(sin) double js_sin(double);
#define sin js_sin
JS(cos) double js_cos(double);
#define cos js_cos
JS(tan) double js_tan(double);
#define tan js_tan
JS(exp) double js_exp(double);
#define exp js_exp
JS(log) double js_log(double);
#define log js_log
JS(pow) double js_pow(double, double);
#define pow js_pow
JS(atan2) double js_atan2(double, double);
#define atan2 js_atan2

static inline double floor(double x) { return __builtin_floor(x); }
static inline double ceil(double x) { return __builtin_ceil(x); }
static inline double round(double x) {
    double down = floor(x < 0 ? -x : x), rest = (x < 0 ? -x : x) - down;
    return __builtin_copysign(rest >= 0.5 ? down + 1 : down, x);
}

/* Clang calls this to find out whether a product overflows. */
__int128 __multi3(__int128 x, __int128 y) {
    uint64_t a = (uint64_t)x, b = (uint64_t)y, low = UINT32_MAX;
    uint64_t ll = (a & low) * (b & low), lh = (a & low) * (b >> 32), hl = (a >> 32) * (b & low);
    uint64_t middle = (ll >> 32) + (lh & low) + (hl & low);
    uint64_t high = (a >> 32) * (b >> 32) + (lh >> 32) + (hl >> 32) + (middle >> 32);
    high += (uint64_t)((unsigned __int128)x >> 64) * b + a * (uint64_t)((unsigned __int128)y >> 64);
    return (__int128)((unsigned __int128)high << 64 | (middle << 32 | (ll & low)));
}

/* ----- memory ----- */

/* One instruction each, with `-mbulk-memory`. */
void *memcpy(void *restrict to, const void *restrict from, size_t n) { return __builtin_memcpy(to, from, n); }
void *memmove(void *to, const void *from, size_t n) { return __builtin_memmove(to, from, n); }
void *memset(void *to, int c, size_t n) { return __builtin_memset(to, c, n); }

int memcmp(const void *x, const void *y, size_t n) {
    const unsigned char *a = x, *b = y;
    for (; n; n--, a++, b++) {
        if (*a != *b) return *a - *b;
    }
    return 0;
}

static void *memchr(const void *p, int c, size_t n) {
    for (const unsigned char *a = p; n; n--, a++) {
        if (*a == (unsigned char)c) return (void *)a;
    }
    return NULL;
}

__attribute__((no_builtin)) size_t strlen(const char *s) {
    size_t n = 0;
    while (s[n]) n++;
    return n;
}

static char *strchr(const char *s, int c) {
    for (;; s++) {
        if (*s == (char)c) return (char *)s;
        if (!*s) return NULL;
    }
}

static char *strcpy(char *to, const char *from) { return memcpy(to, from, strlen(from) + 1); }
static char *strcat(char *to, const char *from) { return strcpy(to + strlen(to), from), to; }

/* Pieces of 16, 32, 64 bytes and so on, each after a word with its class.
 * Freed ones wait in a list for the next of their class. */
extern unsigned char __heap_base;
static uintptr_t memory_next;
static void *memory_free[32];

static size_t memory_room(const void *p) { return (size_t)16 << *(const uint32_t *)((uintptr_t)p - 16); }

__attribute__((malloc, noinline)) static void *malloc(size_t n) {
    uint32_t class = 0;
    while (((size_t)16 << class) < n) {
        if (++class > 26) return NULL;
    }
    void *p = memory_free[class];
    if (p) {
        memory_free[class] = *(void **)p;
        return p;
    }
    if (!memory_next) memory_next = ((uintptr_t)&__heap_base + 15) & ~(uintptr_t)15;
    uint64_t end = (uint64_t)memory_next + 16 + ((size_t)16 << class), have = (uint64_t)__builtin_wasm_memory_size(0) << 16;
    if (end > have) {
        /* Ask for more than needed, so that this is rare. */
        size_t pages = (size_t)((end - have + 65535) >> 16), more = pages + (size_t)(have >> 18);
        if (__builtin_wasm_memory_grow(0, more) == (size_t)-1 && __builtin_wasm_memory_grow(0, pages) == (size_t)-1) return NULL;
    }
    p = (void *)(memory_next + 16);
    *(uint32_t *)memory_next = class;
    memory_next = (uintptr_t)end;
    return p;
}

static void free(void *p) {
    if (!p) return;
    uint32_t class = *(uint32_t *)((uintptr_t)p - 16);
    *(void **)p = memory_free[class];
    memory_free[class] = p;
}

static void *calloc(size_t count, size_t size) {
    if (size && count > SIZE_MAX / size) return NULL;
    void *p = malloc(count * size);
    return p ? memset(p, 0, count * size) : NULL;
}

static void *realloc(void *p, size_t n) {
    if (!p) return malloc(n);
    size_t had = memory_room(p);
    if (n <= had) return p;
    void *more = malloc(n);
    if (!more) return NULL;
    memcpy(more, p, had);
    free(p);
    return more;
}

/* ----- output ----- */

typedef int FILE;
static FILE files[2] = {0, 1};
#define stdout (&files[0])
#define stderr (&files[1])
static char out_data[4096];
static size_t out_size;

static int fflush(FILE *f) {
    (void)f;
    if (out_size) js_out(out_data, out_size, 0);
    out_size = 0;
    return 0;
}

static size_t fwrite(const void *p, size_t size, size_t n, FILE *f) {
    if (*f) {
        fflush(stdout);
        js_out(p, size * n, 1);
        return n;
    }
    if (size * n > sizeof out_data - out_size) fflush(stdout);
    if (size * n > sizeof out_data) {
        js_out(p, size * n, 0);
        return n;
    }
    memcpy(out_data + out_size, p, size * n);
    out_size += size * n;
    return n;
}

static int fputc(int c, FILE *f) {
    char byte = (char)c;
    fwrite(&byte, 1, 1, f);
    return c;
}
static int putchar(int c) { return fputc(c, stdout); }
static int fputs(const char *s, FILE *f) { return fwrite(s, 1, strlen(s), f), 0; }

static _Noreturn void exit(int status) {
    fflush(stdout);
    js_stop(status);
}

/* ----- numbers and text ----- */

static double strtod(const char *s, char **end) {
    /* The callers allow only the letters of a number. */
    size_t i = 0, mark;
    i += s[i] == '-' || s[i] == '+';
    size_t digits = 0;
    while (s[i] >= '0' && s[i] <= '9') i++, digits++;
    if (s[i] == '.') {
        i++;
        while (s[i] >= '0' && s[i] <= '9') i++, digits++;
    }
    if (digits && (s[i] == 'e' || s[i] == 'E')) {
        mark = i++;
        i += s[i] == '-' || s[i] == '+';
        if (s[i] < '0' || s[i] > '9') i = mark;
        while (s[i] >= '0' && s[i] <= '9') i++;
    }
    if (!digits) i = 0;
    if (end) *end = (char *)s + i;
    return i ? js_parse(s, i) : 0;
}

static long long strtoll(const char *s, char **end, int base) {
    (void)end, (void)base;
    long long n = 0;
    bool negative = *s == '-';
    for (s += *s == '-' || *s == '+'; *s >= '0' && *s <= '9'; s++) n = n * 10 + (*s - '0');
    return negative ? -n : n;
}
static int atoi(const char *s) { return (int)strtoll(s, NULL, 10); }

/* The forms that the runtime uses: %c %s %.*s %d %04d %lld %zu %.*e %.*f. */
static int vsnprintf(char *to, size_t size, const char *form, va_list list) {
    size_t n = 0;
#define ADD(c)                              \
    do {                                    \
        if (n + 1 < size) to[n] = (char)(c); \
        n++;                                \
    } while (0)
    for (; *form; form++) {
        if (*form != '%') {
            ADD(*form);
            continue;
        }
        form++;
        int width = 0, decimals = -1;
        bool wide = false;
        for (; *form >= '0' && *form <= '9'; form++) width = width * 10 + (*form - '0');
        if (form[0] == '.' && form[1] == '*') form += 2, decimals = va_arg(list, int);
        for (; *form == 'l' || *form == 'z'; form++) wide = *form == 'l';
        char text[400];
        if (*form == 's') {
            const char *s = va_arg(list, const char *);
            for (size_t i = 0; (decimals < 0 || i < (size_t)decimals) && s[i]; i++) ADD(s[i]);
        } else if (*form == 'c') {
            ADD(va_arg(list, int));
        } else if (*form == 'd' || *form == 'u') {
            long long v = wide ? va_arg(list, long long) : *form == 'u' ? (long long)va_arg(list, size_t) : va_arg(list, int);
            unsigned long long rest = v < 0 ? 0 - (unsigned long long)v : (unsigned long long)v;
            int count = 0;
            do text[count++] = (char)('0' + rest % 10);
            while (rest /= 10);
            if (v < 0) ADD('-');
            for (int i = count + (v < 0); i < width; i++) ADD('0');
            while (count) ADD(text[--count]);
        } else {
            int count = js_number(va_arg(list, double), decimals, *form == 'e', text);
            for (int i = 0; i < count; i++) ADD(text[i]);
        }
    }
#undef ADD
    if (size) to[n < size ? n : size - 1] = 0;
    return (int)n;
}

static int snprintf(char *to, size_t size, const char *form, ...) {
    va_list list;
    va_start(list, form);
    int n = vsnprintf(to, size, form, list);
    va_end(list);
    return n;
}

static int fprintf(FILE *f, const char *form, ...) {
    char text[512];
    va_list list;
    va_start(list, form);
    int n = vsnprintf(text, sizeof text, form, list);
    va_end(list);
    return fputs(text, f), n;
}

/* ----- the system, which is not there ----- */

static int errno;
#define ENOENT 2
struct stat {
    int64_t st_mode, st_size;
};
#define S_IFMT 0xF000
#define S_IFREG 0x8000
#define S_IFDIR 0x4000
static int stat(const char *path, struct stat *info) { return (void)path, (void)info, -1; }
static FILE *fopen(const char *path, const char *mode) { return (void)path, (void)mode, errno = ENOENT, NULL; }
static size_t fread(void *p, size_t size, size_t n, FILE *f) { return (void)p, (void)size, (void)n, (void)f, 0; }
static int ferror(FILE *f) { return (void)f, 1; }
static int fclose(FILE *f) { return (void)f, 0; }
static int rename(const char *from, const char *to) { return (void)from, (void)to, -1; }
static int fileno(FILE *f) { return *f; }
static int fchmod(int file, int mode) { return (void)file, (void)mode, -1; }
static _Noreturn void _exit(int status) { js_stop(status); }
static const char *strerror(int why) { return (void)why, "there are no files here"; }
static char *getenv(const char *name) { return (void)name, NULL; }
static void arc4random_buf(void *p, size_t n) { js_random(p, n); }
#define os_lock() (void)0
#define os_unlock() (void)0

typedef int64_t time_t;
struct timespec {
    time_t tv_sec;
    long tv_nsec;
};
struct tm {
    int tm_year, tm_mon, tm_mday, tm_hour, tm_min, tm_sec;
};
#define TIME_UTC 1
static int timespec_get(struct timespec *t, int base) {
    int64_t ms = (int64_t)js_now();
    *t = (struct timespec){ms / 1000, (long)(ms % 1000) * 1000000};
    return base;
}

/* From 1970 on. Years start in March here, so that a leap day is the last. */
static struct tm *gmtime_r(const time_t *seconds, struct tm *t) {
    int64_t days = *seconds / 86400 + 719468, left = *seconds % 86400;
    int64_t era = days / 146097, day = days % 146097;
    int64_t year = (day - day / 1460 + day / 36524 - day / 146096) / 365;
    day -= 365 * year + year / 4 - year / 100;
    int64_t month = (5 * day + 2) / 153;
    t->tm_mday = (int)(day - (153 * month + 2) / 5) + 1;
    t->tm_mon = (int)(month < 10 ? month + 2 : month - 10);
    t->tm_year = (int)(year + era * 400 + (month >= 10)) - 1900;
    t->tm_hour = (int)(left / 3600), t->tm_min = (int)(left / 60 % 60), t->tm_sec = (int)(left % 60);
    return t;
}

int main(int argc, char **argv);
__attribute__((export_name("start"))) int start(void) { return main(0, NULL); }

void qore_time_sleep(int64_t ms, const void *at) {
    (void)at;
    fflush(stdout);
    if (ms > 0) js_wait((double)ms);
}
