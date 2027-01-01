use qore_neural::{attention, greedy, Config, Model, Result};
use serde::Deserialize;
use serde_json::json;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::process::ExitCode;
use std::time::Instant;

const USAGE: &str = "qore-ai train <dataset.json> <new-checkpoint.json> [steps] [learning-rate]\nqore-ai infer <checkpoint.json> <comma-separated-token-ids> [steps]\nqore-ai bench <checkpoint.json> <comma-separated-token-ids>\nqore-ai bench-attention <context> [repetitions] [workers]\nqore-ai bench-q8 <context> [repetitions] [workers]\nqore-ai bench-cuda <trusted-libqore_titan.so> <context> [repetitions] [device]\nqore-ai infer-cuda <trusted-libqore_titan.so> <checkpoint.json> <token-ids> [steps] [device]\nqore-ai bench-model-cuda <trusted-libqore_titan.so> <checkpoint.json> <token-ids> [repetitions] [device]\nqore-ai qwen-logits <model-dir> <token-ids> [workers] [native|f32|int8]\nqore-ai infer-qwen <model-dir> <token-ids> [steps] [workers] [native|f32|int8]\nqore-ai bench-qwen <model-dir> <token-ids> [steps] [workers] [native|f32|int8] [repetitions]\nqore-ai qwen-session <model-dir> [context] [workers] [native|f32|int8]";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Dataset {
    config: Config,
    train: Vec<Vec<usize>>,
    validation: Vec<Vec<usize>>,
}

fn read(path: &str) -> Result<String> {
    let mut text = String::new();
    File::open(path).map_err(|e| e.to_string())?.take(16 * 1024 * 1024 + 1).read_to_string(&mut text).map_err(|e| e.to_string())?;
    if text.len() > 16 * 1024 * 1024 {
        return Err("input exceeds 16 MiB".into());
    }
    Ok(text)
}

fn pairs(data: &[Vec<usize>], cfg: Config) -> Result<Vec<(&[usize], usize)>> {
    let mut pairs = Vec::new();
    for seq in data {
        if seq.len() < 2 || seq.len() > cfg.context + 1 || seq.iter().any(|&t| t >= cfg.vocab) {
            return Err("invalid dataset sequence".into());
        }
        for (i, &target) in seq.iter().enumerate().skip(1) {
            if pairs.len() >= 4096 {
                return Err("dataset split exceeds 4096 next-token examples".into());
            }
            pairs.push((&seq[..i], target));
        }
    }
    if pairs.is_empty() {
        return Err("dataset split cannot be empty".into());
    }
    Ok(pairs)
}

fn mean_loss(model: &Model, data: &[(&[usize], usize)]) -> Result<f64> {
    let sum = data.iter().try_fold(0.0, |sum, &(tokens, target)| model.loss(tokens, target).map(|loss| sum + f64::from(loss)))?;
    Ok(sum / data.len() as f64)
}

fn steps(arg: Option<&String>, default: usize, max: usize) -> Result<usize> {
    let n = arg.map_or(Ok(default), |s| s.parse::<usize>().map_err(|e| e.to_string()))?;
    if !(1..=max).contains(&n) {
        return Err(format!("steps must be 1..={max}"));
    }
    Ok(n)
}

fn tokens(arg: &str) -> Result<Vec<usize>> {
    arg.split(',').map(|s| s.parse::<usize>().map_err(|e| e.to_string())).collect()
}

