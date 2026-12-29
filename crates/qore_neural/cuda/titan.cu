// Qore Titan: resident CUDA GQA decode, split-position stable softmax.
// Layout: [kv_head][position][head_dimension]. No model weights or tokenizer.
#include "titan.h"
#include <cuda_runtime.h>
#include <cmath>
#include <cstddef>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <new>
#include <stdexcept>
#include <string>

namespace {
constexpr int TILE = 64, THREADS = 128, MAX_DIM = 256;
thread_local char error[512] = {};
struct Shape { int qh, kh, n, d, tiles; };
void check(cudaError_t e, const char* where) {
    if (e != cudaSuccess) throw std::runtime_error(std::string(where) + ": " + cudaGetErrorString(e));
}
void fail(const char* msg) { std::snprintf(error, sizeof(error), "%s", msg); }
template<class T> void allocate(T*& ptr, size_t count) {
    check(cudaMalloc(reinterpret_cast<void**>(&ptr), count * sizeof(T)), "cudaMalloc");
}
template<class T> void upload(T*& ptr, const T* src, size_t count) {
    allocate(ptr, count);
    check(cudaMemcpy(ptr, src, count * sizeof(T), cudaMemcpyHostToDevice), "upload");
}

struct Cache {
    Shape s{};
    int device = 0;
    bool quant = false;
    float *k = nullptr, *v = nullptr, *ks = nullptr, *vs = nullptr;
    int8_t *qk = nullptr, *qv = nullptr;
    float *query = nullptr, *result = nullptr, *partials = nullptr, *stats = nullptr;
    cudaEvent_t start = nullptr, stop = nullptr;
    ~Cache() {
        cudaSetDevice(device);
        cudaFree(k); cudaFree(v); cudaFree(ks); cudaFree(vs);
        cudaFree(qk); cudaFree(qv); cudaFree(query); cudaFree(result);
        cudaFree(partials); cudaFree(stats);
        if (start) cudaEventDestroy(start);
        if (stop) cudaEventDestroy(stop);
    }
};

template<bool Q8>
__global__ void split_decode(Shape s, const float* k, const float* v, const int8_t* qk,
                             const int8_t* qv, const float* ks, const float* vs,
                             const float* q, float* partial, float* stats) {
    int h = blockIdx.x, tile = blockIdx.y, t = threadIdx.x;
    int lane = t & 31, warp = t >> 5;
    int base = tile * TILE, count = min(TILE, s.n - base);
    int kh = h / (s.qh / s.kh);
    size_t first = static_cast<size_t>(kh) * s.n + base;
    size_t part = static_cast<size_t>(h) * s.tiles + tile;
    __shared__ float query[MAX_DIM], weights[TILE];
    for (int j = t; j < s.d; j += THREADS) query[j] = q[h * s.d + j];
    __syncthreads();
    for (int i = warp; i < count; i += THREADS / 32) {
        size_t row = first + i, offset = row * s.d;
        float dot = 0.0f;
        for (int j = lane; j < s.d; j += 32) {
            float a = Q8 ? static_cast<float>(qk[offset+j]) : k[offset+j];
            dot = fmaf(query[j], a, dot);
        }
        for (int step = 16; step > 0; step >>= 1)
            dot += __shfl_down_sync(0xffffffff, dot, step);
        if (lane == 0) weights[i] = dot * (Q8 ? ks[row] : 1.0f) * rsqrtf(static_cast<float>(s.d));
    }
    __syncthreads();
    if (t == 0) {
        float m = -INFINITY;
        for (int i = 0; i < count; ++i) m = fmaxf(m, weights[i]);
        float z = 0.0f;
        for (int i = 0; i < count; ++i) {
            weights[i] = expf(weights[i] - m);
            z += weights[i];
        }
        stats[2*part] = m;
        stats[2*part+1] = z;
    }
    __syncthreads();
    for (int j = t; j < s.d; j += THREADS) {
        float acc = 0.0f;
        for (int i = 0; i < count; ++i) {
            size_t row = first + i, offset = row * s.d+j;
            float value = Q8 ? static_cast<float>(qv[offset]) * vs[row] : v[offset];
            acc = fmaf(weights[i], value, acc);
        }
        partial[part*s.d+j] = acc;
    }
}

__global__ void merge_decode(Shape s, const float* partial, const float* stats, float* output) {
    int h = blockIdx.x, t = threadIdx.x;
    size_t base = static_cast<size_t>(h) * s.tiles;
    __shared__ float m, z;
    if (t == 0) {
        m = -INFINITY;
        for (int i = 0; i < s.tiles; ++i) m = fmaxf(m, stats[2*(base+i)]);
        z = 0.0f;
        for (int i = 0; i < s.tiles; ++i)
            z += expf(stats[2*(base+i)]-m) * stats[2*(base+i)+1];
    }
    __syncthreads();
    for (int j = t; j < s.d; j += THREADS) {
        float acc = 0.0f;
        for (int i = 0; i < s.tiles; ++i)
            acc = fmaf(expf(stats[2*(base+i)]-m), partial[(base+i)*s.d+j], acc);
        output[h*s.d+j] = acc/z;
    }
}
bool finite(const float* p, size_t n) {
    if (!p) return false;
    for (size_t i=0; i<n; ++i) if (!std::isfinite(p[i])) return false;
    return true;
}
} // namespace

