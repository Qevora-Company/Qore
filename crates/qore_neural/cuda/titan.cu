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

// Genesis checkpoint inference extension to ABI 1. All weights, intermediates,
// and growing K/V rows stay on one device; only the token ID and final logits
// cross the host boundary. The weight layout is the schema-1 Rust checkpoint.
namespace {
struct Model {
    Cache cache;
    int vocab=0, width=0, capacity=0;
    float *weights=nullptr, *x=nullptr, *residual=nullptr, *ff=nullptr,
          *hidden=nullptr, *logits=nullptr;
    size_t pos=0, q=0, k=0, v=0, o=0, ff1=0, ff2=0, head=0;
    ~Model() {
        cudaSetDevice(cache.device);
        cudaFree(weights); cudaFree(x); cudaFree(residual);
        cudaFree(ff); cudaFree(hidden); cudaFree(logits);
    }
};

__global__ void embed_token(const float* weights, size_t pos, int token,
                            int position, int d, float* x) {
    int j=threadIdx.x;
    if (j<d) x[j]=weights[token*d+j]+weights[pos+position*d+j];
}

// Three independent projections in one launch. The cache's single-head layout
// is [position][dimension]; newly written K/V rows do not overwrite the prefix.
__global__ void project_qkv(const float* x, const float* weights, size_t q_offset,
                            size_t k_offset, size_t v_offset, int d, int position,
                            float* q, float* k, float* v) {
    int j=blockIdx.x*blockDim.x+threadIdx.x;
    if (j>=3*d) return;
    int group=j/d, col=j%d;
    size_t offset=group==0?q_offset:group==1?k_offset:v_offset;
    float sum=0.0f;
    for (int i=0;i<d;++i) sum=fmaf(x[i],weights[offset+i*d+col],sum);
    if (group==0) q[col]=sum;
    else if (group==1) k[position*d+col]=sum;
    else v[position*d+col]=sum;
}

// Row-vector times matrix, optional residual and tanh. Each thread computes
// one output column; adjacent lanes access contiguous columns of each row.
__global__ void model_linear(const float* x, const float* weights, size_t offset,
                             int input, int output, const float* skip, bool activation,
                             float* y) {
    int col=blockIdx.x*blockDim.x+threadIdx.x;
    if (col>=output) return;
    float sum=0.0f;
    for (int i=0;i<input;++i) sum=fmaf(x[i],weights[offset+i*output+col],sum);
    if (skip) sum+=skip[col];
    y[col]=activation?tanhf(sum):sum;
}
}

extern "C" void* qore_titan_model_create(int vocab, int width, int context,
                                         int device, const float* weights, size_t count) {
    Model* m=nullptr;
    try {
        if (vocab<2 || vocab>512 || width<2 || width>128 || context<2 ||
            context>256 || device<0) throw std::runtime_error("invalid model shape or device");
        size_t d=width, square=d*d;
        size_t expected=static_cast<size_t>(vocab)*d*2+static_cast<size_t>(context)*d+6*square;
        if (count!=expected || !finite(weights,count))
            throw std::runtime_error("invalid model weight count or nonfinite weights");
        check(cudaSetDevice(device),"model device");
        m=new Model();
        auto& c=m->cache;
        c.device=device; c.s={1,1,0,width,0};
        m->vocab=vocab; m->width=width; m->capacity=context;
        m->pos=static_cast<size_t>(vocab)*d;
        m->q=m->pos+context*d; m->k=m->q+square; m->v=m->k+square;
        m->o=m->v+square; m->ff1=m->o+square; m->ff2=m->ff1+square; m->head=m->ff2+square;
        upload(m->weights,weights,count);
        allocate(c.k,context*d); allocate(c.v,context*d);
        allocate(c.query,d); allocate(c.result,d);
        size_t tiles=(context+TILE-1)/TILE;
        allocate(c.partials,tiles*d); allocate(c.stats,tiles*2);
        allocate(m->x,d); allocate(m->residual,d); allocate(m->ff,d); allocate(m->hidden,d);
        allocate(m->logits,static_cast<size_t>(vocab));
        check(cudaEventCreate(&c.start),"model start event");
        check(cudaEventCreate(&c.stop),"model stop event");
        error[0]=0;
        return m;
    } catch (const std::exception& e) { fail(e.what()); delete m; return nullptr; }
}

