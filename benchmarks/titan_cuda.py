"""Qore Titan CUDA ABI wrapper and reproducible GPU/CPU oracle benchmark.

Requires NumPy and CUDA toolkit to build; use one cached device handle per layer.
No GPU fallback is silently substituted for a failed CUDA run.
"""
import argparse
import ctypes as C
import json
import pathlib
import statistics
import subprocess
import time
import numpy as np

ROOT = pathlib.Path(__file__).resolve().parents[1]
SOURCE = ROOT / "crates/qore_neural/cuda/titan.cu"


def build(output, nvcc="nvcc"):
    subprocess.run([nvcc, "-O3", "-std=c++17", "-shared", "-Xcompiler", "-fPIC",
                    str(SOURCE), "-o", str(output)], check=True)


def ptr(a):
    return a.ctypes.data_as(C.c_void_p) if a is not None else None


def quantize(x):
    maxabs = np.max(np.abs(x), axis=-1)
    scale = maxabs / np.float32(127)
    scale = np.where(maxabs == 0, np.float32(1), np.where(scale == 0, maxabs, scale))
    normalized = x / scale[..., None]
    # Rust f32::round uses ties away from zero, unlike np.rint.
    q = np.copysign(np.floor(np.abs(normalized) + np.float32(0.5)), normalized)
    return np.ascontiguousarray(np.clip(q, -127, 127), dtype=np.int8), np.ascontiguousarray(scale, dtype=np.float32)


class Titan:
    """Explicit resident cache; close deterministically; one caller per handle."""

    def __init__(self, library, keys, values, qheads, device=0, q8=False):
        self.lib = C.CDLL(str(pathlib.Path(library).resolve()))
        self.lib.qore_titan_abi.restype = C.c_int
        if self.lib.qore_titan_abi() != 1:
            raise RuntimeError("unsupported Titan ABI")
        self.lib.qore_titan_last_error.restype = C.c_char_p
        self.lib.qore_titan_create.argtypes = [C.c_int] * 6 + [C.c_void_p] * 2 + [C.c_size_t] + [C.c_void_p] * 2 + [C.c_size_t]
        self.lib.qore_titan_create.restype = C.c_void_p
        self.lib.qore_titan_decode.argtypes = [C.c_void_p, C.c_void_p, C.c_size_t, C.c_void_p, C.c_size_t, C.POINTER(C.c_float)]
        self.lib.qore_titan_decode.restype = C.c_int
        self.lib.qore_titan_destroy.argtypes = [C.c_void_p]
        self.lib.qore_titan_destroy.restype = None
        self.handle = None
        k, v = (np.ascontiguousarray(x, dtype=np.float32) for x in (keys, values))
        if k.ndim != 3 or k.shape != v.shape or not np.isfinite(k).all() or not np.isfinite(v).all():
            raise ValueError("K/V must have matching finite [kv heads, context, dimension] shapes")
        kh, n, d = k.shape
        if not (1 <= kh <= qheads <= 128 and qheads % kh == 0 and 1 <= n <= 16384 and 1 <= d <= 256 and k.size <= 32*1024*1024):
            raise ValueError("invalid attention shape")
        self.shape = (qheads, d)
        ks = vs = None
        if q8:
            k, ks = quantize(k)
            v, vs = quantize(v)
        self.bytes = k.nbytes + v.nbytes + (0 if ks is None else ks.nbytes + vs.nbytes)
        self.handle = self.lib.qore_titan_create(qheads, kh, n, d, device, int(q8), ptr(k), ptr(v), k.size,
                                                  ptr(ks), ptr(vs), 0 if ks is None else ks.size)
        if not self.handle:
            raise RuntimeError(self._error())

    def _error(self):
        return self.lib.qore_titan_last_error().decode("utf-8", errors="replace")

    def decode(self, query):
        if not self.handle:
            raise RuntimeError("Titan cache closed")
        q = np.ascontiguousarray(query, dtype=np.float32)
        if q.shape != self.shape or not np.isfinite(q).all():
            raise ValueError("invalid query")
        out = np.empty_like(q)
        ms = C.c_float()
        if self.lib.qore_titan_decode(self.handle, ptr(q), q.size, ptr(out), out.size, C.byref(ms)):
            raise RuntimeError(self._error())
        return out, float(ms.value)

    def close(self):
        if self.handle:
            self.lib.qore_titan_destroy(self.handle)
            self.handle = None

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()

    def __del__(self):
        if getattr(self, "handle", None):
            self.close()


