//! The qore command: compile, inspect and profile native Qore programs.

use qorec::{context, profile, proof, testing, Error, Look, MessageFormat, Mode, TempDir};
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const USAGE: &str = "usage:
  qore new <directory> [--program | --website | --api]
  qore library [<text>]
  qore page <file.qhtml>  (emit a reusable Qore render function)
  qore run <file.qhtml>   (render mixed Qore/HTML to stdout)
  qore lock <project-directory>
  qore add <project-directory> <local-package-directory>
  qore publish <project-directory> <local-registry-directory>
  qore deps <project-directory>
  qore fmt <file.qore | project-directory> [--check]
  qore lint <file.qore | project-directory> [--deny-warnings]
  qore doc <file.qore | project-directory>
  qore build <file.qore | project-directory> [-o <path>] [--release | --native] [--window] [--icon <file.ico>]
  qore run <file.qore | project-directory> [--release]
  qore check <project-directory>
  qore test <file.qore | project-directory> [--filter <text>] [--affected-by <function or type>]
  qore fix <file.qore> [--guess]
  qore check|inspect <file.qore>
  qore impact <file.qore> --symbol <name>
  qore search <file.qore> --query <text> [--limit <n>]
  qore context <file.qore> --symbol <name> [--budget-bytes <n>] [--source]
  qore profile <file.qore> [--iterations <n>]
  qore session <file.qore> [--source]
  qore lsp
  qore optimize-report <file.qore>
  qore verify <file.qore>
  qore sample <file.qore | project-directory> --symbol <bool-property> [--cases <n>] [--seed <u64>]
  qore prove <file.qore> --symbol <bool-property> [--min <int> --max <int> | --all-bits | --symbolic [--assume <predicate>]]
  options: --message-format human|json, --help, --version";

fn usage() -> Error {
    Error::Other(USAGE.into())
}

macro_rules! template {
    ($($path:literal),*) => {
        &[$(($path, include_str!(concat!("../templates/", $path)))),*]
    };
}

/// The path and content of a file.
type Template = (&'static str, &'static str);

/// What `qore new` can make: the option, what it is, and its files.
const PROJECTS: [(&str, &str, &[Template]); 3] = [
    ("program", "a program for the command line", template!["program/main.qore"]),
    (
        "website",
        "pages, forms and files for the browser",
        template![
            "website/main.qore",
            "website/pages/layout.html",
            "website/pages/home.html",
            "website/pages/guestbook.html",
            "website/public/style.css"
        ],
    ),
    ("api", "JSON over HTTP, and realtime over WebSocket", template!["api/main.qore"]),
];

/// Ask which project to make. Scripts and agents, which have no terminal,
/// get a program unless they pass an option.
fn ask_project() -> Result<usize, Error> {
    let io = |e: std::io::Error| Error::Other(e.to_string());
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        return Ok(0);
    }
    eprintln!("What do you want to make?");
    for (n, (name, about, _)) in PROJECTS.iter().enumerate() {
        eprintln!("  {}. {name:<8} {about}", n + 1);
    }
    loop {
        eprint!("Number or name [1]: ");
        std::io::stderr().flush().map_err(io)?;
        let mut answer = String::new();
        if std::io::stdin().read_line(&mut answer).map_err(io)? == 0 {
            return Err(Error::Other("no project was created".into()));
        }
        let answer = answer.trim().to_lowercase();
        if answer.is_empty() {
            return Ok(0);
        }
        let number = |n: usize| answer == (n + 1).to_string();
        if let Some(n) = PROJECTS.iter().enumerate().position(|(n, p)| answer == p.0 || number(n)) {
            return Ok(n);
        }
    }
}

fn new_project(dir: &Path, project: Option<usize>) -> Result<(), Error> {
    let io = |e: std::io::Error| Error::Other(format!("cannot create project `{}`: {e}", dir.display()));
    if std::fs::symlink_metadata(dir).is_ok() {
        return Err(Error::Other(format!("`{}` already exists", dir.display())));
    }
    let project = project.map_or_else(ask_project, Ok)?;
    let (name, _, files) = PROJECTS[project];
    // Never overwrite an existing project, even an empty directory.
    std::fs::create_dir(dir).map_err(io)?;
    let ignored = if name == "program" { "build/\n" } else { "build/\n*.db\n" };
    for (path, content) in files.iter().copied().chain([(".gitignore", ignored)]) {
        let path = dir.join(path.strip_prefix(name).map_or(path, |p| &p[1..]));
        std::fs::create_dir_all(path.parent().unwrap_or(dir)).map_err(io)?;
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(path).map_err(io)?;
        file.write_all(content.as_bytes()).map_err(io)?;
    }
    qorec::package::init(dir)?;
    println!("Created {} ({name})", dir.display());
    println!("Start it with: qore run {}", dir.display());
    if name == "program" {
        println!("Other choices: --website, --api");
    }
    Ok(())
}

