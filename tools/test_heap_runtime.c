/* Native runtime test, compiled with ASan/UBSan. Keeping the runtime in
 * the same translation unit checks the exact C signatures. */
#include "../crates/qore_codegen/runtime/qore_rt.c"
#include <assert.h>

static qore_str *literal(const char *value) {
    size_t len = strlen(value);
    qore_str *s = malloc(sizeof *s + len);
    assert(s);
    s->len = len;
    memcpy(s->data, value, len);
    return s;
}

static void qore_heap_clear_for_test(qore_heap *h) { h->len = 0; }

int64_t qore_main(void) {
    qore_str *at = literal("test");
    qore_str *label = literal("qore");
    qore_str *doubled = literal("qoreqore");
    for (int pass = 0; pass < 100; pass++) {
        qore_heap *v = qore_vec_new(8, at);
        /* Element access is compiled inline; do here what the backend emits. */
        for (int64_t i = 0; i < 10000; i++) {
            if (v->len == v->cap) qore_vec_grow(v, at);
            ((int64_t *)v->data)[v->len++] = i;
        }
        qore_heap *copy = qore_heap_clone(v, at);
        ((int64_t *)v->data)[9999] = -17;
        assert(((int64_t *)copy->data)[9999] == 9999 && copy->len == 10000);
        qore_heap_drop(v);
        qore_heap_drop(copy);
        qore_heap *t = qore_text_new(label, at);
        qore_text_append_text(t, t, at);
        assert(qore_text_eq(t, doubled));
        qore_text_append_text(t, t, at); /* self append triggers growth */
        assert(t->len == 16);
        qore_heap_drop(t);
        /* Structs of three words, through growth and a copy. */
        v = qore_vec_new(24, at);
        for (int64_t i = 0; i < 100; i++) {
            if (v->len == v->cap) qore_vec_grow(v, at);
            int64_t item[3] = {i, -i, 7};
            memcpy(v->data + 24 * v->len++, item, sizeof item);
        }
        copy = qore_heap_clone(v, at);
        assert(((int64_t *)copy->data)[3 * 99 + 1] == -99);
        qore_heap_drop(v);
        qore_heap_drop(copy);
        /* Text built from values, including the longest float there is. */
        t = qore_text_new(label, at);
        qore_text_append_int(t, INT64_MIN, at);
        qore_text_append_bool(t, 0, at);
        qore_text_append_float(t, 30.0, at);
        qore_text_append_fixed(t, 2.0 / 3.0, 2, at);
        qore_str *joined = literal("qore-9223372036854775808false30.00.67");
        assert(qore_text_eq(t, joined));
        free(joined);
        qore_heap_clear_for_test(t);
        qore_text_append_fixed(t, -1.7976931348623157e308, 17, at);
        assert(t->len == 1 + 309 + 1 + 17);
        qore_heap_drop(t);
        /* Every short-copy length, plus the first memmove length. */
        for (size_t n = 0; n <= 17; n++) {
            const char *digits = "0123456789abcdefg";
            char text[18] = {0};
            memcpy(text, digits, n);
            qore_str *part = literal(text);
            t = qore_text_new(part, at);
            qore_text_append(t, part, at);
            assert(t->len == 2 * n);
            assert(!n || (!memcmp(t->data, digits, n) && !memcmp(t->data + n, digits, n)));
            qore_heap_drop(t);
            free(part);
        }
        assert(qore_heap_bytes() == 0);
    }
    free(at);
    free(label);
    free(doubled);
    return 0;
}