def reference(k, v, q, dtype=np.float64):
    # Groups avoid replicating the K/V cache. Stable softmax, independent from CUDA.
    kh, _, d = k.shape
    group = len(q) // kh
    out = []
    for h in range(kh):
        a, b, x = [np.asarray(t, dtype=dtype) for t in (k[h], v[h], q[h*group:(h+1)*group])]
        z = x @ a.T / dtype(np.sqrt(d))
        z -= z.max(axis=-1, keepdims=True)
        w = np.exp(z)
        out.append((w / w.sum(axis=-1, keepdims=True)) @ b)
    return np.concatenate(out)


def stats(samples):
    return {"median_ms": statistics.median(samples), "p95_ms": sorted(samples)[int(np.ceil(.95 * len(samples)))-1],
            "samples_ms": samples}


def run(library, shape, repetitions, device=0, seed=42, stress=False):
    qh, kh, n, d = shape
    rng = np.random.default_rng(seed)
    k, v = [rng.uniform(-1, 1, (kh, n, d)).astype(np.float32) for _ in range(2)]
    q = rng.uniform(-1, 1, (qh, d)).astype(np.float32)
    if stress:
        k *= 15
        q *= 15
        v[0, 0] = 0
    oracle = reference(k, v, q)
    qk, ks = quantize(k)
    qv, vs = quantize(v)
    # Compare Q8 against both dequantized math and original FP32 source.
    oracle_q8 = reference(qk.astype(np.float64) * ks[..., None], qv.astype(np.float64) * vs[..., None], q)
    del qk, qv, ks, vs
    cpu = []
    for _ in range(repetitions):
        start = time.perf_counter()
        out = reference(k, v, q, np.float32)
        cpu.append((time.perf_counter()-start)*1000)
    assert np.max(np.abs(out-oracle)) < 0.002
    report = {"query_heads": qh, "kv_heads": kh, "context": n, "head_dim": d, "seed": seed, "stress": stress,
              "cpu_numpy_f32": stats(cpu), "full_model": False}
    for quant in (False, True):
        start = time.perf_counter()
        with Titan(library, k, v, qh, device, quant) as cache:
            upload_ms = (time.perf_counter()-start)*1000
            for _ in range(4):
                out, _ = cache.decode(q)
            expected = oracle_q8 if quant else oracle
            delta = float(np.max(np.abs(out-expected)))
            fp_error = float(np.max(np.abs(out-oracle)))
            if delta > (0.002 if stress else 0.0005):
                raise AssertionError(f"CUDA numerical mismatch {delta}, shape={shape}, q8={quant}")
            if quant and not stress and fp_error > 0.02:
                raise AssertionError(f"Q8 quantization error {fp_error}")
            kernel, end_to_end = [], []
            for _ in range(repetitions):
                start = time.perf_counter()
                out, ms = cache.decode(q)
                end_to_end.append((time.perf_counter()-start)*1000)
                kernel.append(ms)
            np.testing.assert_allclose(out, expected, atol=0.002 if stress else 0.0005, rtol=0)
            try:
                cache.decode(q[:, :-1])
            except ValueError:
                pass
            else:
                raise AssertionError("invalid query was accepted")
            report["q8" if quant else "f32"] = {"kv_bytes": cache.bytes,
                "creation_ms": upload_ms, "kernel": stats(kernel), "host_roundtrip": stats(end_to_end),
                "max_error_vs_dtype_f64": delta, "max_error_vs_original_f64": fp_error}
        try:
            cache.decode(q)
        except RuntimeError:
            pass
        else:
            raise AssertionError("closed cache accepted a decode")
    return report


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--library", type=pathlib.Path, default=pathlib.Path("libqore_titan.so"))
    p.add_argument("--build", action="store_true")
    p.add_argument("--output", type=pathlib.Path, default=pathlib.Path("titan-results.json"))
    p.add_argument("--device", type=int, default=0)
    p.add_argument("--repetitions", type=int, default=10)
    args = p.parse_args()
    if not 1 <= args.repetitions <= 100:
        p.error("repetitions must be 1..100")
    if args.build:
        build(args.library)
    gpu = subprocess.check_output(["nvidia-smi", "--query-gpu=name,driver_version,memory.total", "--format=csv,noheader"], text=True).strip()
    cases = [(6, 2, 37, 17), (4, 1, 1, 256), (8, 2, 65, 129), (32, 8, 512, 128),
             (32, 8, 4096, 128), (32, 8, 16384, 128)]
    result = {"schema": 1, "benchmark": "qore_titan_cuda_split_gqa", "gpu_inventory": gpu,
              "device": args.device, "repetitions": args.repetitions, "numpy": np.__version__, "results": []}
    for shape in cases:
        record = run(args.library, shape, args.repetitions, device=args.device, stress=shape[2] == 65)
        result["results"].append(record)
        print(json.dumps(record), flush=True)
        args.output.write_text(json.dumps(result, indent=2))
    result["completed"] = True
    args.output.write_text(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
