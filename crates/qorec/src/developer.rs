//! Compiler-backed developer tools. They never execute a user's program.
use crate::Error;
use qore_diag::{SourceMap, Span};
use qore_sema::hir::{Arg, Block, Expr, ExprKind, Function, Stmt};
use qore_syntax::ast::{Item, ItemKind, TypeExpr};
use qore_syntax::{Token, TokenKind};
use serde::Serialize;
use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

const MAX_FILE: usize = 512 * 1024;

fn error(message: impl Into<String>) -> Error {
    Error::Other(message.into())
}

fn syntax(name: &str, text: &str) -> Result<Vec<Token>, Error> {
    let diagnostics = |d| {
        let mut map = SourceMap::default();
        map.add(name, text);
        Error::Source(d, map)
    };
    qore_syntax::parse(0, text).map_err(diagnostics)?;
    qore_syntax::lex(0, text).map_err(diagnostics)
}

fn punct(token: &Token, value: &str) -> bool {
    matches!(&token.kind, TokenKind::Punct(p) if *p == value)
}

fn horizontal(c: char) -> bool {
    c == ' ' || c == '\t'
}

/// Only whitespace outside tokens can change. Line breaks are syntax; strings
/// (including nested interpolation), comments and literal spelling stay intact.
pub fn format_source(name: &str, text: &str) -> Result<String, Error> {
    if text.len() > MAX_FILE {
        return Err(error("formatter source exceeds 512 KiB"));
    }
    let original = syntax(name, text)?;
    let tokens = &original[..original.len() - 1]; // EOF
    let mut out = String::with_capacity(text.len());
    let (mut first, mut start, mut depth) = (0, 0, 0usize);
    for line in text.split_inclusive('\n') {
        let end = start + line.len();
        while first < tokens.len() && tokens[first].span.end as usize <= start {
            first += 1;
        }
        let mut last = first;
        while last < tokens.len() && (tokens[last].span.start as usize) < end {
            last += 1;
        }
        let on_line = &tokens[first..last];
        let spanning = on_line.iter().any(|t| (t.span.start as usize) < start || t.span.end as usize > end);
        let leading_closes = on_line.iter().take_while(|t| punct(t, "}")).count();
        let indent = depth.saturating_sub(leading_closes).min(128);
        if spanning {
            out.push_str(line);
        } else {
            let (body, ending) = if let Some(s) = line.strip_suffix("\r\n") {
                (s, "\r\n")
            } else if let Some(s) = line.strip_suffix('\n') {
                (s, "\n")
            } else {
                (line, "")
            };
            let trimmed = body.trim_matches(horizontal);
            if !trimmed.is_empty() {
                out.push_str(&" ".repeat(indent * 4));
                let mut at = start + body.len() - body.trim_start_matches(horizontal).len();
                let until = start + body.trim_end_matches(horizontal).len();
                for pair in on_line.windows(2) {
                    let (left, right) = (&pair[0], &pair[1]);
                    let a = left.span.end as usize;
                    let b = right.span.start as usize;
                    if a < at || b > until || !text[a..b].chars().all(horizontal) {
                        continue;
                    }
                    let spaced =
                        |t: &Token| ["=", "+=", "-=", "*=", "/=", "%=", "=>", "->", "==", "!=", "&&", "||"].iter().any(|p| punct(t, p));
                    if spaced(left) || spaced(right) || punct(left, ",") || punct(left, ":") || punct(right, "{") {
                        // No changes to comments, token spelling or line boundaries.
                        out.push_str(&text[at..a]);
                        out.push(' ');
                        at = b;
                    }
                }
                out.push_str(&text[at..until]);
            }
            out.push_str(ending);
        }
        for token in on_line.iter().filter(|t| t.span.start as usize >= start) {
            if punct(token, "{") {
                depth += 1;
            } else if punct(token, "}") {
                depth = depth.saturating_sub(1);
            }
        }
        start = end;
    }
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    if out.len() > MAX_FILE {
        return Err(error("formatted source exceeds 512 KiB"));
    }
    let formatted = syntax(name, &out)?;
    fn raw<'a>(s: &'a str, t: &Token) -> &'a str {
        s.get(t.span.start as usize..t.span.end as usize).unwrap_or("")
    }
    if original.len() != formatted.len()
        || original.iter().zip(&formatted).any(|(a, b)| a.newline_before != b.newline_before || raw(text, a) != raw(&out, b))
    {
        return Err(error("formatter refused a change that would alter the token stream"));
    }
    Ok(out)
}

