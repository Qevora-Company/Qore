//! Explicit Linux CUDA backend, loaded from an operator-selected trusted library.
//! No CUDA dependency is needed for the default CPU build. ABI v1 is in cuda/titan.h.
use crate::{attention::Shape, Result};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::marker::PhantomData;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{self, NonNull};
use std::rc::Rc;

type Abi = unsafe extern "C" fn() -> c_int;
type LastError = unsafe extern "C" fn() -> *const c_char;
type Create = unsafe extern "C" fn(
    c_int,
    c_int,
    c_int,
    c_int,
    c_int,
    c_int,
    *const c_void,
    *const c_void,
    usize,
    *const f32,
    *const f32,
    usize,
) -> *mut c_void;
type Decode = unsafe extern "C" fn(*mut c_void, *const f32, usize, *mut f32, usize, *mut f32) -> c_int;
type Destroy = unsafe extern "C" fn(*mut c_void);

#[link(name = "dl")]
unsafe extern "C" {
    fn dlopen(file: *const c_char, flags: c_int) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> c_int;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
}

struct Library(NonNull<c_void>);
impl Library {
    // SAFETY: dlerror returns a thread-local C string until the next loader call.
    fn error() -> String {
        unsafe {
            let p = dlerror();
            if p.is_null() {
                "dynamic loader error".into()
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        }
    }

    /// # Safety
    /// The caller must trust the native shared library and its ABI.
    unsafe fn open(path: &Path) -> Result<Self> {
        let path = path.canonicalize().map_err(|e| format!("CUDA library path: {e}"))?;
        let name = CString::new(path.as_os_str().as_bytes()).map_err(|_| "CUDA library path contains NUL".to_string())?;
        // RTLD_NOW | RTLD_LOCAL on Linux. Report unresolved CUDA dependencies immediately.
        NonNull::new(unsafe { dlopen(name.as_ptr(), 2) }).map(Self).ok_or_else(Self::error)
    }

    fn symbol(&self, name: &CStr) -> Result<NonNull<c_void>> {
        unsafe {
            dlerror();
            NonNull::new(dlsym(self.0.as_ptr(), name.as_ptr())).ok_or_else(Self::error)
        }
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        unsafe {
            dlclose(self.0.as_ptr());
        }
    }
}

struct Api {
    _lib: Library,
    create: Create,
    decode: Decode,
    destroy: Destroy,
    error: LastError,
}

impl Api {
    /// # Safety
    /// The explicitly selected file must implement the documented ABI.
    unsafe fn load(path: &Path) -> Result<Self> {
        let lib = unsafe { Library::open(path)? };
        // POSIX dlsym returns addresses callable as the declared ABI function types.
        macro_rules! symbol {
            ($name:literal, $ty:ty) => {{
                let ptr = lib.symbol($name)?;
                unsafe { std::mem::transmute::<*mut c_void, $ty>(ptr.as_ptr()) }
            }};
        }
        let abi = symbol!(c"qore_titan_abi", Abi);
        if unsafe { abi() } != 1 {
            return Err("unsupported Titan CUDA ABI".into());
        }
        let create = symbol!(c"qore_titan_create", Create);
        let decode = symbol!(c"qore_titan_decode", Decode);
        let destroy = symbol!(c"qore_titan_destroy", Destroy);
        let error = symbol!(c"qore_titan_last_error", LastError);
        Ok(Self { _lib: lib, create, decode, destroy, error })
    }

    fn error(&self) -> String {
        unsafe {
            let p = (self.error)();
            if p.is_null() {
                "Titan CUDA operation failed".into()
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        }
    }
}

/// Device-resident immutable KV cache with reusable decode scratch buffers.
/// Owns its library and handle; deliberately cannot be shared across threads.
pub struct CudaCache {
    api: Api,
    handle: NonNull<c_void>,
    query_len: usize,
    bytes: usize,
    _thread_local: PhantomData<Rc<()>>,
}

pub(crate) enum Storage<'a> {
    F32(&'a [f32], &'a [f32]),
    Q8 { keys: &'a [i8], values: &'a [i8], key_scales: &'a [f32], value_scales: &'a [f32] },
}

impl CudaCache {
    /// # Safety
    /// The library path must be a trusted implementation of Titan ABI 1.
    pub(crate) unsafe fn upload(path: &Path, shape: Shape, storage: Storage<'_>, device: i32) -> Result<Self> {
        let api = unsafe { Api::load(path)? };
        let (k, v, count, ks, vs, scales, quant, bytes) = match storage {
            Storage::F32(k, v) => (
                k.as_ptr().cast(),
                v.as_ptr().cast(),
                k.len(),
                ptr::null(),
                ptr::null(),
                0,
                0,
                std::mem::size_of_val(k) + std::mem::size_of_val(v),
            ),
            Storage::Q8 { keys, values, key_scales, value_scales } => (
                keys.as_ptr().cast(),
                values.as_ptr().cast(),
                keys.len(),
                key_scales.as_ptr(),
                value_scales.as_ptr(),
                key_scales.len(),
                1,
                keys.len() + values.len() + std::mem::size_of_val(key_scales) + std::mem::size_of_val(value_scales),
            ),
        };
        // Shapes and buffer lengths originate only from validated CPU caches.
        let handle = unsafe {
            (api.create)(
                shape.query_heads as i32,
                shape.kv_heads as i32,
                shape.context as i32,
                shape.head_dim as i32,
                device,
                quant,
                k,
                v,
                count,
                ks,
                vs,
                scales,
            )
        };
        let handle = NonNull::new(handle).ok_or_else(|| api.error())?;
        Ok(Self { api, handle, query_len: shape.query_heads * shape.head_dim, bytes, _thread_local: PhantomData })
    }

