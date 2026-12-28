//! Runtime-dispatched CPU vector kernels for projected attention. Scalar paths
//! are always available; AVX2 is entered only after hardware feature detection.

#[derive(Clone, Copy)]
enum Kind {
    Scalar,
    #[cfg(target_arch = "x86_64")]
    Avx2,
}

#[derive(Clone, Copy)]
pub(crate) struct Kernel(Kind);

impl Kernel {
    pub(crate) fn detect() -> Self {
        #[cfg(target_arch = "x86_64")]
        if std::is_x86_feature_detected!("avx2") {
            return Self(Kind::Avx2);
        }
        Self(Kind::Scalar)
    }

    pub(crate) fn name(self) -> &'static str {
        match self.0 {
            Kind::Scalar => "scalar",
            #[cfg(target_arch = "x86_64")]
            Kind::Avx2 => "avx2",
        }
    }

    pub(crate) fn dot(self, query: &[f32], key: &[f32]) -> f32 {
        assert_eq!(query.len(), key.len());
        match self.0 {
            Kind::Scalar => query.iter().zip(key).map(|(q, k)| q * k).sum(),
            #[cfg(target_arch = "x86_64")]
            // SAFETY: AVX2 is selected by detect; the lengths are equal.
            Kind::Avx2 => unsafe { x86::dot(query, key) },
        }
    }

    pub(crate) fn dot_q8(self, query: &[f32], key: &[i8], scale: f32) -> f32 {
        assert_eq!(query.len(), key.len());
        match self.0 {
            Kind::Scalar => query.iter().zip(key).map(|(&q, &k)| q * (f32::from(k) * scale)).sum(),
            #[cfg(target_arch = "x86_64")]
            // SAFETY: AVX2 is selected by detect; the lengths are equal.
            Kind::Avx2 => unsafe { x86::dot_q8(query, key, scale) },
        }
    }

    pub(crate) fn add(self, out: &mut [f32], value: &[f32], weight: f32) {
        assert_eq!(out.len(), value.len());
        match self.0 {
            Kind::Scalar => {
                for (y, &v) in out.iter_mut().zip(value) {
                    *y += weight * v;
                }
            }
            #[cfg(target_arch = "x86_64")]
            // SAFETY: AVX2 is selected by detect; the lengths are equal.
            Kind::Avx2 => unsafe { x86::add(out, value, weight) },
        }
    }

    pub(crate) fn add_q8(self, out: &mut [f32], value: &[i8], scale: f32, weight: f32) {
        assert_eq!(out.len(), value.len());
        match self.0 {
            Kind::Scalar => {
                for (y, &v) in out.iter_mut().zip(value) {
                    *y += weight * (f32::from(v) * scale);
                }
            }
            #[cfg(target_arch = "x86_64")]
            // SAFETY: AVX2 is selected by detect; the lengths are equal.
            Kind::Avx2 => unsafe { x86::add_q8(out, value, scale, weight) },
        }
    }
}

#[cfg(target_arch = "x86_64")]
mod x86 {
    use std::arch::x86_64::*;

    #[target_feature(enable = "avx2")]
    pub(super) unsafe fn dot(query: &[f32], key: &[f32]) -> f32 {
        let mut q = query.chunks_exact(8);
        let mut k = key.chunks_exact(8);
        let mut acc = _mm256_setzero_ps();
        for (a, b) in q.by_ref().zip(k.by_ref()) {
            // SAFETY: each chunk contains eight readable floats; unaligned
            // loads make no alignment assumptions.
            unsafe {
                acc = _mm256_add_ps(acc, _mm256_mul_ps(_mm256_loadu_ps(a.as_ptr()), _mm256_loadu_ps(b.as_ptr())));
            }
        }
        let mut lanes = [0.0; 8];
        // SAFETY: lanes contains eight writable floats.
        unsafe { _mm256_storeu_ps(lanes.as_mut_ptr(), acc) };
        lanes.iter().sum::<f32>() + q.remainder().iter().zip(k.remainder()).map(|(a, b)| a * b).sum::<f32>()
    }