fn test(input: &Path, options: &testing::Options, format: MessageFormat) -> Result<ExitCode, Error> {
    let start = std::time::Instant::now();
    let report = if input.is_dir() { qorec::package::test(input, options)? } else { testing::run(input, options)? };
    let failed = report.results.iter().filter(|r| !r.passed).count();
    let passed = report.results.len() - failed;
    let seconds = start.elapsed().as_secs_f64();
    if format == MessageFormat::Json {
        for r in &report.results {
            println!("{}", serde_json::json!({"schema": 1, "test": r.name, "passed": r.passed, "seconds": r.seconds, "output": r.output}));
        }
        println!("{}", serde_json::json!({"schema": 1, "passed": passed, "failed": failed, "skipped": report.skipped, "seconds": seconds}));
    } else {
        for r in &report.results {
            println!("{} {}", if r.passed { "ok    " } else { "FAILED" }, r.name);
            for line in r.output.lines() {
                println!("       {line}");
            }
        }
        let skipped = if report.skipped > 0 { format!(", {} skipped", report.skipped) } else { String::new() };
        println!("{passed} passed, {failed} failed{skipped} in {seconds:.2}s");
    }
    Ok(if failed == 0 { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}

fn developer_command(
    command: &str,
    mut args: impl Iterator<Item = std::ffi::OsString>,
    format: &mut MessageFormat,
) -> Result<ExitCode, Error> {
    let mut input = None;
    let mut strict = false;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--help" | "-h") => {
                println!("{USAGE}");
                return Ok(ExitCode::SUCCESS);
            }
            Some("--check") if command == "fmt" && !strict => strict = true,
            Some("--deny-warnings") if command == "lint" && !strict => strict = true,
            Some("--message-format") => {
                *format = match args.next().as_deref().and_then(|s| s.to_str()) {
                    Some("json") => MessageFormat::Json,
                    Some("human") => MessageFormat::Human,
                    _ => return Err(usage()),
                };
            }
            Some(s) if s.starts_with('-') => return Err(usage()),
            _ if input.is_none() => input = Some(PathBuf::from(arg)),
            _ => return Err(usage()),
        }
    }
    let path = input.ok_or_else(usage)?;
    let json = matches!(format, MessageFormat::Json);
    let to_json = |value: serde_json::Value| -> Result<(), Error> {
        println!("{}", serde_json::to_string_pretty(&value).map_err(|e| Error::Other(e.to_string()))?);
        Ok(())
    };
    match command {
        "fmt" => {
            let report = qorec::developer::format_path(&path, strict)?;
            if json {
                to_json(serde_json::json!({"schema": 1, "files": report.files, "changed": &report.changed}))?;
            } else {
                for file in &report.changed {
                    println!("{} {}", if strict { "would format" } else { "formatted" }, file.display());
                }
                println!("{} of {} files {}", report.changed.len(), report.files, if strict { "need formatting" } else { "formatted" });
            }
            Ok(if strict && !report.changed.is_empty() { ExitCode::FAILURE } else { ExitCode::SUCCESS })
        }
        "lint" => {
            let warnings = qorec::developer::lint(&path)?;
            if json {
                to_json(serde_json::json!({"schema": 1, "warnings": &warnings}))?;
            } else {
                for warning in &warnings {
                    println!("{}:{}:{}: warning[{}]: {}", warning.file, warning.line, warning.column, warning.code, warning.message);
                }
                println!("{} warnings", warnings.len());
            }
            Ok(if strict && !warnings.is_empty() { ExitCode::FAILURE } else { ExitCode::SUCCESS })
        }
        "doc" => {
            let symbols = qorec::developer::documentation(&path)?;
            if json {
                to_json(serde_json::json!({"schema": 1, "symbols": &symbols}))?;
            } else {
                print!("{}", qorec::developer::markdown(&symbols));
            }
            Ok(ExitCode::SUCCESS)
        }
        _ => Err(usage()),
    }
}