    pub fn kv_bytes(&self) -> usize {
        self.bytes
    }

    /// One query per head. Returns the output and CUDA-event kernel milliseconds.
    /// Measured kernel time excludes host query/result transfers.
    pub fn decode(&mut self, query: &[f32]) -> Result<(Vec<f32>, f32)> {
        if query.len() != self.query_len || query.iter().any(|x| !x.is_finite()) {
            return Err("invalid or nonfinite query".into());
        }
        let mut out = vec![0.0; self.query_len];
        let mut ms = 0.0;
        let rc = unsafe { (self.api.decode)(self.handle.as_ptr(), query.as_ptr(), query.len(), out.as_mut_ptr(), out.len(), &mut ms) };
        if rc != 0 {
            return Err(self.api.error());
        }
        if !ms.is_finite() || ms < 0.0 || out.iter().any(|x| !x.is_finite()) {
            return Err("invalid CUDA timing or output".into());
        }
        Ok((out, ms))
    }
}

impl Drop for CudaCache {
    fn drop(&mut self) {
        unsafe { (self.api.destroy)(self.handle.as_ptr()) }
    }
}

// The inference extension is independently resolved, so ABI-1 attention-only
// libraries continue to work for CudaCache and fail explicitly for CudaDecoder.
type ModelCreate = unsafe extern "C" fn(c_int, c_int, c_int, c_int, *const f32, usize) -> *mut c_void;
type ModelPush = unsafe extern "C" fn(*mut c_void, c_int, *mut f32, usize, *mut f32) -> c_int;
type ModelReset = unsafe extern "C" fn(*mut c_void) -> c_int;

struct ModelApi {
    _lib: Library,
    create: ModelCreate,
    push: ModelPush,
    reset: ModelReset,
    destroy: Destroy,
    error: LastError,
}

impl ModelApi {
    unsafe fn load(path: &Path) -> Result<Self> {
        let lib = unsafe { Library::open(path)? };
        macro_rules! symbol {
            ($name:literal, $ty:ty) => {{
                let ptr = lib.symbol($name)?;
                unsafe { std::mem::transmute::<*mut c_void, $ty>(ptr.as_ptr()) }
            }};
        }
        let abi = symbol!(c"qore_titan_abi", Abi);
        if unsafe { abi() } != 1 {
            return Err("unsupported Titan CUDA ABI".into());
        }
        let create = symbol!(c"qore_titan_model_create", ModelCreate);
        let push = symbol!(c"qore_titan_model_push", ModelPush);
        let reset = symbol!(c"qore_titan_model_reset", ModelReset);
        let destroy = symbol!(c"qore_titan_model_destroy", Destroy);
        let error = symbol!(c"qore_titan_last_error", LastError);
        Ok(Self { _lib: lib, create, push, reset, destroy, error })
    }

    fn error(&self) -> String {
        unsafe {
            let p = (self.error)();
            if p.is_null() {
                "Titan CUDA model operation failed".into()
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        }
    }
}

/// Device-owned snapshot of the schema-1 Genesis model. All forward operations
/// and the growing KV cache reside on GPU; only final logits return to Rust.
/// Not Send or Sync: the native handle is explicitly serialized.
pub struct CudaDecoder {
    api: ModelApi,
    handle: NonNull<c_void>,
    config: crate::Config,
    position: usize,
    _thread_local: PhantomData<Rc<()>>,
}

impl CudaDecoder {
    /// # Safety
    /// The caller must trust the selected native library and its ABI.
    pub(crate) unsafe fn upload(path: &Path, model: &crate::Model, device: i32) -> Result<Self> {
        if device < 0 {
            return Err("device index must be nonnegative".into());
        }
        let api = unsafe { ModelApi::load(path)? };
        let config = model.config;
        let handle = unsafe {
            (api.create)(
                config.vocab as i32,
                config.width as i32,
                config.context as i32,
                device,
                model.weights.as_ptr(),
                model.weights.len(),
            )
        };
        let handle = NonNull::new(handle).ok_or_else(|| api.error())?;
        Ok(Self { api, handle, config, position: 0, _thread_local: PhantomData })
    }

    pub fn position(&self) -> usize {
        self.position
    }