fn train(args: &[String]) -> Result<()> {
    let dataset: Dataset = serde_json::from_str(&read(&args[1])?).map_err(|e| e.to_string())?;
    let mut model = Model::new(dataset.config, 42)?;
    let train = pairs(&dataset.train, dataset.config)?;
    let validation = pairs(&dataset.validation, dataset.config)?;
    let n = steps(args.get(3), 200, 10000)?;
    let lr = args.get(4).map_or(Ok(0.003), |s| s.parse::<f32>().map_err(|e| e.to_string()))?;
    if !(0.0..=0.1).contains(&lr) || lr == 0.0 {
        return Err("learning rate must be positive and <= 0.1".into());
    }
    let initial_train = mean_loss(&model, &train)?;
    let initial_validation = mean_loss(&model, &validation)?;
    let start = Instant::now();
    {
        let mut trainer = model.trainer();
        let mut order: Vec<_> = (0..train.len()).collect();
        let mut rng = 2027_u64;
        for i in 0..n {
            let index = i % order.len();
            if index == 0 {
                // Reproducible Fisher-Yates shuffle at every epoch boundary.
                for j in (1..order.len()).rev() {
                    rng ^= rng << 13;
                    rng ^= rng >> 7;
                    rng ^= rng << 17;
                    order.swap(j, (rng % (j as u64 + 1)) as usize);
                }
            }
            let (prefix, target) = train[order[index]];
            trainer.train(prefix, target, lr)?;
        }
    }
    let training_ms = start.elapsed().as_secs_f64() * 1000.0;
    let final_train = mean_loss(&model, &train)?;
    let final_validation = mean_loss(&model, &validation)?;
    let checkpoint = model.to_json()?;
    let mut output = OpenOptions::new().write(true).create_new(true).open(&args[2]).map_err(|e| e.to_string())?;
    output.write_all(checkpoint.as_bytes()).map_err(|e| e.to_string())?;
    println!(
        "{}",
        json!({"schema":1,"engine":"cpu-reference","parameters":model.parameters(),"steps":n,"learning_rate":lr,"shuffle_seed":2027,
        "train_examples":train.len(),"validation_examples":validation.len(),"initial_train_loss":initial_train,
        "final_train_loss":final_train,"initial_validation_loss":initial_validation,"final_validation_loss":final_validation,
        "training_ms":training_ms})
    );
    Ok(())
}

fn infer(args: &[String]) -> Result<()> {
    let model = Model::from_json(&read(&args[1])?)?;
    let prompt = tokens(&args[2])?;
    let n = steps(args.get(3), 1, model.config().context)?;
    if prompt.is_empty() || prompt.len().saturating_add(n - 1) > model.config().context {
        return Err("prompt and generation exceed context".into());
    }
    let mut cache = model.cache();
    let mut logits = Vec::new();
    for token in prompt {
        logits = cache.push(token)?;
    }
    let mut generated = Vec::new();
    for i in 0..n {
        let token = greedy(&logits)?;
        generated.push(token);
        if i + 1 < n {
            logits = cache.push(token)?;
        }
    }
    println!("{}", json!({"schema":1,"generated_token_ids":generated}));
    Ok(())
}

fn bench(args: &[String]) -> Result<()> {
    let model = Model::from_json(&read(&args[1])?)?;
    let tokens = tokens(&args[2])?;
    model.predict(&tokens)?;
    let start = Instant::now();
    let full = (1..=tokens.len()).map(|i| model.predict(&tokens[..i])).collect::<Result<Vec<_>>>()?;
    let full_ms = start.elapsed().as_secs_f64() * 1000.0;
    let start = Instant::now();
    let mut cache = model.cache();
    let cached = tokens.iter().map(|&t| cache.push(t)).collect::<Result<Vec<_>>>()?;
    let cached_ms = start.elapsed().as_secs_f64() * 1000.0;
    let error = full.iter().flatten().zip(cached.iter().flatten()).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    if error > 1e-5 {
        return Err(format!("incremental decoder mismatch: {error}"));
    }
    println!("{}", json!({"schema":1,"tokens":tokens.len(),"uncached_ms":full_ms,"cached_ms":cached_ms,"max_absolute_logit_error":error}));
    Ok(())
}

