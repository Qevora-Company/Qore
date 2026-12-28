use qore_neural::{greedy, Config, Model, Result};
use serde::Deserialize;
use serde_json::json;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::process::ExitCode;
use std::time::Instant;

const USAGE: &str = "qore-ai train <dataset.json> <new-checkpoint.json> [steps]\nqore-ai infer <checkpoint.json> <comma-separated-token-ids> [steps]\nqore-ai bench <checkpoint.json> <comma-separated-token-ids>";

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
    let initial_train = mean_loss(&model, &train)?;
    let initial_validation = mean_loss(&model, &validation)?;
    let start = Instant::now();
    {
        let mut trainer = model.trainer();
        for i in 0..n {
            let (prefix, target) = train[i % train.len()];
            trainer.train(prefix, target, 0.01)?;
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
        json!({"schema":1,"engine":"cpu-reference","parameters":model.parameters(),"steps":n,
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

fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match (args.first().map(String::as_str), args.len()) {
        (Some("train"), 3 | 4) => train(&args),
        (Some("infer"), 3 | 4) => infer(&args),
        (Some("bench"), 3) => bench(&args),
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