    /// Discard the active context without reallocating model weights or KV.
    pub fn reset(&mut self) -> Result<()> {
        if unsafe { (self.api.reset)(self.handle.as_ptr()) } != 0 {
            return Err(self.api.error());
        }
        self.position = 0;
        Ok(())
    }

    /// Append one token and return vocabulary logits and CUDA event milliseconds.
    pub fn push(&mut self, token: usize) -> Result<(Vec<f32>, f32)> {
        if token >= self.config.vocab || self.position >= self.config.context {
            return Err("token or cache capacity outside model bounds".into());
        }
        let mut logits = vec![0.0; self.config.vocab];
        let mut ms = 0.0;
        let rc = unsafe { (self.api.push)(self.handle.as_ptr(), token as i32, logits.as_mut_ptr(), logits.len(), &mut ms) };
        if rc != 0 {
            return Err(self.api.error());
        }
        self.position += 1;
        // A successful native call has advanced its position even if an
        // incompatible native implementation were to return invalid values.
        if !ms.is_finite() || ms < 0.0 || logits.iter().any(|x| !x.is_finite()) {
            return Err("invalid CUDA model timing or logits; reset the decoder".into());
        }
        Ok((logits, ms))
    }
}

impl Drop for CudaDecoder {
    fn drop(&mut self) {
        unsafe { (self.api.destroy)(self.handle.as_ptr()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attention;

    #[test]
    fn unavailable_library_is_explicit_error() {
        let (cpu, _) = attention::synthetic(Shape { query_heads: 2, kv_heads: 1, context: 2, head_dim: 3 }, 42).unwrap();
        assert!(unsafe { cpu.cuda(Path::new("/nonexistent/qore_titan.so"), 0, false) }.is_err());
    }

    // Enabled on GPU machines only, with an explicitly trusted native library.
    #[test]
    fn actual_gpu_oracle_if_configured() {
        let Some(path) = std::env::var_os("QORE_TITAN_TEST_LIBRARY") else { return };
        let shape = Shape { query_heads: 6, kv_heads: 2, context: 37, head_dim: 17 };
        let (cpu, query) = attention::synthetic(shape, 42).unwrap();
        let reference = cpu.reference(&query).unwrap();
        for q8 in [false, true] {
            let mut gpu = unsafe { cpu.cuda(Path::new(&path), 0, q8) }.unwrap();
            assert!(gpu.decode(&query[..3]).is_err());
            let (output, ms) = gpu.decode(&query).unwrap();
            let error = output.iter().zip(&reference).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
            assert!(error < if q8 { 0.02 } else { 0.0005 });
            assert!(ms >= 0.);
        }
    }

    #[test]
    fn unavailable_model_library_is_explicit_error() {
        let model = crate::Model::new(crate::Config { vocab: 5, width: 8, context: 16 }, 42).unwrap();
        assert!(unsafe { model.cuda_cache(Path::new("/nonexistent/qore_titan.so"), 0) }.is_err());
        assert!(unsafe { model.cuda_cache(Path::new("/nonexistent/qore_titan.so"), -1) }.is_err());
    }

    #[test]
    fn actual_gpu_model_logits_if_configured() {
        let Some(path) = std::env::var_os("QORE_TITAN_TEST_LIBRARY") else { return };
        // Odd dimensions, tile-boundary crossings, trained weights, checkpoint
        // roundtrip and the maximum supported shape all exercise distinct paths.
        for config in [
            crate::Config { vocab: 37, width: 17, context: 130 },
            crate::Config { vocab: 512, width: 128, context: 256 },
        ] {
            let mut model = crate::Model::new(config, 17).unwrap();
            {
                let mut trainer = model.trainer();
                for _ in 0..12 {
                    trainer.train(&[0, 1, 2], 3, 0.003).unwrap();
                }
            }
            let model = crate::Model::from_json(&model.to_json().unwrap()).unwrap();
            let mut gpu = unsafe { model.cuda_cache(Path::new(&path), 0) }.unwrap();
            let mut cpu = model.cache();
            assert!(gpu.push(config.vocab).is_err());
            assert_eq!(gpu.position(), 0);
            for i in 0..config.context {
                let token = (i * 7 + 3) % config.vocab;
                let expected = cpu.push(token).unwrap();
                let (actual, ms) = gpu.push(token).unwrap();
                assert_eq!(gpu.position(), i + 1);
                assert!(ms.is_finite() && ms >= 0.0);
                assert!(actual.iter().zip(&expected).all(|(a, b)| (a - b).abs() <= 0.0005 * (1.0 + b.abs())));
            }
            assert!(gpu.push(0).is_err());
            gpu.reset().unwrap();
            assert_eq!(gpu.position(), 0);
            let (actual, _) = gpu.push(2).unwrap();
            let expected = model.predict(&[2]).unwrap();
            assert!(actual.iter().zip(expected).all(|(a, b)| (a - b).abs() <= 0.0005 * (1.0 + b.abs())));
        }
    }

}
