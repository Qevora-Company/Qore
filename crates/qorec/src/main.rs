use qorec::{Error, MessageFormat, Mode};
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str =
    "usage: qorec <file.qore> [-o <path>] [--emit exe|obj|c|ast|hir|ir|graph|check] [--release | --native] [--message-format human|json]";

struct Options {
    input: PathBuf,
    output: Option<PathBuf>,
    emit: String,
    mode: Mode,
}

fn parse_args(format: &mut MessageFormat) -> Result<Option<Options>, Error> {
    let mut args = std::env::args_os().skip(1);
    let (mut input, mut output, mut emit) = (None, None, "exe".to_string());
    let mut mode = Mode::Quick;
    let usage = || Error::Other(USAGE.into());
    while let Some(a) = args.next() {
        match a.to_str() {
            Some("--version" | "-V") => {
                println!("qorec {}", qorec::VERSION);
                return Ok(None);
            }
            Some("--help" | "-h") => {
                println!("{USAGE}");
                return Ok(None);
            }
            Some("--release") => mode = Mode::Release,
            Some("--native") => mode = Mode::Native,
            Some("-o") => output = Some(PathBuf::from(args.next().ok_or_else(usage)?)),
            Some("--emit") => emit = args.next().and_then(|v| v.into_string().ok()).ok_or_else(usage)?,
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
    if mode != Mode::Quick && emit != "exe" {
        return Err(usage());
    }
    Ok(Some(Options { input: input.ok_or_else(usage)?, output, emit, mode }))
}

fn json(schema: u32, key: &str, value: &impl serde::Serialize) -> Result<(), Error> {
    let value = serde_json::to_value(value).map_err(|e| Error::Other(e.to_string()))?;
    println!("{}", serde_json::json!({"schema": schema, key: value}));
    Ok(())
}

fn run(options: Options) -> Result<(), Error> {
    let input = &options.input;
    match options.emit.as_str() {
        "exe" => {
            let output = options.output.unwrap_or_else(|| qorec::default_output(input));
            qorec::build_with(input, &output, options.mode)
        }
        "obj" => {
            let output = options.output.unwrap_or_else(|| input.with_extension("o"));
            qorec::write_object(input, &output)
        }
        "c" => {
            print!("{}", qorec::c_source(input)?);
            Ok(())
        }
        "ast" => {
            let sources = qorec::parse_program(input)?;
            json(qore_syntax::ast::AST_SCHEMA_VERSION, "items", &sources.items)
        }
        "hir" => json(3, "program", &qorec::check(input)?.0),
        "ir" => json(qore_ir::IR_SCHEMA_VERSION, "module", &qorec::lower(input)?),
        "graph" => {
            println!("{}", qorec::semantic::graph_json(input)?);
            Ok(())
        }
        "check" => qorec::check(input).map(|_| ()),
        other => Err(Error::Other(format!("unknown --emit kind `{other}`\n{USAGE}"))),
    }
}

fn main() -> ExitCode {
    qorec::with_compiler_stack(compiler_main).unwrap_or(ExitCode::FAILURE)
}

fn compiler_main() -> ExitCode {
    let mut format = MessageFormat::Human;
    let result = parse_args(&mut format).and_then(|o| o.map_or(Ok(()), run));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            e.report(format);
            ExitCode::FAILURE
        }
    }
}
