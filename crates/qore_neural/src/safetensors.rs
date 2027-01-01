//! Bounded, non-executing single-file Safetensors reader (F32 and BF16).
//! The entire header and its contiguous ranges are validated before weights
//! are read. BF16 matrices can remain in their original lossless encoding.
use crate::Result;
use serde::{
    de::{MapAccess, Visitor},
    Deserialize, Deserializer,
};
use std::collections::BTreeMap;
use std::fmt;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const MAX_HEADER: u64 = 16 * 1024 * 1024;
const MAX_DATA: u64 = 8 * 1024 * 1024 * 1024;
const MAX_ELEMENTS: usize = 1_000_000_000;
/// Values that share one int8 scale. Smaller groups follow the weights more closely.
pub(crate) const Q8_GROUP: usize = 64;

#[derive(Debug, Clone, Copy, Deserialize)]
enum Dtype {
    #[serde(rename = "F32")]
    F32,
    #[serde(rename = "BF16")]
    Bf16,
}

impl Dtype {
    fn bytes(self) -> usize {
        match self {
            Self::F32 => 4,
            Self::Bf16 => 2,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Info {
    dtype: Dtype,
    shape: Vec<usize>,
    data_offsets: [u64; 2],
}

struct Header(BTreeMap<String, Info>);

impl<'de> Deserialize<'de> for Header {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct HeaderVisitor;
        impl<'de> Visitor<'de> for HeaderVisitor {
            type Value = Header;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a Safetensors header")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> std::result::Result<Header, M::Error> {
                let mut tensors = BTreeMap::new();
                let mut metadata_seen = false;
                while let Some(name) = map.next_key::<String>()? {
                    if name == "__metadata__" {
                        if metadata_seen {
                            return Err(serde::de::Error::custom("duplicate metadata"));
                        }
                        metadata_seen = true;
                        let _: BTreeMap<String, String> = map.next_value()?;
                    } else {
                        if tensors.contains_key(&name) {
                            return Err(serde::de::Error::custom("duplicate tensor"));
                        }
                        tensors.insert(name, map.next_value::<Info>()?);
                    }
                }
                Ok(Header(tensors))
            }
        }
        deserializer.deserialize_map(HeaderVisitor)
    }
}

fn elements(shape: &[usize]) -> Result<usize> {
    if shape.len() > 8 || shape.contains(&0) {
        return Err("unsupported empty or high-rank tensor".into());
    }
    shape
        .iter()
        .try_fold(1usize, |n, &d| n.checked_mul(d).filter(|&x| x <= MAX_ELEMENTS).ok_or_else(|| "tensor exceeds element limit".into()))
}

/// BF16 storage preserves the checkpoint's original bits; arithmetic is f32.
pub(crate) enum Weights {
    F32(Vec<f32>),
    Bf16(Vec<u16>),
    /// Int8 with one f32 scale for each group of `Q8_GROUP` values in a row:
    /// about a quarter of f32 memory.
    Q8 {
        values: Vec<i8>,
        scales: Vec<f32>,
        cols: usize,
    },
}

impl Weights {
    pub(crate) fn bytes(&self) -> u64 {
        match self {
            Self::F32(x) => x.len() as u64 * 4,
            Self::Bf16(x) => x.len() as u64 * 2,
            Self::Q8 { values, scales, .. } => values.len() as u64 + scales.len() as u64 * 4,
        }
    }
    pub(crate) fn row(&self, start: usize, width: usize) -> Vec<f32> {
        match self {
            Self::F32(x) => x[start..start + width].to_vec(),
            Self::Bf16(x) => x[start..start + width].iter().map(|&v| bf16(v)).collect(),
            Self::Q8 { values, scales, cols } => {
                let groups = cols.div_ceil(Q8_GROUP);
                let (row, first) = (start / cols, start % cols);
                (first..first + width).map(|c| f32::from(values[row * cols + c]) * scales[row * groups + c / Q8_GROUP]).collect()
            }
        }
    }
    pub(crate) fn dot_row(&self, start: usize, x: &[f32], kernel: crate::kernels::Kernel) -> f32 {
        match self {
            Self::F32(w) => kernel.dot(x, &w[start..start + x.len()]),
            Self::Bf16(w) => kernel.dot_bf16(x, &w[start..start + x.len()]),
            Self::Q8 { values, scales, cols } => {
                let groups = cols.div_ceil(Q8_GROUP);
                let row = &values[start..start + x.len()];
                let first = start / cols * groups;
                x.chunks(Q8_GROUP).zip(row.chunks(Q8_GROUP)).enumerate().map(|(g, (x, w))| kernel.dot_q8(x, w, scales[first + g])).sum()
            }
        }
    }
}

pub(crate) fn bf16(bits: u16) -> f32 {
    f32::from_bits(u32::from(bits) << 16)
}

pub(crate) struct Reader {
    file: File,
    base: u64,
    tensors: BTreeMap<String, Info>,
}

impl Reader {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path).map_err(|e| e.to_string())?;
        let len = file.metadata().map_err(|e| e.to_string())?.len();
        let mut first = [0u8; 8];
        file.read_exact(&mut first).map_err(|e| e.to_string())?;
        let header_len = u64::from_le_bytes(first);
        if !(2..=MAX_HEADER).contains(&header_len) || len < 8 + header_len || len - 8 - header_len > MAX_DATA {
            return Err("Safetensors header or data exceeds bounds".into());
        }
        let base = 8 + header_len;
        let mut header = vec![0; header_len as usize];
        file.read_exact(&mut header).map_err(|e| e.to_string())?;
        if header.first() != Some(&b'{') {
            return Err("Safetensors header must begin with a JSON object".into());
        }
        let Header(tensors) = serde_json::from_slice(&header).map_err(|e| format!("Safetensors header: {e}"))?;
        if tensors.is_empty() || tensors.len() > 4096 {
            return Err("invalid Safetensors tensor count".into());
        }
        let mut ranges = Vec::with_capacity(tensors.len());
        for (name, info) in &tensors {
            let expected = elements(&info.shape)? as u64 * info.dtype.bytes() as u64;
            let [start, end] = info.data_offsets;
            if end.checked_sub(start) != Some(expected) || end > len - base {
                return Err(format!("invalid tensor byte range: {name}"));
            }
            ranges.push([start, end]);
        }
        ranges.sort_unstable();
        let mut cursor = 0;
        for [start, end] in ranges {
            if start != cursor {
                return Err("overlapping or noncontiguous tensor ranges".into());
            }
            cursor = end;
        }
        if cursor != len - base {
            return Err("unindexed tensor bytes".into());
        }
        Ok(Self { file, base, tensors })
    }

    /// Load a matrix using native BF16 storage when requested. F32 tensors
    /// are never downcast, and norms use the existing f32 reader.
    pub(crate) fn weights(&mut self, name: &str, shape: &[usize], native: bool) -> Result<Weights> {
        let info = self.tensors.get(name).ok_or_else(|| format!("missing tensor {name}"))?;
        if !native || !matches!(info.dtype, Dtype::Bf16) {
            return self.tensor(name, shape).map(Weights::F32);
        }
        if info.shape != shape {
            return Err(format!("wrong shape for {name}: expected {shape:?}, got {:?}", info.shape));
        }
        let count = elements(shape)?;
        let mut out = Vec::new();
        out.try_reserve_exact(count).map_err(|_| format!("cannot allocate tensor {name}"))?;
        self.file.seek(SeekFrom::Start(self.base + info.data_offsets[0])).map_err(|e| e.to_string())?;
        let mut buffer = vec![0u8; (count * 2).min(1024 * 1024)];
        let mut remaining = count * 2;
        while remaining > 0 {
            let take = remaining.min(buffer.len());
            self.file.read_exact(&mut buffer[..take]).map_err(|e| e.to_string())?;
            out.extend(buffer[..take].as_chunks::<2>().0.iter().map(|&x| u16::from_le_bytes(x)));
            remaining -= take;
        }
        // Reject inf/NaN directly in the original bit representation.
        if out.iter().any(|&x| x & 0x7f80 == 0x7f80) {
            return Err(format!("nonfinite tensor {name}"));
        }
        Ok(Weights::Bf16(out))
    }

    /// Load a 2-D matrix as int8 with one scale per row, reading one row at a
    /// time so that memory never holds the matrix in f32.
    pub(crate) fn weights_q8(&mut self, name: &str, shape: &[usize]) -> Result<Weights> {
        let info = self.tensors.get(name).ok_or_else(|| format!("missing tensor {name}"))?;
        if info.shape != shape || shape.len() != 2 {
            return Err(format!("wrong shape for {name}: expected {shape:?}, got {:?}", info.shape));
        }
        let (rows, cols) = (shape[0], shape[1]);
        let count = elements(shape)?;
        let (dtype, offset) = (info.dtype, info.data_offsets[0]);
        let mut values: Vec<i8> = Vec::new();
        values.try_reserve_exact(count).map_err(|_| format!("cannot allocate tensor {name}"))?;
        let mut scales = Vec::with_capacity(rows * cols.div_ceil(Q8_GROUP));
        self.file.seek(SeekFrom::Start(self.base + offset)).map_err(|e| e.to_string())?;
        let width = dtype.bytes();
        let mut buffer = vec![0u8; cols * width];
        let mut row = vec![0f32; cols];
        for _ in 0..rows {
            self.file.read_exact(&mut buffer).map_err(|e| e.to_string())?;
            for (out, b) in row.iter_mut().zip(buffer.chunks_exact(width)) {
                *out = match dtype {
                    Dtype::F32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                    Dtype::Bf16 => f32::from_bits(u32::from(u16::from_le_bytes([b[0], b[1]])) << 16),
                };
            }
            if row.iter().any(|x| !x.is_finite()) {
                return Err(format!("nonfinite tensor {name}"));
            }
            for group in row.chunks(Q8_GROUP) {
                let max = group.iter().fold(0f32, |m, x| m.max(x.abs()));
                let scale = if max > 0.0 { max / 127.0 } else { 1.0 };
                values.extend(group.iter().map(|x| (x / scale).round().clamp(-127.0, 127.0) as i8));
                scales.push(scale);
            }
        }
        Ok(Weights::Q8 { values, scales, cols })
    }

    pub(crate) fn tensor(&mut self, name: &str, shape: &[usize]) -> Result<Vec<f32>> {
        let info = self.tensors.get(name).ok_or_else(|| format!("missing tensor {name}"))?;
        if info.shape != shape {
            return Err(format!("wrong shape for {name}: expected {shape:?}, got {:?}", info.shape));
        }
        let count = elements(shape)?;
        let mut out = Vec::new();
        out.try_reserve_exact(count).map_err(|_| format!("cannot allocate tensor {name}"))?;
        self.file.seek(SeekFrom::Start(self.base + info.data_offsets[0])).map_err(|e| e.to_string())?;
        let width = info.dtype.bytes();
        let mut buffer = vec![0u8; (count * width).min(1024 * 1024)];
        let mut remaining = count * width;
        while remaining > 0 {
            let take = remaining.min(buffer.len());
            self.file.read_exact(&mut buffer[..take]).map_err(|e| e.to_string())?;
            match info.dtype {
                Dtype::F32 => out.extend(buffer[..take].as_chunks::<4>().0.iter().map(|&x| f32::from_le_bytes(x))),
                Dtype::Bf16 => {
                    out.extend(buffer[..take].as_chunks::<2>().0.iter().map(|&x| f32::from_bits(u32::from(u16::from_le_bytes(x)) << 16)))
                }
            }
            remaining -= take;
        }
        if out.iter().any(|x| !x.is_finite()) {
            return Err(format!("nonfinite tensor {name}"));
        }
        Ok(out)
    }
}

