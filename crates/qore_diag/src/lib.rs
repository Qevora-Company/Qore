//! Source files, spans and structured diagnostics shared by every compiler stage.

use serde::Serialize;

/// Version of the machine-readable diagnostic format.
pub const DIAGNOSTIC_SCHEMA_VERSION: u32 = 1;

/// A half-open byte range in one source file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize)]
pub struct Span {
    pub file: u32,
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub fn to(self, other: Span) -> Span {
        if self.file != other.file {
            return self;
        }
        Span { file: self.file, start: self.start.min(other.start), end: self.end.max(other.end) }
    }
}

#[derive(Debug, Clone)]
pub struct SourceFile {
    pub name: String,
    pub text: String,
}

#[derive(Debug, Default, Clone)]
pub struct SourceMap {
    files: Vec<SourceFile>,
}

impl SourceMap {
    pub fn add(&mut self, name: impl Into<String>, text: impl Into<String>) -> u32 {
        self.files.push(SourceFile { name: name.into(), text: text.into() });
        (self.files.len() - 1) as u32
    }

    pub fn file(&self, id: u32) -> Option<&SourceFile> {
        self.files.get(id as usize)
    }

    /// 1-based line and column (in characters) of a byte offset.
    pub fn line_col(&self, file: u32, offset: u32) -> (u32, u32) {
        let Some(f) = self.file(file) else { return (0, 0) };
        let mut end = (offset as usize).min(f.text.len());
        while !f.text.is_char_boundary(end) {
            end -= 1;
        }
        let before = &f.text[..end];
        let line = before.bytes().filter(|&b| b == b'\n').count() as u32 + 1;
        let col = before.rsplit('\n').next().unwrap_or("").chars().count() as u32 + 1;
        (line, col)
    }

    pub fn location(&self, span: Span) -> String {
        let (line, col) = self.line_col(span.file, span.start);
        let name = self.file(span.file).map_or("<unknown>", |f| f.name.as_str());
        format!("{name}:{line}:{col}")
    }
}

/// A compile error. `code` is stable across releases; `message` is not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: &'static str,
    pub message: String,
    pub span: Span,
    pub note: Option<String>,
}

impl Diagnostic {
    pub fn new(code: &'static str, span: Span, message: impl Into<String>) -> Self {
        Diagnostic { code, message: message.into(), span, note: None }
    }

    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }

    pub fn render(&self, map: &SourceMap) -> String {
        let (line, col) = map.line_col(self.span.file, self.span.start);
        let mut out = format!("error[{}]: {}\n  --> {}\n", self.code, self.message, map.location(self.span));
        if let Some(text) = map.file(self.span.file).and_then(|f| f.text.lines().nth(line as usize - 1)) {
            let pad: String = text.chars().take(col as usize - 1).map(|c| if c == '\t' { '\t' } else { ' ' }).collect();
            out.push_str(&format!("     |\n{line:>4} | {text}\n     | {pad}^\n"));
        }
        if let Some(note) = &self.note {
            out.push_str(&format!("     = note: {note}\n"));
        }
        out
    }

    /// One JSON object, see docs/spec/compiler-interface.md.
    pub fn to_json(&self, map: &SourceMap) -> String {
        let (line, column) = map.line_col(self.span.file, self.span.start);
        let (end_line, end_column) = map.line_col(self.span.file, self.span.end);
        serde_json::json!({
            "schema": DIAGNOSTIC_SCHEMA_VERSION,
            "severity": "error",
            "code": self.code,
            "message": self.message,
            "note": self.note,
            "file": map.file(self.span.file).map(|f| f.name.as_str()),
            "byte_start": self.span.start,
            "byte_end": self.span.end,
            "line": line,
            "column": column,
            "end_line": end_line,
            "end_column": end_column,
        })
        .to_string()
    }
}

pub type Result<T> = std::result::Result<T, Vec<Diagnostic>>;
