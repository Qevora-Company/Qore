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
    /// Another place that explains the error, such as where a value was moved.
    pub related: Option<Box<(Span, String)>>,
    pub fix: Option<Box<Fix>>,
}

/// A change that resolves the error. Applying every edit is one fix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fix {
    pub message: String,
    /// Non-overlapping replacements. An empty span inserts.
    pub edits: Vec<(Span, String)>,
    /// False for a guess, such as the intended spelling of a name.
    pub certain: bool,
}

/// The candidate a misspelled name most likely meant, if any is close.
pub fn closest<'a>(name: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    // Two swapped neighbours count as one mistake.
    fn distance(a: &[char], b: &[char]) -> usize {
        let mut rows = vec![vec![0; b.len() + 1]; a.len() + 1];
        rows[0] = (0..=b.len()).collect();
        for i in 1..=a.len() {
            rows[i][0] = i;
            for j in 1..=b.len() {
                let same = usize::from(a[i - 1] != b[j - 1]);
                let mut best = (rows[i - 1][j - 1] + same).min(rows[i - 1][j] + 1).min(rows[i][j - 1] + 1);
                if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                    best = best.min(rows[i - 2][j - 2] + 1);
                }
                rows[i][j] = best;
            }
        }
        rows[a.len()][b.len()]
    }
    let wanted: Vec<char> = name.to_lowercase().chars().collect();
    if wanted.len() > 64 {
        return None;
    }
    // One mistake in a short name, two or three in a longer one.
    let limit = wanted.len().div_ceil(3).min(3);
    candidates
        .into_iter()
        .filter(|c| *c != name && c.len() <= 64)
        .map(|c| (distance(&wanted, &c.to_lowercase().chars().collect::<Vec<_>>()), c))
        .filter(|(d, c)| *d <= limit && *d < wanted.len().max(c.chars().count()))
        .min()
        .map(|(_, c)| c)
}

impl Diagnostic {
    pub fn new(code: &'static str, span: Span, message: impl Into<String>) -> Self {
        Diagnostic { code, message: message.into(), span, note: None, related: None, fix: None }
    }

    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }

    pub fn with_related(mut self, span: Span, message: impl Into<String>) -> Self {
        self.related = Some(Box::new((span, message.into())));
        self
    }

    pub fn with_fix(mut self, message: impl Into<String>, edits: Vec<(Span, String)>) -> Self {
        self.fix = Some(Box::new(Fix { message: message.into(), edits, certain: true }));
        self
    }

    /// Suggest replacing the misspelled name at `span`.
    pub fn did_you_mean(self, span: Span, candidate: Option<&str>) -> Self {
        match candidate {
            // Never applied by itself: a wrong guess would stop the program.
            Some("panic") => self.with_note("did you mean `panic`?"),
            Some(c) => {
                let edits = vec![(span, c.to_string())];
                Self { fix: Some(Box::new(Fix { message: format!("did you mean `{c}`?"), edits, certain: false })), ..self }
            }
            None => self,
        }
    }

    pub fn render(&self, map: &SourceMap) -> String {
        let (line, col) = map.line_col(self.span.file, self.span.start);
        let mut out = format!("error[{}]: {}\n  --> {}\n", self.code, self.message, map.location(self.span));
        let mut quote = |span: Span, line: u32, col: u32, label: &str| {
            let Some(text) = map.file(span.file).and_then(|f| f.text.lines().nth(line as usize - 1)) else { return };
            let pad: String = text.chars().take(col as usize - 1).map(|c| if c == '\t' { '\t' } else { ' ' }).collect();
            let (end_line, end_col) = map.line_col(span.file, span.end);
            let end = if end_line == line { end_col } else { text.chars().count() as u32 + 1 };
            let marks = "^".repeat(end.saturating_sub(col).max(1) as usize);
            out.push_str(&format!("     |\n{line:>4} | {text}\n     | {pad}{marks}{label}\n"));
        };
        quote(self.span, line, col, "");
        if let Some((span, message)) = self.related.as_deref() {
            let (line, col) = map.line_col(span.file, span.start);
            quote(*span, line, col, &format!(" {message}"));
        }
        if let Some(note) = &self.note {
            out.push_str(&format!("     = note: {note}\n"));
        }
        if let Some(fix) = &self.fix {
            let how = if fix.certain { " (`qore fix` can do this)" } else { "" };
            out.push_str(&format!("     = help: {}{how}\n", fix.message));
        }
        out
    }

    /// One JSON object, see docs/spec/compiler-interface.md.
    pub fn to_json(&self, map: &SourceMap) -> String {
        let (line, column) = map.line_col(self.span.file, self.span.start);
        let (end_line, end_column) = map.line_col(self.span.file, self.span.end);
        let location = |span: Span| {
            let (line, column) = map.line_col(span.file, span.start);
            serde_json::json!({
                "file": map.file(span.file).map(|f| f.name.as_str()),
                "byte_start": span.start, "byte_end": span.end, "line": line, "column": column,
            })
        };
        let related = self.related.as_deref().map(|(span, message)| serde_json::json!({"message": message, "at": location(*span)}));
        let fix = self.fix.as_ref().map(|fix| {
            let edits: Vec<_> =
                fix.edits.iter().map(|(span, text)| serde_json::json!({"at": location(*span), "replacement": text})).collect();
            serde_json::json!({"message": fix.message, "certain": fix.certain, "edits": edits})
        });
        serde_json::json!({
            "schema": DIAGNOSTIC_SCHEMA_VERSION,
            "severity": "error",
            "code": self.code,
            "message": self.message,
            "note": self.note,
            "related": related,
            "fix": fix,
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

#[cfg(test)]
mod tests {
    use super::closest;

    #[test]
    fn suggestions_need_a_close_name() {
        assert_eq!(closest("lenght", ["length", "width"]), Some("length"));
        assert_eq!(closest("Lenght", ["length"]), Some("length"));
        assert_eq!(closest("total", ["count", "sum"]), None);
        assert_eq!(closest("x", ["y"]), None);
        assert_eq!(closest("ab", ["ac"]), Some("ac"));
        assert_eq!(closest("yy", ["x", "y"]), Some("y"));
        assert_eq!(closest("prnit", ["panic", "print"]), Some("print"));
        assert_eq!(closest("fro", ["for", "fn"]), Some("for"));
    }
}