fn bench_attention(args: &[String]) -> Result<()> {
    let context = steps(args.get(1), 4096, 16384)?;
    let repetitions = steps(args.get(2), 5, 50)?;
    let workers = steps(args.get(3), 1, 32)?;
    let shape = attention::Shape { query_heads: 32, kv_heads: 8, context, head_dim: 128 };
    let (cache, query) = attention::synthetic(shape, 42)?;
    let reference = cache.reference(&query)?;
    let warm = cache.decode(&query, workers)?;
    let error = warm.iter().zip(reference).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    if error > 0.0005 {
        return Err(format!("attention reference mismatch: {error}"));
    }
    let mut timings = Vec::new();
    for _ in 0..repetitions {
        let start = Instant::now();
        let result = cache.decode(std::hint::black_box(&query), workers)?;
        std::hint::black_box(result);
        timings.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    timings.sort_by(f64::total_cmp);
    let median_ms = (timings[(timings.len() - 1) / 2] + timings[timings.len() / 2]) / 2.0;
    let p95_ms = timings[(95 * timings.len()).div_ceil(100) - 1];
    println!(
        "{}",
        json!({"schema":1,"benchmark":"gqa_decode_single_layer_synthetic","device":"cpu","dtype":"f32","kernel":qore_neural::attention_kernel(),
        "os":std::env::consts::OS,"arch":std::env::consts::ARCH,"query_heads":shape.query_heads,
        "kv_heads":shape.kv_heads,"head_dim":shape.head_dim,"context":context,"kv_bytes":cache.kv_bytes(),
        "workers":workers,"repetitions":repetitions,"warmup":1,"samples_ms":timings,"median_ms":median_ms,
        "p95_ms":p95_ms,"max_absolute_error_vs_f64":error,"full_model":false})
    );
    Ok(())
}

fn bench_q8(args: &[String]) -> Result<()> {
    let context = steps(args.get(1), 4096, 16384)?;
    let repetitions = steps(args.get(2), 5, 50)?;
    let workers = steps(args.get(3), 1, 32)?;
    let shape = attention::Shape { query_heads: 32, kv_heads: 8, context, head_dim: 128 };
    let (cache, query) = attention::synthetic(shape, 42)?;
    let start = Instant::now();
    let quantized = cache.quantize();
    let quantization_ms = start.elapsed().as_secs_f64() * 1000.0;
    let reference = cache.reference(&query)?;
    let q8 = quantized.decode(&query, workers)?;
    let fp = cache.decode(&query, workers)?;
    let max_error = q8.iter().zip(&reference).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    let fp_error = fp.iter().zip(&reference).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    let rmse = (q8.iter().zip(&reference).map(|(a, b)| (f64::from(*a) - f64::from(*b)).powi(2)).sum::<f64>() / q8.len() as f64).sqrt();
    if max_error > 0.02 || fp_error > 0.0005 {
        return Err(format!("attention oracle mismatch: q8={max_error}, f32={fp_error}"));
    }
    let mut f32_ms = Vec::new();
    let mut q8_ms = Vec::new();
    for i in 0..repetitions {
        // Alternate measurement order to reduce systematic cache bias.
        for quant in [i % 2 == 0, i % 2 != 0] {
            let start = Instant::now();
            let output = if quant { quantized.decode(&query, workers)? } else { cache.decode(&query, workers)? };
            std::hint::black_box(output);
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            if quant {
                q8_ms.push(elapsed);
            } else {
                f32_ms.push(elapsed);
            }
        }
    }
    let median = |values: &mut [f64]| {
        values.sort_by(f64::total_cmp);
        (values[(values.len() - 1) / 2] + values[values.len() / 2]) / 2.0
    };
    let f32_median = median(&mut f32_ms);
    let q8_median = median(&mut q8_ms);
    println!(
        "{}",
        json!({"schema":1,"benchmark":"gqa_q8_vs_f32_synthetic","full_model":false,
        "device":"cpu","kernel":qore_neural::attention_kernel(),"os":std::env::consts::OS,"arch":std::env::consts::ARCH,"context":context,
        "query_heads":shape.query_heads,"kv_heads":shape.kv_heads,"head_dim":shape.head_dim,"workers":workers,
        "repetitions":repetitions,"f32_kv_bytes":cache.kv_bytes(),"q8_kv_bytes":quantized.kv_bytes(),
        "storage_ratio":cache.kv_bytes() as f64 / quantized.kv_bytes() as f64,
        "f32_median_ms":f32_median,"q8_median_ms":q8_median,"f32_samples_ms":f32_ms,"q8_samples_ms":q8_ms,
        "quantization_ms":quantization_ms,"q8_max_absolute_error_vs_f64":max_error,"q8_rmse_vs_f64":rmse,
        "f32_max_absolute_error_vs_f64":fp_error})
    );
    Ok(())
}

#[cfg(target_os = "linux")]
fn bench_cuda(args: &[String]) -> Result<()> {
    let library = std::path::Path::new(&args[1]);
    let context = steps(args.get(2), 4096, 16384)?;
    let repetitions = steps(args.get(3), 10, 50)?;
    let device = args.get(4).map_or(Ok(0), |v| v.parse::<i32>().map_err(|e| e.to_string()))?;
    if device < 0 {
        return Err("device index must be nonnegative".into());
    }
    let shape = attention::Shape { query_heads: 32, kv_heads: 8, context, head_dim: 128 };
    let (cpu, query) = attention::synthetic(shape, 42)?;
    let oracle = cpu.reference(&query)?;
    let mut results = Vec::new();
    for q8 in [false, true] {
        let start = Instant::now();
        // The command is explicit operator opt-in: never load a path from model output.
        let mut cache = unsafe { cpu.cuda(library, device, q8)? };
        let creation_ms = start.elapsed().as_secs_f64() * 1000.0;
        let mut error = 0.0_f32;
        for _ in 0..4 {
            let (out, _) = cache.decode(&query)?;
            error = error.max(out.iter().zip(&oracle).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max));
        }
        let mut kernel = Vec::new();
        let mut roundtrip = Vec::new();
        for _ in 0..repetitions {
            let start = Instant::now();
            let (out, ms) = cache.decode(&query)?;
            roundtrip.push(start.elapsed().as_secs_f64() * 1000.0);
            kernel.push(f64::from(ms));
            error = error.max(out.iter().zip(&oracle).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max));
        }
        if error > if q8 { 0.02 } else { 0.0005 } {
            return Err(format!("CUDA attention oracle mismatch: {error}"));
        }
        let stats = |mut samples: Vec<f64>| {
            samples.sort_by(f64::total_cmp);
            let median = (samples[(samples.len() - 1) / 2] + samples[samples.len() / 2]) / 2.0;
            let p95 = samples[(95 * samples.len()).div_ceil(100) - 1];
            json!({"median_ms":median,"p95_ms":p95,"samples_ms":samples})
        };
        results.push(json!({"dtype":if q8 {"q8"} else {"f32"},"kv_bytes":cache.kv_bytes(),"creation_ms":creation_ms,
            "max_absolute_error_vs_f64":error,"kernel":stats(kernel),"host_roundtrip":stats(roundtrip)}));
    }
    println!(
        "{}",
        json!({"schema":1,"benchmark":"qore_titan_cuda_split_gqa","device_index":device,
        "query_heads":shape.query_heads,"kv_heads":shape.kv_heads,"head_dim":shape.head_dim,"context":context,
        "repetitions":repetitions,"warmup":4,"results":results,"full_model":false})
    );
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn bench_cuda(_args: &[String]) -> Result<()> {
    Err("Titan CUDA dynamic loading is currently supported on Linux only".into())
}

