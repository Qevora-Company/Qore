//! The `qore` command: build, run, check and inspect programs.

use qorec::{Error, MessageFormat, TempDir};
use std::path::PathBuf;
use std::process::{Command, ExitCode};

const USAGE: &str = "usage: qore <build|run|check|inspect|impact> <file.qore> [-o <path>] [--symbol <name>] [--message-format human|json]";

fn execute(format: &mut MessageFormat) -> Result<ExitCode, Error> {
    let usage = || Error::Other(USAGE.into());
    let mut args = std::env::args_os().skip(1);
    let command = args.next().and_then(|c| c.into_string().ok()).ok_or_else(usage)?;
    match command.as_str() {
        "--version" | "-V" => {
            println!("qore {}", qorec::VERSION);
            return Ok(ExitCode::SUCCESS);
        }
        "--help" | "-h" | "help" => {
            println!("{USAGE}");
            return Ok(ExitCode::SUCCESS);
        }
        "build" | "run" | "check" | "inspect" | "impact" => {}
        _ => return Err(usage()),
    }
    let (mut input, mut output, mut symbol) = (None, None, None);
    while let Some(a) = args.next() {
        match a.to_str() {
            Some("-o") => output = Some(PathBuf::from(args.next().ok_or_else(usage)?)),
            Some("--symbol") if symbol.is_none() => {
                symbol = Some(args.next().and_then(|s| s.into_string().ok()).ok_or_else(usage)?);
            }
            Some("--message-format") => {
                *format = match args.next().as_ref().and_then(|v| v.to_str()) {
                    Some("human") => MessageFormat::Human,
                    Some("json") => MessageFormat::Json,
                    _ => return Err(usage()),
                }
            }
            Some(s) if s.starts_with('-') => return Err(usage()),
            _ if input.is_none() => input = Some(PathBuf::from(a)),
            _ => return Err(usage()),
        }
    }
    let input = input.ok_or_else(usage)?;
    if (command == "impact") != symbol.is_some() || (matches!(command.as_str(), "inspect" | "impact") && output.is_some()) {
        return Err(usage());
    }
    match command.as_str() {
        "inspect" => println!("{}", qorec::semantic::graph_json(&input)?),
        "impact" => println!("{}", qorec::semantic::impact_json(&input, &symbol.ok_or_else(usage)?)?),
        "check" => {
            qorec::check(&input)?;
        }
        "build" => qorec::build(&input, &output.unwrap_or_else(|| qorec::default_output(&input)))?,
        _ => {
            let temp = TempDir::new()?;
            let program = temp.path().join(if cfg!(windows) { "program.exe" } else { "program" });
            qorec::build(&input, &program)?;
            let status = Command::new(&program).status().map_err(|e| Error::Other(format!("cannot run program: {e}")))?;
            return Ok(match status.code() {
                Some(code) => ExitCode::from(code as u8),
                None => {
                    eprintln!("error: program terminated abnormally ({status})");
                    ExitCode::FAILURE
                }
            });
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    qorec::with_compiler_stack(cli_main).unwrap_or(ExitCode::FAILURE)
}

fn cli_main() -> ExitCode {
    let mut format = MessageFormat::Human;
    execute(&mut format).unwrap_or_else(|e| {
        e.report(format);
        ExitCode::FAILURE
    })
}
