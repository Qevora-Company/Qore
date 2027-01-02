//! `qore fix`: apply the changes that error messages suggest.

use crate::{check, output_temp, publish, Error};
use qore_diag::Span;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

/// Fixing one error can uncover the next.
const MAX_ROUNDS: usize = 100;

pub struct Outcome {
    /// What was changed, in order, as `file:line: message`.
    pub applied: Vec<String>,
    /// Errors that are left.
    pub remaining: Option<Error>,
}

/// Edit the source files of `root` until no suggested change is left.
/// Suggestions that guess, such as a misspelled name, need `guesses`.
pub fn fix(root: &Path, guesses: bool) -> Result<Outcome, Error> {
    if crate::page::is_page(root) {
        return Err(Error::Other("QHTML repairs require original-source mapping; edit the page manually".into()));
    }
    let mut applied = Vec::new();
    let mut seen = HashSet::new();
    for _ in 0..MAX_ROUNDS {
        let (diagnostics, map) = match check(root) {
            Ok(_) => return Ok(Outcome { applied, remaining: None }),
            Err(Error::Source(diagnostics, map)) => (diagnostics, map),
            Err(e) => return Err(e),
        };
        let mut changes: BTreeMap<u32, Vec<(Span, &str)>> = BTreeMap::new();
        for d in &diagnostics {
            let Some(fix) = d.fix.as_ref().filter(|f| f.certain || guesses) else { continue };
            // Two errors often have the same cause, so skip a fix that
            // touches text that this round already changes.
            let clash = |span: &Span| {
                let taken = changes.get(&span.file).into_iter().flatten();
                taken
                    .clone()
                    .any(|(t, _)| (span.start < t.end && t.start < span.end) || (span.start <= t.start && t.start <= span.end) || span == t)
            };
            if fix.edits.iter().any(|(span, _)| clash(span)) {
                continue;
            }
            for (span, text) in &fix.edits {
                changes.entry(span.file).or_default().push((*span, text));
            }
            applied.push(format!("{}: {}", map.location(d.span), fix.message));
        }
        let mut edited = Vec::new();
        for (file, mut edits) in changes {
            let Some(source) = map.file(file) else { continue };
            // A stable sort keeps insertions at the same place in order.
            edits.sort_by_key(|(span, _)| span.start);
            let mut text = String::with_capacity(source.text.len() + 16);
            let mut at = 0;
            for (span, new) in edits {
                text.push_str(&source.text[at..span.start as usize]);
                text.push_str(new);
                at = span.end as usize;
            }
            text.push_str(&source.text[at..]);
            edited.push((source.name.clone(), text));
        }
        // Stop when nothing changes, or when fixes undo each other.
        if edited.is_empty() || !seen.insert(edited.clone()) {
            return Ok(Outcome { applied, remaining: Some(Error::Source(diagnostics, map)) });
        }
        for (name, text) in edited {
            let path = Path::new(&name).canonicalize().map_err(|e| Error::Other(format!("cannot open `{name}`: {e}")))?;
            let write = |e: std::io::Error| Error::Other(format!("cannot write `{name}`: {e}"));
            let permissions = std::fs::metadata(&path).map_err(write)?.permissions();
            let temp = output_temp(&path)?;
            let staged = temp.path().join("source.qore");
            std::fs::write(&staged, text).map_err(write)?;
            std::fs::set_permissions(&staged, permissions).map_err(write)?;
            publish(&staged, &path)?;
        }
    }
    Err(Error::Other("the suggested changes do not settle; fix the remaining errors by hand".into()))
}
