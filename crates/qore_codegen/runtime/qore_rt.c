/* Minimal Qore runtime, compiled and linked into every program. */
#if defined(__linux__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE 1 /* mremap */
#endif
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#if defined(__linux__) && defined(__LP64__)
#include <sys/mman.h>
#endif

/* Release builds compile this file together with the program, where the short
 * append path is worth copying into every caller. */
#define QORE_INLINE static inline __attribute__((always_inline))
#define QORE_COLD __attribute__((cold, noinline))

/* Variables that each thread of a program with tasks has for itself. */
#ifdef QORE_THREADS
#define QORE_LOCAL static _Thread_local
#else
#define QORE_LOCAL static
#endif

/* Decimal digits of v, written to end at `end`. Returns the first one. */
static char *format_int(char *end, int64_t v) {
    static const char pairs[] =
        "0001020304050607080910111213141516171819202122232425262728293031323334353637383940414243444546474849"
        "5051525354555657585960616263646566676869707172737475767778798081828384858687888990919293949596979899";
    uint64_t rest = v < 0 ? 0 - (uint64_t)v : (uint64_t)v;
    while (rest >= 100) {
        end -= 2;
        memcpy(end, pairs + rest % 100 * 2, 2);
        rest /= 100;
    }
    if (rest >= 10) {
        end -= 2;
        memcpy(end, pairs + rest * 2, 2);
    } else {
        *--end = (char)('0' + rest);
    }
    if (v < 0) *--end = '-';
    return end;
}

/* Layout of string literals emitted by the compiler. */
typedef struct {
    uint64_t len;
    char data[];
} qore_str;

#ifdef QORE_THREADS
/* Each thread collects its line, so that the lines of two threads never mix. */
QORE_LOCAL struct {
    char *p;
    size_t n, cap;
} line;

static void line_flush(void) {
    if (line.n) fwrite(line.p, 1, line.n, stdout);
    line.n = 0;
}

static void out_bytes(const void *p, size_t n) {
    if (line.cap - line.n < n) {
        size_t cap = line.cap ? line.cap : 256;
        while (cap - line.n < n) cap *= 2;
        char *more = (char *)realloc(line.p, cap);
        if (!more) {
            line_flush();
            fwrite(p, 1, n, stdout);
            return;
        }
        line.p = more;
        line.cap = cap;
    }
    if (n) memcpy(line.p + line.n, p, n);
    line.n += n;
}

static void newline_if(int64_t newline) {
    if (!newline) return;
    out_bytes("\n", 1);
    line_flush();
}
#else
static void line_flush(void) {}

static void out_bytes(const void *p, size_t n) { fwrite(p, 1, n, stdout); }

static void newline_if(int64_t newline) {
    if (newline) putchar('\n');
}
#endif

void qore_print_int(int64_t v, int64_t newline) {
    char buf[24], *end = buf + sizeof buf, *first = format_int(end, v);
    out_bytes(first, (size_t)(end - first));
    newline_if(newline);
}

/* Fixed notation of the largest double needs 309 digits before the point. */
#define FLOAT_BYTES 352

static void special_float(char *buf, double v) {
    strcpy(buf, v != v ? "nan" : v > 0 ? "inf" : "-inf");
}

/* Numbers of everyday size with few decimals: the first number of decimals
 * that reads back as the same value. Both sides of the division are exact, so
 * its result is what reading the digits gives. */
static int short_float(char *buf, double v) {
    static const double scales[] = {1, 10, 100, 1000, 10000, 100000, 1000000};
    double size = v < 0 ? -v : v;
    if (!(size >= 0.001 && size < 1e9)) return 0;
    for (int decimals = 0; decimals < 7; decimals++) {
        int64_t n = (int64_t)(size * scales[decimals] + 0.5);
        if ((double)n / scales[decimals] != size) continue;
        if (!decimals) n *= 10, decimals = 1;
        char digits[24], *end = digits + sizeof digits, *first = format_int(end, n);
        while (end - first <= decimals) *--first = '0';
        if (v < 0) *buf++ = '-';
        size_t whole = (size_t)(end - first) - (size_t)decimals;
        memcpy(buf, first, whole);
        buf[whole] = '.';
        memcpy(buf + whole + 1, first + whole, (size_t)decimals);
        buf[whole + 1 + (size_t)decimals] = 0;
        return 1;
    }
    return 0;
}

