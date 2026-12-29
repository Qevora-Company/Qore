//! Benchmark actual projected attention tensors, independent of the model loader.
//! Input little-endian f32 arrays (Q, K, V) in head-major order.
use qore_neural::{
    attention::{Cache, Shape},
    Result,
};
use std::io::Read;
use std::time::Instant;

fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.len() != 7 {
        return Err("usage: attention_file <file> <q_heads> <kv_heads> <context> <head_dim> <workers> <reps>".into());
    }
    let number = |i: usize| args[i].parse::<usize>().map_err(|e| e.to_string());
    let shape = Shape { query_heads: number(1)?, kv_heads: number(2)?, context: number(3)?, head_dim: number(4)? };
    let workers = number(5)?;
    let reps = number(6)?;
    if !(1..=100).contains(&reps)
        || !(1..=128).contains(&shape.query_heads)
        || !(1..=shape.query_heads).contains(&shape.kv_heads)
        || !shape.query_heads.is_multiple_of(shape.kv_heads)
        || !(1..=16384).contains(&shape.context)
        || !(1..=256).contains(&shape.head_dim)
    {
        return Err("invalid shape or repetition count".into());
    }
    let qn = shape.query_heads * shape.head_dim;
    let kn = shape.kv_heads * shape.context * shape.head_dim;
    if kn > 32 * 1024 * 1024 {
        return Err("KV exceeds cache limit".into());
    }
    let bytes = (qn + 2 * kn) * 4;
    let mut data = Vec::with_capacity(bytes);
    std::fs::File::open(&args[0]).map_err(|e| e.to_string())?.take(bytes as u64 + 1).read_to_end(&mut data).map_err(|e| e.to_string())?;
    if data.len() != bytes {
        return Err(format!("expected {bytes} input bytes, received {}", data.len()));
    }
    let mut values: Vec<f32> = data.chunks_exact(4).map(|chunk| f32::from_le_bytes(chunk.try_into().unwrap())).collect();
    let v = values.split_off(qn + kn);
    let k = values.split_off(qn);
    let q = values;
    let cache = Cache::new(shape, k, v)?;
    let reference = cache.reference(&q)?;
    let quantized = cache.quantize();
    let mut samples = Vec::new();
    let mut q8_samples = Vec::new();
    let f32_out = cache.decode(&q, workers)?;
    let q8_out = quantized.decode(&q, workers)?;
    for i in 0..reps {
        for quant in [i % 2 == 0, i % 2 != 0] {
            let start = Instant::now();
            let result = if quant { quantized.decode(&q, workers)? } else { cache.decode(&q, workers)? };
            std::hint::black_box(result);
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            if quant {
                q8_samples.push(elapsed);
            } else {
                samples.push(elapsed);
            }
        }
    }
    let error = |output: &[f32]| {
        let max = output.iter().zip(&reference).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        let rmse =
            (output.iter().zip(&reference).map(|(a, b)| (f64::from(*a) - f64::from(*b)).powi(2)).sum::<f64>() / output.len() as f64).sqrt();
        serde_json::json!({"max_abs":max,"rmse":rmse})
    };
    let stats = |mut s: Vec<f64>| {
        s.sort_by(f64::total_cmp);
        serde_json::json!({"median_ms":(s[(s.len()-1)/2]+s[s.len()/2])/2.0,"p95_ms":s[(95*s.len()).div_ceil(100)-1],"samples_ms":s})
    };
    println!(
        "{}",
        serde_json::json!({"schema":1,"kernel":qore_neural::attention_kernel(),
        "workers":workers,"q_heads":shape.query_heads,"kv_heads":shape.kv_heads,"context":shape.context,
        "head_dim":shape.head_dim,"f32":stats(samples),"q8":stats(q8_samples),"f32_kv_bytes":cache.kv_bytes(),
        "q8_kv_bytes":quantized.kv_bytes(),"f32_error":error(&f32_out),"q8_error":error(&q8_out),
        "f32_output":f32_out,"q8_output":q8_out})
    );
    Ok(())
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            std::process::ExitCode::FAILURE
        }
    }
}