#[cfg(target_os = "linux")]
fn infer_cuda(args: &[String]) -> Result<()> {
    let model = Model::from_json(&read(&args[2])?)?;
    let prompt = tokens(&args[3])?;
    let n = steps(args.get(4), 1, model.config().context)?;
    if prompt.is_empty() || prompt.len().saturating_add(n - 1) > model.config().context || prompt.iter().any(|&t| t >= model.config().vocab)
    {
        return Err("invalid prompt or generation exceeds context".into());
    }
    let device = args.get(5).map_or(Ok(0), |v| v.parse::<i32>().map_err(|e| e.to_string()))?;
    let mut cache = unsafe { model.cuda_cache(std::path::Path::new(&args[1]), device)? };
    let mut logits = Vec::new();
    let mut kernel_ms = 0.0;
    let start = Instant::now();
    for token in prompt {
        let (out, ms) = cache.push(token)?;
        logits = out;
        kernel_ms += f64::from(ms);
    }
    let mut generated = Vec::new();
    for i in 0..n {
        let token = greedy(&logits)?;
        generated.push(token);
        if i + 1 < n {
            let (out, ms) = cache.push(token)?;
            logits = out;
            kernel_ms += f64::from(ms);
        }
    }
    println!(
        "{}",
        json!({"schema":1,"engine":"titan-cuda-genesis","device_index":device,
        "generated_token_ids":generated,"kernel_ms":kernel_ms,"host_roundtrip_ms":start.elapsed().as_secs_f64()*1000.0})
    );
    Ok(())
}