extern "C" int qore_titan_model_reset(void* handle) {
    try {
        auto* m=static_cast<Model*>(handle);
        if (!m) throw std::runtime_error("null model handle");
        // Every push synchronizes before publishing a new context length.
        m->cache.s.n=0; m->cache.s.tiles=0;
        error[0]=0;
        return 0;
    } catch (const std::exception& e) { fail(e.what()); return -1; }
}

extern "C" int qore_titan_model_push(void* handle, int token, float* logits,
                                     size_t count, float* kernel_ms) {
    try {
        auto* m=static_cast<Model*>(handle);
        if (!m || token<0 || token>=m->vocab || m->cache.s.n>=m->capacity ||
            count!=static_cast<size_t>(m->vocab) || !logits || !kernel_ms)
            throw std::runtime_error("invalid token, context capacity or output buffer");
        auto& c=m->cache;
        const int d=m->width, position=c.s.n;
        Shape s=c.s; s.n=position+1; s.tiles=(s.n+TILE-1)/TILE;
        check(cudaSetDevice(c.device),"model device");
        check(cudaEventRecord(c.start),"model start");
        embed_token<<<1,THREADS>>>(m->weights,m->pos,token,position,d,m->x);
        check(cudaGetLastError(),"embedding launch");
        project_qkv<<<(3*d+THREADS-1)/THREADS,THREADS>>>(m->x,m->weights,m->q,m->k,m->v,d,position,c.query,c.k,c.v);
        check(cudaGetLastError(),"QKV launch");
        split_decode<false><<<dim3(1,s.tiles),THREADS>>>(s,c.k,c.v,nullptr,nullptr,nullptr,nullptr,c.query,c.partials,c.stats);
        check(cudaGetLastError(),"model attention launch");
        merge_decode<<<1,THREADS>>>(s,c.partials,c.stats,c.result);
        check(cudaGetLastError(),"model attention merge");
        model_linear<<<1,THREADS>>>(c.result,m->weights,m->o,d,d,m->x,false,m->residual);
        check(cudaGetLastError(),"attention output launch");
        model_linear<<<1,THREADS>>>(m->residual,m->weights,m->ff1,d,d,nullptr,true,m->ff);
        check(cudaGetLastError(),"FFN activation launch");
        model_linear<<<1,THREADS>>>(m->ff,m->weights,m->ff2,d,d,m->residual,false,m->hidden);
        check(cudaGetLastError(),"FFN output launch");
        model_linear<<<(m->vocab+THREADS-1)/THREADS,THREADS>>>(m->hidden,m->weights,m->head,d,m->vocab,nullptr,false,m->logits);
        check(cudaGetLastError(),"vocabulary projection launch");
        check(cudaEventRecord(c.stop),"model stop");
        check(cudaEventSynchronize(c.stop),"model execution");
        check(cudaEventElapsedTime(kernel_ms,c.start,c.stop),"model timing");
        check(cudaMemcpy(logits,m->logits,count*sizeof(float),cudaMemcpyDeviceToHost),"logits download");
        if (!finite(logits,count) || !std::isfinite(*kernel_ms) || *kernel_ms<0)
            throw std::runtime_error("nonfinite model output or timing");
        c.s=s;
        error[0]=0;
        return 0;
    } catch (const std::exception& e) { fail(e.what()); return -1; }
}

extern "C" void qore_titan_model_destroy(void* handle) { delete static_cast<Model*>(handle); }