static void format_float(char *buf, double v) {
    if (v - v != 0) {
        special_float(buf, v);
    } else if (!short_float(buf, v)) {
        /* Fewest digits that read back as the same value. */
        int decimals = 0;
        while (decimals < 17) {
            snprintf(buf, FLOAT_BYTES, "%.*e", decimals, v);
            if (strtod(buf, NULL) == v) break;
            decimals++;
        }
        /* Everyday sizes are written without an exponent. */
        int exponent = atoi(strchr(buf, 'e') + 1);
        if (exponent >= -5 && exponent < 16) {
            decimals = decimals > exponent ? decimals - exponent : 0;
            snprintf(buf, FLOAT_BYTES, "%.*f", decimals, v);
            if (!decimals) strcat(buf, ".0");
        }
    }
}

static void format_fixed(char *buf, double v, int64_t decimals) {
    if (v - v != 0) {
        special_float(buf, v);
    } else {
        snprintf(buf, FLOAT_BYTES, "%.*f", (int)decimals, v);
    }
}

void qore_print_float(double v, int64_t newline) {
    char buf[FLOAT_BYTES];
    format_float(buf, v);
    out_bytes(buf, strlen(buf));
    newline_if(newline);
}

void qore_print_fixed(double v, int64_t decimals) {
    char buf[FLOAT_BYTES];
    format_fixed(buf, v, decimals);
    out_bytes(buf, strlen(buf));
}

void qore_print_bool(int64_t v, int64_t newline) {
    out_bytes(v ? "true" : "false", v ? 4 : 5);
    newline_if(newline);
}