#[cfg(test)]
pub(crate) fn fixture(path: &Path, header: &str, bytes: &[u8]) {
    use std::io::Write;
    let mut f = File::create(path).unwrap();
    f.write_all(&(header.len() as u64).to_le_bytes()).unwrap();
    f.write_all(header.as_bytes()).unwrap();
    f.write_all(bytes).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    static SERIAL: AtomicUsize = AtomicUsize::new(0);
    fn path() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("qore-tensor-{}-{}.safetensors", std::process::id(), SERIAL.fetch_add(1, Ordering::Relaxed)))
    }
    #[test]
    fn decodes_f32_and_bf16_and_rejects_bad_shape() {
        let p = path();
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&1.25f32.to_le_bytes());
        bytes.extend_from_slice(&(-2.0f32).to_le_bytes());
        bytes.extend_from_slice(&0x3fc0u16.to_le_bytes());
        fixture(
            &p,
            r#"{"a":{"dtype":"F32","shape":[2],"data_offsets":[0,8]},"b":{"dtype":"BF16","shape":[1],"data_offsets":[8,10]}}"#,
            &bytes,
        );
        let mut reader = Reader::open(&p).unwrap();
        assert_eq!(reader.tensor("a", &[2]).unwrap(), vec![1.25, -2.0]);
        assert_eq!(reader.tensor("b", &[1]).unwrap(), vec![1.5]);
        let native = reader.weights("b", &[1], true).unwrap();
        assert_eq!(native.bytes(), 2);
        assert_eq!(native.row(0, 1), vec![1.5]);
        assert_eq!(reader.weights("b", &[1], false).unwrap().bytes(), 4);
        assert_eq!(reader.weights("a", &[2], true).unwrap().bytes(), 8);
        assert!(reader.tensor("b", &[2]).is_err());
        assert!(reader.tensor("missing", &[1]).is_err());
        drop(reader);
        std::fs::remove_file(p).unwrap();
    }

    #[test]
    fn rejects_overlap_duplicate_holes_truncation_and_nonfinite() {
        for header in [
            r#"{"a":{"dtype":"F32","shape":[1],"data_offsets":[0,4]},"b":{"dtype":"F32","shape":[1],"data_offsets":[0,4]}}"#,
            r#"{"a":{"dtype":"F32","shape":[1],"data_offsets":[0,4]},"a":{"dtype":"F32","shape":[1],"data_offsets":[0,4]}}"#,
            r#"{"a":{"dtype":"F32","shape":[1],"data_offsets":[4,8]}}"#,
            r#"{"a":{"dtype":"F32","shape":[3],"data_offsets":[0,12]}}"#,
            r#"{"a":{"dtype":"F64","shape":[1],"data_offsets":[0,8]}}"#,
        ] {
            let p = path();
            fixture(&p, header, &[0; 8]);
            assert!(Reader::open(&p).is_err());
            std::fs::remove_file(p).unwrap();
        }
        let p = path();
        fixture(&p, r#"{"a":{"dtype":"F32","shape":[1],"data_offsets":[0,4]}}"#, &f32::NAN.to_le_bytes());
        let mut reader = Reader::open(&p).unwrap();
        assert!(reader.tensor("a", &[1]).is_err());
        drop(reader);
        std::fs::remove_file(p).unwrap();
    }
}