#[derive(Serialize)]
pub struct FormatReport {
    pub files: usize,
    pub changed: Vec<PathBuf>,
}

fn read_file(path: &Path) -> Result<(String, fs::Permissions), Error> {
    let metadata = fs::symlink_metadata(path).map_err(|e| error(e.to_string()))?;
    if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > MAX_FILE as u64 {
        return Err(error(format!("not a plain bounded source file: {}", path.display())));
    }
    let mut text = String::new();
    fs::File::open(path)
        .map_err(|e| error(e.to_string()))?
        .take(MAX_FILE as u64 + 1)
        .read_to_string(&mut text)
        .map_err(|e| error(e.to_string()))?;
    if text.len() > MAX_FILE {
        return Err(error("source exceeds 512 KiB"));
    }
    Ok((text, metadata.permissions()))
}

/// Format the selected file, or owned package sources only. Never format
/// generated QHTML, locked dependencies, symlinks or build output.
pub fn format_path(path: &Path, check_only: bool) -> Result<FormatReport, Error> {
    let paths = if path.is_dir() {
        crate::package::source_files(path)?
    } else if path.extension().is_some_and(|ext| ext == "qore") {
        vec![path.to_path_buf()]
    } else {
        return Err(error("formatter expects a .qore file or package directory"));
    };
    let mut changed = Vec::new();
    let mut planned = Vec::new();
    for path in &paths {
        let (old, permissions) = read_file(path)?;
        let new = format_source(&path.display().to_string(), &old)?;
        if new != old {
            changed.push(path.clone());
            planned.push((path, old, new, permissions));
        }
    }
    if !check_only {
        // Validate every source before writing any. Each replacement is staged
        // beside the destination and guarded against concurrent content changes.
        for (path, old, new, permissions) in planned {
            if read_file(path)?.0 != old {
                return Err(error(format!("source changed during formatting: {}", path.display())));
            }
            let temp = crate::output_temp(path)?;
            let staged = temp.path().join("formatted.qore");
            fs::write(&staged, new).map_err(|e| error(e.to_string()))?;
            fs::set_permissions(&staged, permissions).map_err(|e| error(e.to_string()))?;
            crate::publish(&staged, path)?;
        }
    }
    Ok(FormatReport { files: paths.len(), changed })
}

#[derive(Serialize)]
pub struct Warning {
    pub code: &'static str,
    pub message: String,
    pub file: String,
    pub line: u32,
    pub column: u32,
}

fn referenced_expr(expr: &Expr, used: &mut BTreeSet<usize>) {
    match &expr.kind {
        ExprKind::Local(id) | ExprKind::Move(id) => {
            used.insert(*id);
        }
        ExprKind::Field(base, _) | ExprKind::Repeat(base, _) | ExprKind::Unary(_, base) | ExprKind::Try { value: base, .. } => {
            referenced_expr(base, used);
        }
        ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) => {
            referenced_expr(a, used);
            referenced_expr(b, used);
        }
        ExprKind::Call(_, args) | ExprKind::Spawn(_, args) => {
            for arg in args {
                match arg {
                    Arg::Value(e) | Arg::Ref { place: e, .. } => referenced_expr(e, used),
                }
            }
        }
        ExprKind::StructLit(fields) | ExprKind::Variant(_, fields) => {
            for (_, e) in fields {
                referenced_expr(e, used);
            }
        }
        ExprKind::Array(items) | ExprKind::Builtin(_, items) => {
            for e in items {
                referenced_expr(e, used);
            }
        }
        ExprKind::If { cond, then, otherwise } => {
            referenced_expr(cond, used);
            referenced_block(then, used, &mut BTreeSet::new());
            if let Some(e) = otherwise {
                referenced_expr(e, used);
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            referenced_expr(scrutinee, used);
            for arm in arms {
                referenced_expr(&arm.body, used);
            }
        }
        ExprKind::Block(block) => referenced_block(block, used, &mut BTreeSet::new()),
        ExprKind::Unit | ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) => {}
    }
}