    #[target_feature(enable = "avx2")]
    pub(super) unsafe fn dot_q8(query: &[f32], key: &[i8], scale: f32) -> f32 {
        let mut q = query.chunks_exact(8);
        let mut k = key.chunks_exact(8);
        let mut acc = _mm256_setzero_ps();
        let scale_vec = _mm256_set1_ps(scale);
        for (a, b) in q.by_ref().zip(k.by_ref()) {
            // SAFETY: each chunk contains eight elements. loadl reads exactly
            // eight bytes, then sign extension converts them to eight i32 lanes.
            unsafe {
                let ints = _mm256_cvtepi8_epi32(_mm_loadl_epi64(b.as_ptr().cast()));
                let dequant = _mm256_mul_ps(_mm256_cvtepi32_ps(ints), scale_vec);
                acc = _mm256_add_ps(acc, _mm256_mul_ps(_mm256_loadu_ps(a.as_ptr()), dequant));
            }
        }
        let mut lanes = [0.0; 8];
        // SAFETY: lanes contains eight writable floats.
        unsafe { _mm256_storeu_ps(lanes.as_mut_ptr(), acc) };
        lanes.iter().sum::<f32>() + q.remainder().iter().zip(k.remainder()).map(|(&a, &b)| a * (f32::from(b) * scale)).sum::<f32>()
    }

    #[target_feature(enable = "avx2")]
    pub(super) unsafe fn add(out: &mut [f32], value: &[f32], weight: f32) {
        let mut y = out.chunks_exact_mut(8);
        let mut v = value.chunks_exact(8);
        let w = _mm256_set1_ps(weight);
        for (a, b) in y.by_ref().zip(v.by_ref()) {
            // SAFETY: the chunks each have eight elements and exclusive
            // access to output; unaligned accesses are supported.
            unsafe {
                let sum = _mm256_add_ps(_mm256_loadu_ps(a.as_ptr()), _mm256_mul_ps(w, _mm256_loadu_ps(b.as_ptr())));
                _mm256_storeu_ps(a.as_mut_ptr(), sum);
            }
        }
        for (a, &b) in y.into_remainder().iter_mut().zip(v.remainder()) {
            *a += weight * b;
        }
    }

    #[target_feature(enable = "avx2")]
    pub(super) unsafe fn add_q8(out: &mut [f32], value: &[i8], scale: f32, weight: f32) {
        let mut y = out.chunks_exact_mut(8);
        let mut v = value.chunks_exact(8);
        let w = _mm256_set1_ps(weight);
        let s = _mm256_set1_ps(scale);
        for (a, b) in y.by_ref().zip(v.by_ref()) {
            // SAFETY: read exactly eight i8s and eight floats; write eight
            // floats into the exclusive output chunk.
            unsafe {
                let ints = _mm256_cvtepi8_epi32(_mm_loadl_epi64(b.as_ptr().cast()));
                let dequant = _mm256_mul_ps(_mm256_cvtepi32_ps(ints), s);
                let sum = _mm256_add_ps(_mm256_loadu_ps(a.as_ptr()), _mm256_mul_ps(w, dequant));
                _mm256_storeu_ps(a.as_mut_ptr(), sum);
            }
        }
        for (a, &b) in y.into_remainder().iter_mut().zip(v.remainder()) {
            *a += weight * (f32::from(b) * scale);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detected_path_matches_scalar_including_unaligned_tails() {
        let fast = Kernel::detect();
        for width in [1, 7, 8, 9, 31, 128, 255] {
            let q: Vec<_> = (0..width).map(|i| (i % 13) as f32 * 0.13 - 0.8).collect();
            let k: Vec<_> = (0..width).map(|i| (i % 19) as f32 * 0.11 - 0.9).collect();
            let q8: Vec<_> = (0..width).map(|i| ((i % 251) as i16 - 125) as i8).collect();
            let scale = 0.007;
            assert!((fast.dot(&q, &k) - Kernel(Kind::Scalar).dot(&q, &k)).abs() < 1e-4);
            assert!((fast.dot_q8(&q, &q8, scale) - Kernel(Kind::Scalar).dot_q8(&q, &q8, scale)).abs() < 1e-4);
            let (mut a, mut b) = (q.clone(), q.clone());
            fast.add(&mut a, &k, 0.3);
            Kernel(Kind::Scalar).add(&mut b, &k, 0.3);
            assert_eq!(a, b);
            fast.add_q8(&mut a, &q8, scale, 0.7);
            Kernel(Kind::Scalar).add_q8(&mut b, &q8, scale, 0.7);
            assert_eq!(a, b);
        }
    }
}
