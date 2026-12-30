use qore_diag::{Diagnostic, Span};

#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    Ident(String),
    Int(u64),
    Float(f64),
    Str(String),
    /// A string with `{..}` parts.
    Template(Vec<Part>),
    Keyword(&'static str),
    Punct(&'static str),
    Eof,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    Text(String),
    /// Tokens between the braces, ending with `Eof`.
    Code(Vec<Token>),
}

/// Strings inside `{..}` inside strings, and so on.
const MAX_TEMPLATE_DEPTH: u32 = 8;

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
    "..=", "<<=", ">>=", "->", "=>", "::", "..", "==", "!=", "<=", ">=", "&&", "||", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<",
    ">>", "+", "-", "*", "/", "%", "=", "<", ">", "!", "&", "|", "^", "~", "(", ")", "{", "}", "[", "]", ",", ";", ":", ".", "?",
];

pub fn lex(file: u32, src: &str) -> Result<Vec<Token>, Vec<Diagnostic>> {
    if src.len() > u32::MAX as usize / 2 {
        return Err(vec![Diagnostic::new("E0001", Span { file, start: 0, end: 0 }, "source file is too large")]);
    }
    lex_range(file, src, 0, 0)
}

/// Find the `}` that closes the `{` just before `i`, skipping nested strings.
fn closing_brace(bytes: &[u8], mut i: usize) -> Option<usize> {
    let (mut depth, mut quoted) = (0, false);
    while i < bytes.len() && bytes[i] != b'\n' {
        match bytes[i] {
            b'\\' if quoted => i += 1,
            b'"' => quoted = !quoted,
            b'{' if !quoted => depth += 1,
            b'}' if !quoted && depth == 0 => return Some(i),
            b'}' if !quoted => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    None
}

/// Lex `src` from byte `start`. Pass a prefix of the file to stop early, so
/// that spans always refer to the whole file.
fn lex_range(file: u32, src: &str, start: usize, depth: u32) -> Result<Vec<Token>, Vec<Diagnostic>> {
    let bytes = src.as_bytes();
    let mut tokens = Vec::new();
    let mut errors = Vec::new();
    let mut i = start;
    let mut newline = false;
    let span = |a: usize, b: usize| Span { file, start: a as u32, end: b as u32 };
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
            let mut parts = Vec::new();
            while i < bytes.len() {
                let ch = src[i..].chars().next().unwrap_or('\0');
                i += ch.len_utf8();
                match ch {
                    '"' => {
                        closed = true;
                        break;
                    }
                    '\n' => break,
                    '{' | '}' if bytes.get(i) == Some(&(ch as u8)) => {
                        value.push(ch);
                        i += 1;
                    }
                    '}' => {
                        let at = span(i - 1, i);
                        errors.push(
                            Diagnostic::new("E0006", at, "unmatched `}` in a string")
                                .with_fix("write `}}` for a literal brace", vec![(at, "}}".into())]),
                        );
                    }
                    '{' => {
                        let open = span(i - 1, i);
                        let literal = |m: &str| {
                            Diagnostic::new("E0006", open, m).with_fix("write `{{` for a literal brace", vec![(open, "{{".into())])
                        };
                        let Some(end) = closing_brace(bytes, i) else {
                            errors.push(literal("this `{` is never closed"));
                            continue;
                        };
                        if src[i..end].trim().is_empty() {
                            errors.push(literal("expected a value between `{` and `}`"));
                        } else if depth == MAX_TEMPLATE_DEPTH {
                            errors.push(Diagnostic::new("E0101", open, "strings are nested too deeply"));
                        } else {
                            if !value.is_empty() {
                                parts.push(Part::Text(std::mem::take(&mut value)));
                            }
                            match lex_range(file, &src[..end], i, depth + 1) {
                                Ok(code) => parts.push(Part::Code(code)),
                                Err(e) => errors.extend(e),
                            }
                        }
                        i = end + 1;
                    }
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
                            // `\x1b`, any ASCII character.
                            'x' if src.get(i..i + 2).is_some_and(|h| h.bytes().all(|b| b.is_ascii_hexdigit()) && h < "80") => {
                                value.push(u8::from_str_radix(&src[i..i + 2], 16).unwrap_or_default() as char);
                                i += 2;
                            }
                            _ => errors.push(Diagnostic::new("E0003", span(i - 1 - esc.len_utf8(), i), "unknown escape sequence")),
                        }
                    }
                    other => value.push(other),
                }
            }
            if !closed {
                errors.push(Diagnostic::new("E0004", span(start, start + 1), "unterminated string literal"));
            }
            if parts.is_empty() {
                TokenKind::Str(value)
            } else {
                if !value.is_empty() {
                    parts.push(Part::Text(value));
                }
                TokenKind::Template(parts)
            }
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
        assert_eq!(kinds("\"\\x1b[0m\""), vec![TokenKind::Str("\u{1b}[0m".into()), TokenKind::Eof]);
        for bad in ["\\x", "\\x1", "\\xff", "\\x+1", "\\xé"] {
            assert_eq!(lex(0, &format!("\"{bad}\"")).unwrap_err()[0].code, "E0003", "{bad}");
        }
    }

    #[test]
    fn errors_are_reported() {
        assert_eq!(lex(0, "\"open").unwrap_err()[0].code, "E0004");
        assert_eq!(lex(0, "99999999999999999999").unwrap_err()[0].code, "E0002");
        assert_eq!(lex(0, "@").unwrap_err()[0].code, "E0005");
        for bad in ["\"{\"", "\"}\"", "\"{}\"", "\"{ }\"", "\"{a\n}\""] {
            assert_eq!(lex(0, bad).unwrap_err()[0].code, "E0006", "{bad}");
        }
    }

    #[test]
    fn braces_in_strings_hold_code() {
        assert_eq!(kinds("\"{{x}}\""), vec![TokenKind::Str("{x}".into()), TokenKind::Eof]);
        let source = "\"a {f(\"}}\")} b\"";
        let TokenKind::Template(parts) = &kinds(source)[0] else { panic!() };
        assert_eq!((&parts[0], &parts[2]), (&Part::Text("a ".into()), &Part::Text(" b".into())));
        let Part::Code(code) = &parts[1] else { panic!() };
        assert_eq!(code[0].span.start as usize, source.find('f').unwrap());
    }
}