fn referenced_block(block: &Block, used: &mut BTreeSet<usize>, declared: &mut BTreeSet<usize>) {
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let(id, expr) => {
                declared.insert(*id);
                referenced_expr(expr, used);
            }
            Stmt::Assign { target, value, .. } => {
                referenced_expr(target, used);
                referenced_expr(value, used);
            }
            Stmt::Expr(expr) | Stmt::Return(Some(expr)) => referenced_expr(expr, used),
            Stmt::While { cond, body } => {
                referenced_expr(cond, used);
                referenced_block(body, used, declared);
            }
            Stmt::For { start, end, body, each, .. } => {
                referenced_expr(start, used);
                referenced_expr(end, used);
                if let Some((_, expr)) = each {
                    referenced_expr(expr, used);
                }
                referenced_block(body, used, declared);
            }
            Stmt::Loop(body) => referenced_block(body, used, declared),
            Stmt::Break | Stmt::Continue | Stmt::Return(None) => {}
        }
    }
    if let Some(expr) = &block.tail {
        referenced_expr(expr, used);
    }
}

fn source_at(map: &SourceMap, span: Span) -> Option<&str> {
    map.file(span.file)?.text.get(span.start as usize..span.end as usize)
}

fn lint_function(f: &Function, map: &SourceMap, warnings: &mut Vec<Warning>) {
    let mut used = BTreeSet::new();
    let mut declared = BTreeSet::new();
    referenced_block(&f.body, &mut used, &mut declared);
    // Only explicit local bindings, not generated temporaries, parameters,
    // pattern/loop variables, or discarded "_" names.
    for id in declared.difference(&used) {
        let local = &f.locals[*id];
        if local.name.starts_with('_') || source_at(map, local.span) != Some(local.name.as_str()) {
            continue;
        }
        let (line, column) = map.line_col(local.span.file, local.span.start);
        if let Some(file) = map.file(local.span.file) {
            warnings.push(Warning {
                code: "W0001",
                message: format!("unused local '{}'; use an underscore prefix if it is intentional", local.name),
                file: file.name.clone(),
                line,
                column,
            });
        }
    }
}

fn lint_file(path: &Path) -> Result<Vec<Warning>, Error> {
    if crate::page::is_page(path) {
        return Err(error("lint .qore files; QHTML source mapping is not available yet"));
    }
    let (program, map) = crate::check(path)?;
    let mut warnings = Vec::new();
    for f in &program.functions {
        lint_function(f, &map, &mut warnings);
    }
    warnings.sort_by(|a, b| (&a.file, a.line, a.column, &a.message).cmp(&(&b.file, b.line, b.column, &b.message)));
    warnings.dedup_by(|a, b| a.file == b.file && a.line == b.line && a.column == b.column && a.code == b.code);
    Ok(warnings)
}

pub fn lint(path: &Path) -> Result<Vec<Warning>, Error> {
    if path.is_dir() {
        crate::package::with_entry(path, |entry| {
            let mut warnings = lint_file(entry)?;
            if let Some(root) = entry.parent() {
                for warning in &mut warnings {
                    let p = Path::new(&warning.file);
                    if let Ok(relative) = p.strip_prefix(root) {
                        warning.file = relative.display().to_string();
                    }
                }
            }
            Ok(warnings)
        })
    } else {
        lint_file(path)
    }
}

#[derive(Serialize)]
pub struct Symbol {
    pub name: String,
    pub kind: &'static str,
    pub public: bool,
    pub signature: String,
    pub doc: String,
    pub line: u32,
    pub file: String,
}

fn doc_comment(map: &SourceMap, span: Span) -> String {
    let Some(file) = map.file(span.file) else { return String::new() };
    let Some(before) = file.text.get(..span.start as usize) else { return String::new() };
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    let mut comments = Vec::new();
    for line in before[..line_start].lines().rev() {
        let Some(comment) = line.trim_start().strip_prefix("///") else { break };
        comments.push(comment.trim_start());
    }
    comments.reverse();
    comments.join("\n")
}