#[cfg(target_os = "linux")]
fn bench_model_cuda(args: &[String]) -> Result<()> {
    let model = Model::from_json(&read(&args[2])?)?;
    let sequence = tokens(&args[3])?;
    // Validate once before starting GPU work; include cached CPU decoder as baseline.
    model.predict(&sequence)?;
    let repetitions = steps(args.get(4), 10, 50)?;
    let device = args.get(5).map_or(Ok(0), |v| v.parse::<i32>().map_err(|e| e.to_string()))?;
    let start = Instant::now();
    let mut gpu = unsafe { model.cuda_cache(std::path::Path::new(&args[1]), device)? };
    let upload_ms = start.elapsed().as_secs_f64() * 1000.0;
    let cpu_pass = || -> Result<Vec<Vec<f32>>> {
        let mut cpu = model.cache();
        sequence.iter().map(|&token| cpu.push(token)).collect()
    };
    let gpu_pass = |gpu: &mut qore_neural::cuda::CudaDecoder| -> Result<(Vec<Vec<f32>>, f64)> {
        gpu.reset()?;
        let mut kernel_ms = 0.0;
        let mut outputs = Vec::new();
        for &token in &sequence {
            let (out, ms) = gpu.push(token)?;
            outputs.push(out);
            kernel_ms += f64::from(ms);
        }
        Ok((outputs, kernel_ms))
    };
    let expected = cpu_pass()?;
    let (actual, _) = gpu_pass(&mut gpu)?;
    let mut max_error = 0.0_f32;
    let mut worst_scaled_error = 0.0_f32;
    let mut top1 = 0;
    for (a, b) in actual.iter().zip(&expected) {
        for (&a, &b) in a.iter().zip(b) {
            max_error = max_error.max((a - b).abs());
            worst_scaled_error = worst_scaled_error.max((a - b).abs() / (1.0 + b.abs()));
        }
        top1 += usize::from(greedy(a)? == greedy(b)?);
    }
    if worst_scaled_error > 0.0005 {
        return Err(format!("CUDA full-model logits mismatch: {worst_scaled_error}"));
    }
    let mut cpu_ms = Vec::new();
    let mut gpu_ms = Vec::new();
    let mut kernel_ms = Vec::new();
    for i in 0..repetitions {
        for use_gpu in [i % 2 == 0, i % 2 != 0] {
            let start = Instant::now();
            if use_gpu {
                let (outputs, ms) = gpu_pass(&mut gpu)?;
                std::hint::black_box(outputs);
                gpu_ms.push(start.elapsed().as_secs_f64() * 1000.0);
                kernel_ms.push(ms);
            } else {
                std::hint::black_box(cpu_pass()?);
                cpu_ms.push(start.elapsed().as_secs_f64() * 1000.0);
            }
        }
    }
    let stats = |mut times: Vec<f64>| {
        times.sort_by(f64::total_cmp);
        let median = (times[(times.len() - 1) / 2] + times[times.len() / 2]) / 2.0;
        json!({"median_ms":median,"p95_ms":times[(95*times.len()).div_ceil(100)-1],
            "tokens_per_second":sequence.len() as f64*1000.0/median,"samples_ms":times})
    };
    println!(
        "{}",
        json!({"schema":1,"benchmark":"genesis_schema1_full_model_inference",
        "full_model":true,"research_model":true,"device_index":device,"dtype":"f32",
        "config":model.config(),"parameters":model.parameters(),"tokens":sequence.len(),
        "repetitions":repetitions,"warmup":1,"upload_ms":upload_ms,"max_absolute_logit_error":max_error,
        "max_scaled_logit_error":worst_scaled_error,"top1_agreements":top1,
        "cpu_cached":stats(cpu_ms),"gpu_host_roundtrip":stats(gpu_ms),"gpu_kernel":stats(kernel_ms)})
    );
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn infer_cuda(_args: &[String]) -> Result<()> {
    Err("Titan CUDA dynamic loading is currently supported on Linux only".into())
}

#[cfg(not(target_os = "linux"))]
fn bench_model_cuda(_args: &[String]) -> Result<()> {
    Err("Titan CUDA dynamic loading is currently supported on Linux only".into())
}

fn qwen_storage(arg: Option<&String>) -> Result<qore_neural::qwen::Storage> {
    match arg.map(String::as_str).unwrap_or("native") {
        "native" => Ok(qore_neural::qwen::Storage::Native),
        "f32" => Ok(qore_neural::qwen::Storage::F32),
        "int8" => Ok(qore_neural::qwen::Storage::Int8),
        _ => Err("Qwen storage must be native, f32 or int8".into()),
    }
}

fn infer_qwen(args: &[String], logits_only: bool) -> Result<()> {
    let prefix = tokens(&args[2])?;
    let count = if logits_only { 1 } else { steps(args.get(3), 8, 128)? };
    let worker_arg = if logits_only { 3 } else { 4 };
    let workers = steps(args.get(worker_arg), 1, 32)?;
    let storage = qwen_storage(args.get(worker_arg + 1))?;
    let context = prefix.len().checked_add(count - 1).filter(|&n| n <= 4096).ok_or("Qwen context limit exceeded")?;
    let begin = Instant::now();
    let model = qore_neural::qwen::Model::load_with_storage(std::path::Path::new(&args[1]), storage)?;
    let load_ms = begin.elapsed().as_secs_f64() * 1000.0;
    let mut decoder = model.decoder(workers, context)?;
    let start = Instant::now();
    let mut logits = decoder.prefill(&prefix)?;
    let prefill_ms = start.elapsed().as_secs_f64() * 1000.0;
    if logits_only {
        println!(
            "{}",
            json!({"parameters":model.parameters(),"vocab":model.vocab_size(),"parameter_bytes":model.parameter_bytes(),"storage":storage.name(),
            "load_ms":load_ms,"prefill_ms":prefill_ms,"tokens":prefix,"workers":workers,
            "kernel":qore_neural::attention_kernel(),"logits":logits})
        );
    } else {
        let start = Instant::now();
        let mut generated = Vec::new();
        for i in 0..count {
            let token = greedy(&logits)?;
            generated.push(token);
            if i + 1 < count {
                logits = decoder.push(token)?;
            }
        }
        println!(
            "{}",
            json!({"parameters":model.parameters(),"parameter_bytes":model.parameter_bytes(),"storage":storage.name(),"load_ms":load_ms,"prefill_ms":prefill_ms,
            "decode_ms":start.elapsed().as_secs_f64()*1000.0,"tokens":prefix,"generated":generated,
            "workers":workers,"kernel":qore_neural::attention_kernel()})
        );
    }
    Ok(())
}

fn bench_qwen(args: &[String]) -> Result<()> {
    let prefix = tokens(&args[2])?;
    let count = steps(args.get(3), 8, 128)?;
    if count < 2 {
        return Err("bench-qwen requires at least two generated tokens".into());
    }
    let workers = steps(args.get(4), 4, 32)?;
    let storage = qwen_storage(args.get(5))?;
    let repetitions = steps(args.get(6), 5, 30)?;
    let context = prefix.len().checked_add(count - 1).filter(|&n| n <= 4096).ok_or("Qwen context limit exceeded")?;
    let start = Instant::now();
    let model = qore_neural::qwen::Model::load_with_storage(std::path::Path::new(&args[1]), storage)?;
    let load_ms = start.elapsed().as_secs_f64() * 1000.0;
    let mut decoder = model.decoder(workers, context)?;
    let mut prefills = Vec::new();
    let mut decodes = Vec::new();
    let mut expected = None;
    for pass in 0..=repetitions {
        decoder.reset();
        let start = Instant::now();
        let mut logits = decoder.prefill(&prefix)?;
        let prefill_ms = start.elapsed().as_secs_f64() * 1000.0;
        let first = greedy(&logits)?;
        let mut generated = vec![first];
        let start = Instant::now();
        for _ in 1..count {
            logits = decoder.push(*generated.last().ok_or("missing generated token")?)?;
            generated.push(greedy(&logits)?);
        }
        let decode_ms = start.elapsed().as_secs_f64() * 1000.0;
        if pass == 0 {
            expected = Some(generated);
        } else {
            if expected.as_ref() != Some(&generated) {
                return Err("non-deterministic Qwen benchmark output".into());
            }
            prefills.push(prefill_ms);
            decodes.push(decode_ms);
        }
    }
    let stats = |mut samples: Vec<f64>| {
        samples.sort_by(f64::total_cmp);
        let median = (samples[(samples.len() - 1) / 2] + samples[samples.len() / 2]) / 2.0;
        json!({"median_ms":median,"p95_ms":samples[(95*samples.len()).div_ceil(100)-1],"samples_ms":samples})
    };
    let prefill = stats(prefills);
    let decode = stats(decodes);
    let median = decode["median_ms"].as_f64().ok_or("invalid benchmark median")?;
    println!(
        "{}",
        json!({"model":"dense-qwen3","parameter_bytes":model.parameter_bytes(),
        "parameters":model.parameters(),"storage":storage.name(),"load_ms":load_ms,
        "workers":workers,"kernel":qore_neural::attention_kernel(),"prompt_tokens":prefix,
        "generated":expected,"warmup":1,"repetitions":repetitions,
        "prefill":prefill,"decode":decode,"decode_steps":count-1,
        "decode_tokens_per_second":(count-1) as f64*1000.0/median})
    );
    Ok(())
}

fn qwen_session(args: &[String]) -> Result<()> {
    let context = steps(args.get(2), 2048, 4096)?;
    let workers = steps(args.get(3), 4, 32)?;
    let storage = qwen_storage(args.get(4))?;
    let model = qore_neural::qwen::Model::load_with_storage(std::path::Path::new(&args[1]), storage)?;
    qore_neural::qwen_session::serve(&model, workers, context, std::io::stdin().lock(), std::io::stdout().lock())
}

fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match (args.first().map(String::as_str), args.len()) {
        (Some("train"), 3..=5) => train(&args),
        (Some("qwen-logits"), 3..=5) => infer_qwen(&args, true),
        (Some("infer-qwen"), 3..=6) => infer_qwen(&args, false),
        (Some("bench-qwen"), 3..=7) => bench_qwen(&args),
        (Some("qwen-session"), 2..=5) => qwen_session(&args),
        (Some("infer"), 3 | 4) => infer(&args),
        (Some("bench"), 3) => bench(&args),
        (Some("bench-attention"), 2..=4) => bench_attention(&args),
        (Some("bench-q8"), 2..=4) => bench_q8(&args),
        (Some("bench-cuda"), 3..=5) => bench_cuda(&args),
        (Some("infer-cuda"), 4..=6) => infer_cuda(&args),
        (Some("bench-model-cuda"), 4..=6) => bench_model_cuda(&args),
        (Some("--help" | "-h"), 1) => {
            println!("{USAGE}");
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
