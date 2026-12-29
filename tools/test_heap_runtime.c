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

int64_t qore_main(void) {
    qore_str *at = literal("test");
    qore_str *label = literal("qore");
    qore_str *doubled = literal("qoreqore");
    for (int pass = 0; pass < 100; pass++) {
        qore_heap *v = qore_vec_new(at);
        for (int64_t i = 0; i < 10000; i++)
            qore_vec_push(v, &i, at);
        qore_heap *copy = qore_heap_clone(v, at);
        int64_t n = -17;
        qore_vec_set(v, 9999, &n, at);
        qore_vec_pop(v, &n, at);
        assert(n == -17);
        qore_vec_get(copy, 9999, &n, at);
        assert(n == 9999 && qore_heap_len(copy) == 10000);
        qore_heap_drop(v);
        qore_heap_drop(copy);
        qore_heap *t = qore_text_new(label, at);
        qore_text_append_text(t, t, at);
        assert(qore_text_eq(t, doubled));
        qore_text_append_text(t, t, at); /* self append triggers growth */
        assert(qore_heap_len(t) == 16);
        qore_heap_drop(t);
        assert(qore_heap_bytes() == 0);
    }
    free(at);
    free(label);
    free(doubled);
    return 0;
}