void qore_print_str(const qore_str *s, int64_t newline) {
    out_bytes(s->data, (size_t)s->len);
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

/* Both sides of a failed comparison, shown below the panic message. */
QORE_LOCAL struct {
    enum { NOTE_NONE, NOTE_INT, NOTE_FLOAT, NOTE_BOOL, NOTE_STR } kind;
    int64_t integer;
    double real;
    const char *data;
    size_t len;
} notes[2];

void qore_note_int(int64_t v, int64_t side) {
    notes[side].kind = NOTE_INT;
    notes[side].integer = v;
}

void qore_note_float(double v, int64_t side) {
    notes[side].kind = NOTE_FLOAT;
    notes[side].real = v;
}

void qore_note_bool(int64_t v, int64_t side) {
    notes[side].kind = NOTE_BOOL;
    notes[side].integer = v;
}

void qore_note_str(const qore_str *s, int64_t side) {
    notes[side].kind = NOTE_STR;
    notes[side].data = s->data;
    notes[side].len = (size_t)s->len;
}

static void print_notes(void) {
    for (int side = 0; side < 2; side++) {
        char buf[FLOAT_BYTES];
        if (notes[side].kind == NOTE_NONE) continue;
        fputs(side ? "  right: " : "  left:  ", stderr);
        switch (notes[side].kind) {
        case NOTE_INT: fprintf(stderr, "%lld", (long long)notes[side].integer); break;
        case NOTE_FLOAT: format_float(buf, notes[side].real); fputs(buf, stderr); break;
        case NOTE_BOOL: fputs(notes[side].integer ? "true" : "false", stderr); break;
        default:
            fputc('"', stderr);
            if (notes[side].len) fwrite(notes[side].data, 1, notes[side].len, stderr);
            fputc('"', stderr);
        }
        fputc('\n', stderr);
    }
}

/* Last words of a part of the runtime that others are waiting for. */
static void (*qore_on_fail)(void);

#ifdef QORE_THREADS
/* Returns only in the first thread that panics. */
static void fail_alone(void);
#endif

static void fail(const char *message, size_t len, const qore_str *at) {
#ifdef QORE_THREADS
    fail_alone();
#endif
    line_flush();
    void (*last)(void) = qore_on_fail;
    qore_on_fail = 0;
    if (last) last();
    fflush(stdout);
    fputs("qore panic: ", stderr);
    fwrite(message, 1, len, stderr);
    fputs(" at ", stderr);
    fwrite(at->data, 1, (size_t)at->len, stderr);
    fputc('\n', stderr);
    print_notes();
    exit(101);
}

void qore_panic(const qore_str *message, const qore_str *at) {
    fail(message->data, (size_t)message->len, at);
}

/* Failed compiler-inserted checks. Codes match the backend's `Check` enum. */
QORE_COLD void qore_trap(int64_t code, const qore_str *at) {
    static const char *const messages[] = {
        "integer overflow",
        "division by zero",
        "array index out of bounds",
        "float cannot be converted to int",
        "shift count must be 0..63",
        "vector index out of bounds",
        "pop from empty vector",
    };
    const char *m = messages[code];
    fail(m, strlen(m), at);
}

/* Which test `qore test` wants this process to run. */
int64_t qore_test_index(void) {
    const char *s = getenv("QORE_TEST");
    return s ? strtoll(s, NULL, 10) : -1;
}

extern int64_t qore_main(void);

#ifdef _WIN32
__declspec(dllimport) unsigned int __stdcall GetConsoleOutputCP(void);
__declspec(dllimport) int __stdcall SetConsoleOutputCP(unsigned int);
static unsigned int old_page;
static void restore_page(void) { SetConsoleOutputCP(old_page); }

/* Text is UTF-8. Leave the console as it was afterwards. */
static void console(void) {
    old_page = GetConsoleOutputCP();
    if (old_page && old_page != 65001 && SetConsoleOutputCP(65001)) atexit(restore_page);
}
#else
static void console(void) {}
#endif

/* What the program was started with. */
static int arg_count;
static char **arg_values;

int main(int argc, char **argv) {
    arg_count = argc;
    arg_values = argv;
    (void)arg_count, (void)arg_values;
    console();
    int64_t status = qore_main();
    line_flush();
    fflush(stdout);
    return (int)status;
}

/* Scoped heap owners. One element is one byte for text and vec[bool], eight
 * bytes for other scalars, and the size of the element for structs, arrays
 * and enums.
 * Accounting includes allocated capacity and headers, not allocator metadata. */
typedef struct qore_heap {
    /* The same places where addresses are shorter, as in WebAssembly. */
    _Alignas(8) size_t len;
    _Alignas(8) size_t cap;
    _Alignas(8) uint32_t width;
    /* Bytes for elements right behind the header, used until they are too few. */
    uint32_t room;
    _Alignas(8) unsigned char *data;
} qore_heap;

/* The compiler reads and writes these fields directly. Keep the offsets in
 * step with the backend's `heap` module. */
_Static_assert(offsetof(qore_heap, len) == 0 && offsetof(qore_heap, cap) == 8 &&
                   offsetof(qore_heap, data) == 24 && sizeof(qore_heap) == 32,
               "heap header layout must match the compiler");

#define QORE_HEAP_LIMIT ((size_t)1024 * 1024 * 1024)
#define QORE_OBJECT_LIMIT ((size_t)256 * 1024 * 1024)
/* Negative in a thread that drops more than it made: values move between
 * threads with their memory. */
QORE_LOCAL int64_t heap_bytes;

static void heap_fail(const char *message, const qore_str *at) {
    fail(message, strlen(message), at);
}

static void count_header(const qore_str *at) {
    if (heap_bytes > (int64_t)(QORE_HEAP_LIMIT - sizeof(qore_heap)))
        heap_fail("heap allocation limit exceeded", at);
    heap_bytes += (int64_t)sizeof(qore_heap);
}

/* Small pieces of memory, by size. They are cut from larger blocks, and a freed
 * piece waits here for the next list of its size, so programs that build many
 * short texts and lists get memory in a few instructions. The blocks stay with
 * the program until it ends. Each thread has its own pieces, and hands them over
 * when it has many, so memory also returns when one thread frees what another
 * one made. */
#define QORE_SMALL ((size_t)256)
#if defined(__SANITIZE_ADDRESS__) || defined(__wasm__)
#define QORE_PIECES 0 /* so that the sanitizer sees every use after a free */
#elif defined(__has_feature)
#if __has_feature(address_sanitizer)
#define QORE_PIECES 0
#endif
#endif
#ifndef QORE_PIECES
#define QORE_PIECES 1
#endif

#if QORE_PIECES
#define QORE_BLOCK ((size_t)64 * 1024)
#define QORE_KEEP 4096 /* pieces of one size before a thread hands them over */
/* What a free piece holds. The smallest one has room for both. It lies where
 * values of other types were, so the compiler may not reorder the two. */
typedef struct __attribute__((may_alias)) piece {
    struct piece *next;
    union {
        struct piece *more; /* in the first piece of a shared list: the next list */
        unsigned char *end; /* in the rest of a block */
    } u;
} piece;

QORE_LOCAL struct {
    piece *first;
    int64_t count; /* freed minus reused since the last hand-over */
} pieces[QORE_SMALL / 8 + 1];
QORE_LOCAL unsigned char *block_next, *block_end;

static piece *shared_pieces[QORE_SMALL / 8 + 1], *shared_rests;
static char pieces_busy;

/* Held for a few instructions at a time. */
static void pieces_lock(void) {
    while (__atomic_test_and_set(&pieces_busy, __ATOMIC_ACQUIRE)) {}
}
static void pieces_unlock(void) { __atomic_clear(&pieces_busy, __ATOMIC_RELEASE); }

QORE_INLINE int is_piece(size_t size) { return size - 16 <= QORE_SMALL - 16 && size % 8 == 0; }

static QORE_COLD void *piece_cut(size_t size) {
    if ((size_t)(block_end - block_next) < size) {
        size_t i = size / 8;
        pieces_lock();
        piece *p = shared_pieces[i];
        if (p) shared_pieces[i] = p->u.more;
        piece *rest = p ? NULL : shared_rests;
        if (rest) shared_rests = rest->next;
        pieces_unlock();
        if (p) {
            pieces[i].first = p->next;
            pieces[i].count = 0;
            return p;
        }
        if (rest) {
            block_next = (unsigned char *)rest;
            block_end = rest->u.end;
        } else {
            unsigned char *block = (unsigned char *)malloc(QORE_BLOCK);
            if (!block) return NULL;
            block_next = block;
            block_end = block + QORE_BLOCK;
        }
    }
    void *p = block_next;
    block_next += size;
    return p;
}

static QORE_COLD void pieces_share(size_t i) {
    piece *p = pieces[i].first;
    pieces[i].first = NULL;
    pieces[i].count = 0;
    if (!p) return;
    pieces_lock();
    p->u.more = shared_pieces[i];
    shared_pieces[i] = p;
    pieces_unlock();
}

QORE_INLINE void *piece_new(size_t size) {
    if (!is_piece(size)) return malloc(size);
    piece *p = pieces[size / 8].first;
    if (!p) return piece_cut(size);
    pieces[size / 8].first = p->next;
    pieces[size / 8].count--;
    return p;
}

QORE_INLINE void piece_free(void *old, size_t size) {
    if (!old || !is_piece(size)) {
        free(old);
        return;
    }
    piece *p = (piece *)old;
    p->next = pieces[size / 8].first;
    pieces[size / 8].first = p;
    if (++pieces[size / 8].count >= QORE_KEEP) pieces_share(size / 8);
}

/* Leaves the pieces of a thread that ends to the others. */
__attribute__((unused)) static void pieces_clean(void) {
    for (size_t i = 0; i <= QORE_SMALL / 8; i++) pieces_share(i);
    if ((size_t)(block_end - block_next) >= QORE_SMALL) {
        piece *rest = (piece *)(void *)block_next;
        rest->u.end = block_end;
        pieces_lock();
        rest->next = shared_rests;
        shared_rests = rest;
        pieces_unlock();
    }
    block_next = block_end = NULL;
}
#else
QORE_INLINE void *piece_new(size_t size) { return malloc(size); }
QORE_INLINE void piece_free(void *p, size_t size) {
    (void)size;
    free(p);
}
__attribute__((unused)) static void pieces_clean(void) {}
#endif

static unsigned char *piece_resize(unsigned char *old, size_t old_size, size_t size) {
    if (size > QORE_SMALL && old_size > QORE_SMALL) return (unsigned char *)realloc(old, size);
    unsigned char *p = (unsigned char *)piece_new(size);
    if (!p) return NULL;
    if (old_size) memcpy(p, old, old_size < size ? old_size : size);
    piece_free(old, old_size);
    return p;
}

/* Element storage of `size` bytes. */
#if defined(__linux__) && defined(__LP64__)
/* From this size on, storage lies in a mapping of its own that starts at a huge
 * page boundary and asks for huge pages, which makes access in random order much
 * cheaper. It grows by moving page tables, not bytes. */
#define QORE_LARGE ((size_t)2 * 1024 * 1024)

/* Elements start at a different offset in each mapping. If all lists started at
 * the same one, equal indexes in two lists would compete for the same place in
 * the processor's caches. */
#define QORE_SHIFT ((size_t)4096 + 256)
#define QORE_SHIFTS 16

/* The last large mapping that was freed, so a loop that makes and drops a big
 * list does not return its memory to the system every time. */
QORE_LOCAL unsigned char *spare;
QORE_LOCAL size_t spare_size;

static size_t large_offset(const unsigned char *p) { return (uintptr_t)p & (QORE_LARGE - 1); }

/* The whole mapping behind `size` bytes that start at `offset`. */
static size_t mapped_size(size_t offset, size_t size) {
    const size_t page = 64 * 1024; /* the largest page size in common use */
    return (offset + size + page - 1) & ~(page - 1);
}

static void storage_free(unsigned char *p, size_t size) {
    if (size < QORE_LARGE) {
        piece_free(p, size);
        return;
    }
    size = mapped_size(large_offset(p), size);
    p -= large_offset(p);
    if (size > spare_size) {
        unsigned char *smaller = spare;
        size_t smaller_size = spare_size;
        spare = p;
        spare_size = size;
        p = smaller;
        size = smaller_size;
    }
    if (size) munmap(p, size);
}

static QORE_COLD unsigned char *large_storage(unsigned char *old, size_t old_size, size_t size) {
    QORE_LOCAL size_t count;
    int moves = old_size >= QORE_LARGE;
    size_t offset = moves ? large_offset(old) : count++ % QORE_SHIFTS * QORE_SHIFT;
    unsigned char *p;
    size = mapped_size(offset, size);
    if (!moves && spare_size >= size) {
        p = spare;
        if (spare_size > size) munmap(p + size, spare_size - size);
        spare = NULL;
        spare_size = 0;
    } else {
        size_t room = size + QORE_LARGE;
        void *map = mmap(NULL, room, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE, -1, 0);
        if (map == MAP_FAILED) return NULL;
        size_t before = (0 - (uintptr_t)map) & (QORE_LARGE - 1);
        p = (unsigned char *)map + before;
        if (before) munmap(map, before);
        munmap(p + size, QORE_LARGE - before);
        if (moves &&
            mremap(old - offset, mapped_size(offset, old_size), size, MREMAP_MAYMOVE | MREMAP_FIXED, p) == MAP_FAILED) {
            munmap(p, size);
            return NULL;
        }
        madvise(p, size, MADV_HUGEPAGE); /* only advice: it may fail */
    }
    p += offset;
    if (!moves) {
        if (old_size) memcpy(p, old, old_size);
        piece_free(old, old_size);
    }
    return p;
}

static unsigned char *storage_resize(unsigned char *old, size_t old_size, size_t size) {
    if (size >= QORE_LARGE) return large_storage(old, old_size, size);
    return piece_resize(old, old_size, size);
}
#else
static void storage_free(unsigned char *p, size_t size) {
    piece_free(p, size);
}

static unsigned char *storage_resize(unsigned char *old, size_t old_size, size_t size) {
    return piece_resize(old, old_size, size);
}
#endif

/* `malloc` tells the compiler that nothing else leads to the new header, so an
 * append can keep the length in a register. Not inlined, where that would hold
 * for `pieces` as well. */
__attribute__((malloc, noinline)) static qore_heap *heap_create(size_t width, const qore_str *at) {
    count_header(at);
    qore_heap *h = (qore_heap *)piece_new(sizeof *h);
    if (!h) heap_fail("heap allocation failed", at);
    *h = (qore_heap){.width = (uint32_t)width};
    return h;
}

static int data_inside(const qore_heap *h) {
    return h->room && h->data == (const unsigned char *)(h + 1);
}

static QORE_COLD void grow_elements(qore_heap *h, size_t need, const qore_str *at) {
    size_t max = QORE_OBJECT_LIMIT / h->width;
    if (need > max) heap_fail("heap object capacity limit exceeded", at);
    /* Room for a short text at once: most grow a few times otherwise. */
    size_t cap = h->cap ? h->cap : h->width == 1 ? 32 : h->width <= 8 ? 8 : 4;
    while (cap < need) {
        if (cap > max / 2) { cap = max; break; }
        cap *= 2;
    }
    size_t delta = (cap - h->cap) * h->width;
    if ((int64_t)delta > (int64_t)QORE_HEAP_LIMIT - heap_bytes) {
        cap = need;
        delta = (cap - h->cap) * h->width;
        if ((int64_t)delta > (int64_t)QORE_HEAP_LIMIT - heap_bytes)
            heap_fail("heap allocation limit exceeded", at);
    }
    unsigned char *p;
    if (data_inside(h)) {
        p = storage_resize(NULL, 0, cap * h->width);
        if (p) memcpy(p, h->data, h->len * h->width);
    } else {
        p = storage_resize(h->data, h->cap * h->width, cap * h->width);
    }
    if (!p) heap_fail("heap allocation failed", at);
    h->data = p;
    h->cap = cap;
    heap_bytes += (int64_t)delta;
}

/* Capacity never exceeds the object limit, so the common case is one compare. */
static inline void reserve_elements(qore_heap *h, size_t need, const qore_str *at) {
    if (need > h->cap) grow_elements(h, need, at);
}

/* Copies at least one byte. Most texts are short, and two fixed copies that may
 * overlap cost less than a call. */
QORE_INLINE void copy_short(unsigned char *to, const unsigned char *from, size_t size) {
    if (size > 32) {
        memcpy(to, from, size);
    } else if (size >= 16) {
        memcpy(to, from, 16);
        memcpy(to + size - 16, from + size - 16, 16);
    } else if (size >= 8) {
        memcpy(to, from, 8);
        memcpy(to + size - 8, from + size - 8, 8);
    } else if (size >= 4) {
        memcpy(to, from, 4);
        memcpy(to + size - 4, from + size - 4, 4);
    } else {
        to[0] = from[0];
        to[size / 2] = from[size / 2];
        to[size - 1] = from[size - 1];
    }
}

/* A list of the `size` bytes at `from`, in one piece with the header if they
 * are few. Half as much work for the many short texts of most programs. Not
 * `malloc` to the compiler, because the header leads to memory in the piece. */
__attribute__((noinline)) static qore_heap *heap_create_filled(size_t width, const void *from, size_t size, const qore_str *at) {
    const size_t most = QORE_SMALL - sizeof(qore_heap);
    size_t room = (size + 7) & ~(size_t)7;
    if (!size || room > most || (width > 8 && room % width)) {
        qore_heap *h = heap_create(width, at);
        reserve_elements(h, size / width, at);
        if (size) memcpy(h->data, from, size);
        h->len = size / width;
        return h;
    }
    count_header(at);
    qore_heap *h = (qore_heap *)piece_new(sizeof *h + room);
    if (!h) heap_fail("heap allocation failed", at);
    *h = (qore_heap){.len = size, .cap = room, .width = (uint32_t)width, .room = (uint32_t)room};
    if (width != 1) h->len /= width, h->cap /= width;
    h->data = (unsigned char *)(h + 1);
    copy_short(h->data, (const unsigned char *)from, size);
    heap_bytes += (int64_t)room;
    return h;
}

qore_heap *qore_vec_new(int64_t width, const qore_str *at) {
    return heap_create((size_t)width, at);
}

void qore_heap_drop(qore_heap *h) {
    if (!h) return;
    heap_bytes -= (int64_t)(sizeof *h + h->cap * h->width);
    if (!data_inside(h)) storage_free(h->data, h->cap * h->width);
    piece_free(h, sizeof *h + h->room);
}

qore_heap *qore_heap_clone(const qore_heap *h, const qore_str *at) {
    return heap_create_filled(h->width, h->data, h->len * h->width, at);
}

int64_t qore_heap_bytes(void) { return heap_bytes; }

void qore_heap_reserve(qore_heap *h, int64_t count, const qore_str *at) {
    if (count < 0 || (uint64_t)count > QORE_OBJECT_LIMIT / h->width)
        heap_fail("heap object capacity limit exceeded", at);
    reserve_elements(h, (size_t)count, at);
}

/* Out-of-line growth path of a push; element access is compiled inline. */
QORE_COLD void qore_vec_grow(qore_heap *h, const qore_str *at) {
    reserve_elements(h, h->len + 1, at);
}

/* Appends are often a few bytes, where a memcpy call costs more than the copy.
 * Each branch reads all of its input before writing, so ranges may overlap. */
QORE_INLINE void copy_bytes(unsigned char *dst, const unsigned char *src, size_t n) {
    if (n > 16) {
        memmove(dst, src, n);
    } else if (n >= 8) {
        uint64_t a, b;
        memcpy(&a, src, 8);
        memcpy(&b, src + n - 8, 8);
        memcpy(dst, &a, 8);
        memcpy(dst + n - 8, &b, 8);
    } else if (n >= 4) {
        uint32_t a, b;
        memcpy(&a, src, 4);
        memcpy(&b, src + n - 4, 4);
        memcpy(dst, &a, 4);
        memcpy(dst + n - 4, &b, 4);
    } else if (n) {
        unsigned char a = src[0], b = src[n / 2], c = src[n - 1];
        dst[0] = a;
        dst[n / 2] = b;
        dst[n - 1] = c;
    }
}

QORE_INLINE void append_chars(qore_heap *h, const char *data, size_t n, const qore_str *at) {
    if (n > QORE_OBJECT_LIMIT - h->len)
        heap_fail("heap object capacity limit exceeded", at);
    reserve_elements(h, h->len + n, at);
    copy_bytes(h->data + h->len, (const unsigned char *)data, n);
    h->len += n;
}

void qore_text_append(qore_heap *h, const qore_str *s, const qore_str *at) {
    append_chars(h, s->data, (size_t)s->len, at);
}

qore_heap *qore_text_new(const qore_str *s, const qore_str *at) {
    return heap_create_filled(1, s->data, (size_t)s->len, at);
}

void qore_text_append_text(qore_heap *h, const qore_heap *other, const qore_str *at) {
    size_t n = other->len;
    if (n > QORE_OBJECT_LIMIT - h->len)
        heap_fail("heap object capacity limit exceeded", at);
    reserve_elements(h, h->len + n, at);
    /* May append to itself, including after realloc: read other->data only
       after growing the buffer. */
    copy_bytes(h->data + h->len, other->data, n);
    h->len += n;
}

void qore_text_append_int(qore_heap *h, int64_t v, const qore_str *at) {
    char buf[24], *end = buf + sizeof buf, *first = format_int(end, v);
    append_chars(h, first, (size_t)(end - first), at);
}

void qore_text_append_float(qore_heap *h, double v, const qore_str *at) {
    char buf[FLOAT_BYTES];
    format_float(buf, v);
    append_chars(h, buf, strlen(buf), at);
}

void qore_text_append_fixed(qore_heap *h, double v, int64_t decimals, const qore_str *at) {
    char buf[FLOAT_BYTES];
    format_fixed(buf, v, decimals);
    append_chars(h, buf, strlen(buf), at);
}

void qore_text_append_bool(qore_heap *h, int64_t v, const qore_str *at) {
    append_chars(h, v ? "true" : "false", v ? 4 : 5, at);
}

int64_t qore_text_eq_text(const qore_heap *a, const qore_heap *b) {
    return a->len == b->len && (!a->len || memcmp(a->data, b->data, a->len) == 0);
}

void qore_note_text(const qore_heap *h, int64_t side) {
    notes[side].kind = NOTE_STR;
    notes[side].data = (const char *)h->data;
    notes[side].len = h->len;
}

void qore_panic_text(const qore_heap *message, const qore_str *at) {
    fail(message->len ? (const char *)message->data : "", message->len, at);
}

int64_t qore_text_eq(const qore_heap *h, const qore_str *s) {
    return h->len == s->len && (!h->len || memcmp(h->data, s->data, h->len) == 0);
}

void qore_print_text(const qore_heap *h, int64_t newline) {
    if (h->len) out_bytes(h->data, h->len);
    newline_if(newline);
}