fn execute(format: &mut MessageFormat) -> Result<ExitCode, Error> {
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
        "library" => {
            let wanted = args.next().map(|a| a.into_string().map_err(|_| usage())).transpose()?;
            if args.next().is_some() {
                return Err(usage());
            }
            print!("{}", qorec::library(wanted.as_deref()));
            return Ok(ExitCode::SUCCESS);
        }
        "page" => {
            let path = PathBuf::from(args.next().ok_or_else(usage)?);
            if args.next().is_some() {
                return Err(usage());
            }
            print!("{}", qorec::page::read(&path, false).map_err(Error::Other)?);
            return Ok(ExitCode::SUCCESS);
        }
        "fmt" | "lint" | "doc" => return developer_command(&command, args, format),
        "add" | "publish" | "deps" => {
            let project = PathBuf::from(args.next().ok_or_else(usage)?);
            let other = if command == "deps" { None } else { Some(PathBuf::from(args.next().ok_or_else(usage)?)) };
            if args.next().is_some() {
                return Err(usage());
            }
            match command.as_str() {
                "add" => {
                    qorec::package::add_local(&project, &other.ok_or_else(usage)?)?;
                    println!("Added exact-version dependency and updated lockfile");
                }
                "publish" => println!("{}", qorec::package::publish_local(&project, &other.ok_or_else(usage)?)?.display()),
                _ => println!("{}", qorec::package::dependencies(&project)?),
            }
            return Ok(ExitCode::SUCCESS);
        }
        "lsp" => {
            if args.next().is_some() {
                return Err(usage());
            }
            qorec::lsp::serve(std::io::stdin().lock(), std::io::stdout().lock())?;
            return Ok(ExitCode::SUCCESS);
        }
        "new" | "lock" | "build" | "run" | "test" | "fix" | "check" | "inspect" | "impact" | "search" | "context" | "profile"
        | "session" | "verify" | "prove" | "sample" | "optimize-report" => {}
        _ => return Err(usage()),
    }
    let (mut input, mut output, mut symbol, mut query) = (None, None, None, None);
    let (mut budget, mut limit, mut iterations) = (None, None, None);
    let (mut min, mut max) = (None, None);
    let (mut cases, mut seed) = (None, None);
    let mut all_bits = false;
    let mut symbolic = false;
    let mut assumption = None;
    let mut source = false;
    let mut guess = false;
    let mut mode = Mode::Quick;
    let mut project = None;
    let mut look = Look::default();
    let (mut filter, mut affected_by) = (None, None);
    while let Some(a) = args.next() {
        let string = |args: &mut std::iter::Skip<std::env::ArgsOs>| args.next().and_then(|s| s.into_string().ok()).ok_or_else(usage);
        let number = |args: &mut std::iter::Skip<std::env::ArgsOs>| string(args)?.parse::<usize>().map_err(|_| usage());
        match a.to_str() {
            Some("--help" | "-h") => {
                println!("{USAGE}");
                return Ok(ExitCode::SUCCESS);
            }
            Some("-o") if output.is_none() => output = Some(PathBuf::from(args.next().ok_or_else(usage)?)),
            Some("--symbol") if symbol.is_none() => symbol = Some(string(&mut args)?),
            Some("--query") if query.is_none() => query = Some(string(&mut args)?),
            Some("--budget-bytes") if budget.is_none() => budget = Some(number(&mut args)?),
            Some("--limit") if limit.is_none() => limit = Some(number(&mut args)?),
            Some("--iterations") if iterations.is_none() => iterations = Some(number(&mut args)?),
            Some("--cases") if cases.is_none() => cases = Some(number(&mut args)?),
            Some("--seed") if seed.is_none() => seed = Some(string(&mut args)?.parse::<u64>().map_err(|_| usage())?),
            Some("--min") if min.is_none() => min = Some(string(&mut args)?.parse::<i64>().map_err(|_| usage())?),
            Some("--max") if max.is_none() => max = Some(string(&mut args)?.parse::<i64>().map_err(|_| usage())?),
            Some("--source") if !source => source = true,
            Some("--release") if mode == Mode::Quick => mode = Mode::Release,
            Some("--native") if mode == Mode::Quick => mode = Mode::Native,
            Some(name) if project.is_none() && command == "new" && PROJECTS.iter().any(|p| name.strip_prefix("--") == Some(p.0)) => {
                project = PROJECTS.iter().position(|p| name.ends_with(p.0));
            }
            Some("--window") if !look.window && command == "build" => look.window = true,
            Some("--icon") if look.icon.is_none() && command == "build" => look.icon = Some(PathBuf::from(args.next().ok_or_else(usage)?)),
            Some("--guess") if !guess => guess = true,
            Some("--filter") if filter.is_none() => filter = Some(string(&mut args)?),
            Some("--affected-by") if affected_by.is_none() => affected_by = Some(string(&mut args)?),
            Some("--all-bits") if !all_bits => all_bits = true,
            Some("--symbolic") if !symbolic => symbolic = true,
            Some("--assume") if assumption.is_none() => assumption = Some(string(&mut args)?),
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
    if (matches!(command.as_str(), "impact" | "context" | "prove" | "sample") != symbol.is_some())
        || ((command == "search") != query.is_some())
        || ((cases.is_some() || seed.is_some()) && command != "sample")
        || (output.is_some() && command != "build")
        || (budget.is_some() && command != "context")
        || (source && !matches!(command.as_str(), "context" | "session"))
        || (limit.is_some() && command != "search")
        || (iterations.is_some() && command != "profile")
        || ((min.is_some() || max.is_some() || all_bits || symbolic) && command != "prove")
        || ((all_bits || symbolic) && (min.is_some() || max.is_some()))
        || (assumption.is_some() && (command != "prove" || !symbolic))
        || (all_bits && symbolic)
        || (mode != Mode::Quick && !matches!(command.as_str(), "build" | "run"))
        || (guess && command != "fix")
        || ((filter.is_some() || affected_by.is_some()) && command != "test")
    {
        return Err(usage());
    }
    if command == "run" && mode == Mode::Release && !input.is_dir() {
        // The program is only used here. A package keeps its executable.
        mode = Mode::Native;
    }
    if command == "test" {
        return test(&input, &testing::Options { filter, affected_by }, *format);
    }
    if input.is_dir() && matches!(command.as_str(), "build" | "run" | "check") {
        if output.is_some() {
            return Err(Error::Other("package outputs use build/<package-name>".into()));
        }
        if command == "check" {
            qorec::package::check(&input)?;
        } else {
            let executable = qorec::package::build_as(&input, mode, &look)?;
            if command == "run" {
                // Files are named from the project's directory.
                let executable = executable.canonicalize().map_err(|e| Error::Other(e.to_string()))?;
                let status =
                    Command::new(executable).current_dir(&input).status().map_err(|e| Error::Other(format!("cannot run package: {e}")))?;
                return Ok(status.code().map_or(ExitCode::FAILURE, |code| ExitCode::from(code as u8)));
            }
            println!("{}", executable.display());
        }
        return Ok(ExitCode::SUCCESS);
    }
    match command.as_str() {
        "fix" => {
            let outcome = qorec::fix::fix(&input, guess)?;
            for change in &outcome.applied {
                eprintln!("fixed {change}");
            }
            if let Some(errors) = outcome.remaining {
                return Err(errors);
            }
            eprintln!("{} fixed, no errors left", outcome.applied.len());
        }
        "new" => new_project(&input, project)?,
        "lock" => qorec::package::lock(&input)?,
        "optimize-report" => println!("{}", qorec::optimization_report(&input)?),
        "session" => qorec::omega::serve(input, source, std::io::stdin().lock(), std::io::stdout().lock())?,
        "sample" => {
            let symbol = symbol.ok_or_else(usage)?;
            let report =
                proof::sample(&input, &symbol, cases.unwrap_or(proof::DEFAULT_SAMPLE_CASES), seed.unwrap_or(proof::DEFAULT_SAMPLE_SEED))?;
            println!("{report}");
            return Ok(match report["status"].as_str() {
                Some("passed") => ExitCode::SUCCESS,
                Some("failed") => ExitCode::FAILURE,
                _ => ExitCode::from(2),
            });
        }
        "prove" => {
            let symbol = symbol.ok_or_else(usage)?;
            let report = if all_bits {
                proof::prove_all_bits(&input, &symbol)?
            } else if let Some(precondition) = assumption {
                proof::prove_contract(&input, &symbol, &precondition)?
            } else if symbolic {
                proof::prove_symbolic(&input, &symbol)?
            } else {
                proof::prove(&input, &symbol, min.unwrap_or(proof::DEFAULT_MIN), max.unwrap_or(proof::DEFAULT_MAX))?
            };
            println!("{report}");
            return Ok(match report["status"].as_str() {
                Some("proved") => ExitCode::SUCCESS,
                Some("disproved") => ExitCode::FAILURE,
                _ => ExitCode::from(2),
            });
        }
        "verify" => {
            let bytes = qorec::object(&input)?;
            println!("Verified type/ownership checking and native code generation ({} object bytes); not a formal proof.", bytes.len());
        }
        "inspect" => println!("{}", qorec::semantic::graph_json(&input)?),
        "impact" => println!("{}", qorec::semantic::impact_json(&input, &symbol.ok_or_else(usage)?)?),
        "search" => {
            println!("{}", context::search_json(&input, &query.ok_or_else(usage)?, limit.unwrap_or(context::DEFAULT_SEARCH_LIMIT))?);
        }
        "context" => println!(
            "{}",
            context::context_json(&input, &symbol.ok_or_else(usage)?, budget.unwrap_or(context::DEFAULT_BUDGET_BYTES), source)?
        ),
        "profile" => println!("{}", profile::profile_json(&input, iterations.unwrap_or(profile::DEFAULT_ITERATIONS))?),
        "check" => {
            qorec::check(&input)?;
        }
        "build" => qorec::build_as(&input, &output.unwrap_or_else(|| qorec::default_output(&input)), mode, &look)?,
        _ => {
            let temp = TempDir::new()?;
            let program = temp.path().join(if cfg!(windows) { "program.exe" } else { "program" });
            qorec::build_with(&input, &program, mode)?;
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