fn type_source(map: &SourceMap, ty: &TypeExpr) -> String {
    source_at(map, ty.span()).unwrap_or("?").split_whitespace().collect::<Vec<_>>().join(" ")
}

fn generic_names(names: &[qore_syntax::ast::Ident]) -> String {
    if names.is_empty() {
        String::new()
    } else {
        format!("[{}]", names.iter().map(|n| n.name.as_str()).collect::<Vec<_>>().join(", "))
    }
}

fn symbols(items: &[Item], prefix: &str, root: &Path, map: &SourceMap, out: &mut Vec<Symbol>) {
    for item in items {
        let n = &item.name.name;
        if n.starts_with(qore_syntax::ast::TEST_PREFIX) {
            continue;
        }
        let name = format!("{prefix}{n}");
        let visibility = if item.public { "pub " } else { "" };
        let (kind, declaration) = match &item.kind {
            ItemKind::Function(f) => {
                let params =
                    f.params.iter().map(|p| format!("{}: {}", p.name.name, type_source(map, &p.ty))).collect::<Vec<_>>().join(", ");
                let ret = f.ret.as_ref().map_or(String::new(), |ty| format!(" -> {}", type_source(map, ty)));
                ("function", format!("fn {name}{}({params}){ret}", generic_names(&f.type_params)))
            }
            ItemKind::Struct { type_params, fields } => {
                let fields = fields.iter().map(|f| format!("{}: {}", f.name.name, type_source(map, &f.ty))).collect::<Vec<_>>().join(", ");
                ("struct", format!("struct {name}{} {{ {fields} }}", generic_names(type_params)))
            }
            ItemKind::Enum { type_params, variants } => {
                let variants = variants
                    .iter()
                    .map(|v| {
                        if v.fields.is_empty() {
                            v.name.name.clone()
                        } else {
                            format!("{}({})", v.name.name, v.fields.iter().map(|t| type_source(map, t)).collect::<Vec<_>>().join(", "))
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                ("enum", format!("enum {name}{} {{ {variants} }}", generic_names(type_params)))
            }
            ItemKind::Const { ty, .. } => ("constant", format!("const {name}: {}", type_source(map, ty))),
            ItemKind::Module { items: body } => {
                if let Some(body) = body {
                    symbols(body, &format!("{name}::"), root, map, out);
                }
                ("module", format!("mod {name}"))
            }
        };
        let span = item.name.span;
        let (line, _) = map.line_col(span.file, span.start);
        let file = map.file(span.file).map_or(String::new(), |f| {
            let path = Path::new(&f.name);
            path.strip_prefix(root).unwrap_or(path).display().to_string()
        });
        out.push(Symbol {
            name,
            kind,
            public: item.public,
            signature: format!("{visibility}{declaration}"),
            doc: doc_comment(map, span),
            line,
            file,
        });
    }
}

fn doc_file(path: &Path) -> Result<Vec<Symbol>, Error> {
    if crate::page::is_page(path) {
        return Err(error("generate documentation from .qore source, not generated QHTML"));
    }
    crate::check(path)?;
    let source = crate::parse_program(path)?;
    let mut out = Vec::new();
    symbols(&source.items, "", path.parent().unwrap_or_else(|| Path::new(".")), &source.map, &mut out);
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

pub fn documentation(path: &Path) -> Result<Vec<Symbol>, Error> {
    if path.is_dir() {
        crate::package::with_entry(path, doc_file)
    } else {
        doc_file(path)
    }
}

pub fn markdown(symbols: &[Symbol]) -> String {
    let mut out = String::from("# Qore source reference\n\nGenerated by the Qore compiler from checked source.\n");
    for symbol in symbols {
        out.push_str(&format!("\n## {}\n\n```qore\n{}\n```\n\n", symbol.name, symbol.signature));
        if !symbol.doc.is_empty() {
            out.push_str(&symbol.doc);
            out.push_str("\n\n");
        }
        out.push_str(&format!("Source: {}:{} · {}\n", symbol.file, symbol.line, if symbol.public { "public" } else { "private" }));
    }
    out
}
