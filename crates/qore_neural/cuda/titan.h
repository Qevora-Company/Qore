#ifndef QORE_TITAN_H
#define QORE_TITAN_H
#include <stddef.h>
#ifdef __cplusplus
extern "C" {
#endif
int qore_titan_abi(void);
const char* qore_titan_last_error(void);
void* qore_titan_create(int query_heads, int kv_heads, int context, int head_dim,
    int device, int quantized, const void* keys, const void* values,
    size_t elements, const float* key_scales, const float* value_scales, size_t scales);
int qore_titan_decode(void* cache, const float* query, size_t count,
    float* output, size_t output_count, float* kernel_ms);
void qore_titan_destroy(void* cache);
#ifdef __cplusplus
}
#endif
#endif
