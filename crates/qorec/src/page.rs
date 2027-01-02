//! Compile trusted mixed HTML and Qore into ordinary native Qore code.
use std::io::Read;
use std::path::Path;

const MAX_BYTES: usize = 512 * 1024;
const MAX_NESTING: usize = 16;

pub fn is_page(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "qhtml")
}

pub fn enabled() -> bool {
    std::env::var_os("QORE_QHTML").as_deref() != Some(std::ffi::OsStr::new("0"))
}

fn append_literal(out: &mut String, text: &str) {
    if text.is_empty() {
        return;
    }
    out.push_str("    __qhtml_out.append(\"");
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            '{' => out.push_str("{{"),
            '}' => out.push_str("}}"),
            ch => out.push(ch),
        }
    }
    out.push_str("\")\n");
}

fn literal(out: &mut String, text: &str) {
    let mut start = 0;
    for (i, _) in text.char_indices() {
        if i - start >= 4096 {
            append_literal(out, &text[start..i]);
            start = i;
        }
    }
    append_literal(out, &text[start..]);
}

// Respect strings, nested Qore interpolation, and line comments when
// finding the end of a block. Invalid quoted strings fail closed.
fn skip_string(bytes: &[u8], mut i: usize, depth: usize) -> Option<usize> {
    if depth >= MAX_NESTING {
        return None;
    }
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'"' => return Some(i + 1),
            b'\n' => return None,
            b'{' if bytes.get(i + 1) == Some(&b'{') => i += 2,
            b'}' if bytes.get(i + 1) == Some(&b'}') => i += 2,
            b'{' => i = skip_interpolation(bytes, i + 1, depth + 1)?,
            _ => i += 1,
        }
    }
    None
}

fn skip_interpolation(bytes: &[u8], mut i: usize, depth: usize) -> Option<usize> {
    if depth >= MAX_NESTING {
        return None;
    }
    while i < bytes.len() {
        match bytes[i] {
            b'"' => i = skip_string(bytes, i + 1, depth + 1)?,
            b'{' => i = skip_interpolation(bytes, i + 1, depth + 1)?,
            b'}' => return Some(i + 1),
            b'\n' => return None,
            _ => i += 1,
        }
    }
    None
}

fn close_tag(bytes: &[u8], mut i: usize) -> Option<usize> {
    while i < bytes.len() {
        if bytes[i..].starts_with(b"?>") {
            return Some(i);
        }
        match bytes[i] {
            b'"' => i = skip_string(bytes, i + 1, 0)?,
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    None
}

/// Emit a reusable render function, optionally including a native main.
pub fn lower(source: &str, standalone: bool) -> Result<String, String> {
    if source.len() > MAX_BYTES {
        return Err("QHTML exceeds the 512 KiB source limit".into());
    }
    let mut out = String::from("pub fn render() -> text {\n    var __qhtml_out = text_new(\"\")\n");
    let mut at = 0;
    let mut count = 0;
    while at < source.len() {
        let rest = &source[at..];
        let marker = rest.match_indices("<?").find_map(|(i, _)| {
            if rest[i..].starts_with("<?=") {
                Some((i, 3, true))
            } else if rest[i..].starts_with("<?qore") {
                Some((i, 6, false))
            } else {
                None
            }
        });
        let Some((offset, prefix, expr)) = marker else {
            literal(&mut out, rest);
            break;
        };
        let start = at + offset;
        literal(&mut out, &source[at..start]);
        let body_start = start + prefix;
        let error = |why: &str| {
            let line = source[..start].bytes().filter(|&b| b == b'\n').count() + 1;
            format!("QHTML line {line}: {why}")
        };
        if !expr && !source[body_start..].starts_with(char::is_whitespace) && !source[body_start..].starts_with("?>") {
            return Err(error("expected whitespace after <?qore"));
        }
        let end = close_tag(source.as_bytes(), body_start).ok_or_else(|| error("unclosed block or invalid quoted string"))?;
        let body = source[body_start..end].trim();
        if expr {
            if body.is_empty() {
                return Err(error("expected an expression"));
            }
            // Evaluate once, then HTML-escape the result.
            let name = format!("__qhtml_value_{count}");
            out.push_str(&format!("    let {name} = ({body})\n    __qhtml_out.append(\"{{{name}}}\".html())\n"));
            count += 1;
        } else {
            out.push_str(body);
            out.push('\n');
        }
        at = end + 2;
    }
    out.push_str("    __qhtml_out\n}\n");
    if standalone {
        out.push_str("fn main() { write(render()) }\n");
    }
    Ok(out)
}

pub fn read(path: &Path, standalone: bool) -> Result<String, String> {
    if !enabled() {
        return Err("QHTML is disabled (QORE_QHTML=0)".into());
    }
    if !is_page(path) {
        return Err("expected a .qhtml file".into());
    }
    let fail = |err: std::io::Error| format!("cannot read {}: {err}", path.display());
    let mut source = String::new();
    std::fs::File::open(path).map_err(fail)?.take(MAX_BYTES as u64 + 1).read_to_string(&mut source).map_err(fail)?;
    lower(&source, standalone).map_err(|err| format!("{}: {err}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_and_expression() {
        let page = lower("<style>.a { color: red }</style><?qore let n = 2 ?><b><?= n + 1 ?></b>", true).unwrap();
        assert!(page.contains(".a {{ color: red }}"));
        assert!(page.contains("let __qhtml_value_0 = (n + 1)"));
        assert!(page.contains("\"{__qhtml_value_0}\".html()"));
        assert!(page.contains("fn main()"));
        assert!(!lower("hello", false).unwrap().contains("fn main()"));
    }

    #[test]
    fn delimiters_in_strings_and_comments() {
        let source = "<?qore let x = \"?>\" // ?>\nlet y = \"{text_new(\"?>\")}\" ?><?= x ?>";
        assert!(lower(source, false).is_ok());
        assert!(lower("<?qore let n = 4", true).is_err());
        assert!(lower("<?= ?>", true).is_err());
        assert!(lower(&"a".repeat(MAX_BYTES + 1), true).is_err());
    }
}
