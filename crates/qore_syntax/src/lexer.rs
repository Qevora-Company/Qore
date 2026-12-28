use qore_diag::{Diagnostic, Span};

#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    Ident(String),
    Int(u64),
    Float(f64),
    Str(String),
    Keyword(&'static str),
    Punct(&'static str),
    Eof,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
    /// True when at least one line break separates this token from the previous one.
    pub newline_before: bool,
}

const KEYWORDS: &[&str] = &[
    "fn", "let", "var", "const", "struct", "enum", "mod", "pub", "if", "else", "while", "for", "in", "loop", "break", "continue", "return",
    "match", "true", "false",
];

// Longest first, so that maximal munch works.
const PUNCTS: &[&str] = &[
    "..=", "<<=", ">>=", "->", "=>", "::", "..", "==", "!=", "<=", ">=", "&&", "||", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=",
    "<<", ">>", "+", "-", "*", "/", "%", "=", "<", ">", "!", "&", "|", "^", "~", "(", ")", "{", "}", "[", "]", ",", ";", ":", ".", "?",
];

pub fn lex(file: u32, src: &str) -> Result<Vec<Token>, Vec<Diagnostic>> {
    let bytes = src.as_bytes();
    let mut tokens = Vec::new();
    let mut errors = Vec::new();
    let mut i = 0;
    let mut newline = false;
    let span = |a: usize, b: usize| Span { file, start: a as u32, end: b as u32 };
    if src.len() > u32::MAX as usize / 2 {
        return Err(vec![Diagnostic::new("E0001", span(0, 0), "source file is too large")]);
    }
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'\n' {
            newline = true;
            i += 1;
            continue;
        }
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if bytes[i..].starts_with(b"//") {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        let start = i;
        let kind = if c.is_ascii_alphabetic() || c == b'_' {
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &src[start..i];
            match KEYWORDS.iter().find(|k| **k == word) {
                Some(k) => TokenKind::Keyword(k),
                None => TokenKind::Ident(word.to_string()),
            }
        } else if bytes[i..].starts_with(b"0x") || bytes[i..].starts_with(b"0b") || bytes[i..].starts_with(b"0o") {
            let radix = match bytes[i + 1] {
                b'x' => 16,
                b'b' => 2,
                _ => 8,
            };
            i += 2;
            let digits = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let value: String = src[digits..i].chars().filter(|&c| c != '_').collect();
            match u64::from_str_radix(&value, radix) {
                Ok(n) => TokenKind::Int(n),
                Err(_) => {
                    errors.push(Diagnostic::new("E0002", span(start, i), "invalid or out-of-range radix literal"));
                    TokenKind::Int(0)
                }
            }
        } else if c.is_ascii_digit() {
            let digits = |i: &mut usize| {
                while *i < bytes.len() && (bytes[*i].is_ascii_digit() || bytes[*i] == b'_') {
                    *i += 1;
                }
            };
            digits(&mut i);
            let mut float = false;
            if i + 1 < bytes.len() && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
                float = true;
                i += 1;
                digits(&mut i);
            }
            if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
                let mut j = i + 1;
                if j < bytes.len() && (bytes[j] == b'+' || bytes[j] == b'-') {
                    j += 1;
                }
                if j < bytes.len() && bytes[j].is_ascii_digit() {
                    float = true;
                    i = j;
                    digits(&mut i);
                }
            }
            let text: String = src[start..i].chars().filter(|&c| c != '_').collect();
            let parsed = if float {
                text.parse::<f64>().ok().filter(|f| f.is_finite()).map(TokenKind::Float)
            } else {
                text.parse::<u64>().ok().map(TokenKind::Int)
            };
            parsed.unwrap_or_else(|| {
                errors.push(Diagnostic::new("E0002", span(start, i), "number literal is out of range"));
                TokenKind::Int(0)
            })
        } else if c == b'"' {
            i += 1;
            let mut value = String::new();
            let mut closed = false;
            while i < bytes.len() {
                let ch = src[i..].chars().next().unwrap_or('\0');
                i += ch.len_utf8();
                match ch {
                    '"' => {
                        closed = true;
                        break;
                    }
                    '\n' => break,
                    '\\' => {
                        let Some(esc) = src[i..].chars().next() else { break };
                        i += esc.len_utf8();
                        match esc {
                            'n' => value.push('\n'),
                            't' => value.push('\t'),
                            'r' => value.push('\r'),
                            '0' => value.push('\0'),
                            '\\' => value.push('\\'),
                            '"' => value.push('"'),
                            _ => errors.push(Diagnostic::new("E0003", span(i - 1 - esc.len_utf8(), i), "unknown escape sequence")),
                        }
                    }
                    other => value.push(other),
                }
            }
            if !closed {
                errors.push(Diagnostic::new("E0004", span(start, start + 1), "unterminated string literal"));
            }
            TokenKind::Str(value)
        } else if let Some(p) = PUNCTS.iter().find(|p| bytes[i..].starts_with(p.as_bytes())) {
            i += p.len();
            TokenKind::Punct(p)
        } else {
            let ch = src[i..].chars().next().unwrap_or('\0');
            i += ch.len_utf8();
            errors.push(Diagnostic::new("E0005", span(start, i), format!("unexpected character `{}`", ch.escape_debug())));
            continue;
        };
        tokens.push(Token { kind, span: span(start, i), newline_before: newline });
        newline = false;
    }
    tokens.push(Token { kind: TokenKind::Eof, span: span(src.len(), src.len()), newline_before: true });
    if errors.is_empty() {
        Ok(tokens)
    } else {
        Err(errors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(src: &str) -> Vec<TokenKind> {
        lex(0, src).unwrap().into_iter().map(|t| t.kind).collect()
    }

    #[test]
    fn numbers_ranges_and_punctuation() {
        use TokenKind::*;
        assert_eq!(kinds("0..=10"), vec![Int(0), Punct("..="), Int(10), Eof]);
        assert_eq!(kinds("1_000 2.5e2"), vec![Int(1000), Float(250.0), Eof]);
    }

    #[test]
    fn strings_and_comments() {
        assert_eq!(kinds("\"a\\n\" // no"), vec![TokenKind::Str("a\n".into()), TokenKind::Eof]);
    }

    #[test]
    fn errors_are_reported() {
        assert_eq!(lex(0, "\"open").unwrap_err()[0].code, "E0004");
        assert_eq!(lex(0, "99999999999999999999").unwrap_err()[0].code, "E0002");
        assert_eq!(lex(0, "@").unwrap_err()[0].code, "E0005");
    }
}