// ABI v1. Calls on the same handle must be serialized by the caller.
// Pointers are host buffers; lengths are element counts, not byte counts.
extern "C" int qore_titan_abi() { return 1; }
extern "C" const char* qore_titan_last_error() { return error; }
extern "C" void* qore_titan_create(int qh, int kh, int n, int d, int device, int quant,
                                  const void* k, const void* v, size_t elements,
                                  const float* ks, const float* vs, size_t scales) {
    Cache* c = nullptr;
    try {
        if (qh<1 || qh>128 || kh<1 || kh>qh || qh%kh || n<1 || n>16384 ||
            d<1 || d>MAX_DIM || (quant!=0 && quant!=1) || device<0)
            throw std::runtime_error("invalid shape, device or dtype");
        size_t count = static_cast<size_t>(kh)*n*d, rows = static_cast<size_t>(kh)*n;
        if (count>32*1024*1024 || elements!=count || !k || !v)
            throw std::runtime_error("invalid or oversized K/V cache");
        if (quant) {
            if (scales!=rows || !finite(ks,rows) || !finite(vs,rows))
                throw std::runtime_error("invalid Q8 scales");
            for (size_t i=0;i<rows;++i)
                if (ks[i]<=0 || vs[i]<=0) throw std::runtime_error("Q8 scales must be positive");
        } else if (scales || !finite(static_cast<const float*>(k),count) ||
                   !finite(static_cast<const float*>(v),count)) {
            throw std::runtime_error("invalid FP32 cache");
        }
        check(cudaSetDevice(device),"device");
        c = new Cache();
        c->device=device; c->quant=quant!=0; c->s={qh,kh,n,d,(n+TILE-1)/TILE};
        if (quant) {
            upload(c->qk,static_cast<const int8_t*>(k),count);
            upload(c->qv,static_cast<const int8_t*>(v),count);
            upload(c->ks,ks,rows); upload(c->vs,vs,rows);
        } else {
            upload(c->k,static_cast<const float*>(k),count);
            upload(c->v,static_cast<const float*>(v),count);
        }
        size_t parts=static_cast<size_t>(qh)*c->s.tiles;
        allocate(c->query,static_cast<size_t>(qh)*d);
        allocate(c->result,static_cast<size_t>(qh)*d);
        allocate(c->partials,parts*d); allocate(c->stats,parts*2);
        check(cudaEventCreate(&c->start),"start event");
        check(cudaEventCreate(&c->stop),"stop event");
        error[0]=0;
        return c;
    } catch (const std::exception& e) {
        fail(e.what()); delete c; return nullptr;
    }
}

extern "C" int qore_titan_decode(void* handle, const float* query, size_t count,
                                 float* output, size_t output_count, float* kernel_ms) {
    try {
        auto* c=static_cast<Cache*>(handle);
        if (!c || count!=static_cast<size_t>(c->s.qh)*c->s.d || output_count!=count ||
            !output || !kernel_ms || !finite(query,count))
            throw std::runtime_error("invalid decode buffers");
        check(cudaSetDevice(c->device),"device");
        check(cudaMemcpy(c->query,query,count*sizeof(float),cudaMemcpyHostToDevice),"query upload");
        dim3 grid(c->s.qh,c->s.tiles);
        check(cudaEventRecord(c->start),"record start");
        if (c->quant)
            split_decode<true><<<grid,THREADS>>>(c->s,c->k,c->v,c->qk,c->qv,c->ks,c->vs,c->query,c->partials,c->stats);
        else
            split_decode<false><<<grid,THREADS>>>(c->s,c->k,c->v,c->qk,c->qv,c->ks,c->vs,c->query,c->partials,c->stats);
        check(cudaGetLastError(),"split launch");
        merge_decode<<<c->s.qh,THREADS>>>(c->s,c->partials,c->stats,c->result);
        check(cudaGetLastError(),"merge launch");
        check(cudaEventRecord(c->stop),"record stop");
        check(cudaEventSynchronize(c->stop),"kernel execution");
        check(cudaEventElapsedTime(kernel_ms,c->start,c->stop),"kernel timing");
        check(cudaMemcpy(output,c->result,count*sizeof(float),cudaMemcpyDeviceToHost),"result download");
        if (!finite(output,count)) throw std::runtime_error("nonfinite attention output");
        error[0]=0;
        return 0;
    } catch (const std::exception& e) { fail(e.what()); return -1; }
}

extern "C" void qore_titan_destroy(void* handle) { delete static_cast<Cache*>(handle); }
