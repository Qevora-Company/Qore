//! Deterministic mutation fuzzing: no input may panic the compiler, and any
//! input that type-checks must also generate code.

use qore_codegen::{Backend, CraneliftBackend};

const SEEDS: &[&str] = &[
    include_str!("programs/tour.qore"),
    include_str!("programs/semantics.qore"),
    include_str!("programs/modules.qore"),
    include_str!("programs/generics.qore"),
    include_str!("programs/heap.qore"),
    include_str!("programs/heap_transfer.qore"),
    include_str!("programs/generic_types.qore"),
    include_str!("programs/methods.qore"),
    include_str!("programs/lists.qore"),
    include_str!("programs/text_values.qore"),
    include_str!("programs/inference.qore"),
    include_str!("../../../examples/video/tour.qore"),
];

const FRAGMENTS: &[&str] = &[
    "(",
    ")",
    "{",
    "}",
    "[",
    "]",
    ",",
    ";",
    "\n",
    ":",
    "::",
    ".",
    "&",
    "&mut ",
    "?",
    "=",
    "=>",
    "->",
    "+",
    "-",
    "*",
    "/",
    "..",
    "..=",
    "\"",
    "0",
    "9223372036854775808",
    "1.5",
    "x",
    "main",
    "n",
    "xs",
    "p",
    " fn ",
    "::[int]",
    "[T]",
    " let ",
    " var ",
    " if ",
    " else ",
    " match ",
    " while ",
    " for ",
    " in ",
    "impl ",
    "self",
    "Self",
    "\"{x}\"",
    ".len()",
    ".push(",
    ".clone()",
    ": vec[int] = []",
    "T",
    " loop ",
    " return ",
    " break ",
    " struct ",
    " enum ",
    " mod ",
    "print",
    "clone",
    "panic(\"x\")",
    "int",
    "str",
    "Point",
    "Shape::Empty",
    "_",
    "é",
    "//",
];

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n.max(1) as u64) as usize
    }
}

fn boundary(s: &str, mut i: usize) -> usize {
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn mutate(rng: &mut Rng, source: &str) -> String {
    let mut s = source.to_string();
    for _ in 0..=rng.below(4) {
        let at = boundary(&s, rng.below(s.len() + 1));
        match rng.below(4) {
            0 => s.insert_str(at, FRAGMENTS[rng.below(FRAGMENTS.len())]),
            1 => {
                let end = boundary(&s, (at + rng.below(30)).min(s.len()));
                s.replace_range(at..end.max(at), "");
            }
            2 => {
                // Delete or duplicate whole lines, which often stays well formed.
                let mut lines: Vec<&str> = s.lines().collect();
                if !lines.is_empty() {
                    let i = rng.below(lines.len());
                    if rng.below(2) == 0 {
                        lines.remove(i);
                    } else {
                        let line = lines[rng.below(lines.len())];
                        lines.insert(i, line);
                    }
                }
                s = lines.join("\n");
            }
            _ => {
                let start = boundary(&s, rng.below(s.len() + 1));
                let end = boundary(&s, (start + rng.below(60)).min(s.len()));
                let piece = s[start..end.max(start)].to_string();
                let at = boundary(&s, at.min(s.len()));
                s.insert_str(at, &piece);
            }
        }
    }
    s
}

#[test]
fn mutated_programs_never_crash_the_compiler() {
    let iterations: u32 = std::env::var("QORE_FUZZ_ITERATIONS").ok().and_then(|v| v.parse().ok()).unwrap_or(4000);
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut compiled = 0;
    for i in 0..iterations {
        let source = mutate(&mut rng, SEEDS[i as usize % SEEDS.len()]);
        let result = std::panic::catch_unwind(|| match qorec::check_source("fuzz.qore", &source) {
            Ok((program, map)) => {
                let graph = qorec::semantic::Graph::from_program(&program, &map);
                assert_eq!(graph.functions.len(), program.functions.len());
                assert!(graph.functions.iter().all(|f| f.calls.iter().all(|&id| id < graph.functions.len())));
                let ir = qore_ir::lower(&program, &map);
                CraneliftBackend.emit_object(&ir).expect("checked program must compile");
                qore_codegen::c::emit(&ir).expect("checked program must translate to C");
                true
            }
            Err(e) => {
                if let qorec::Error::Source(diagnostics, map) = e {
                    diagnostics.iter().for_each(|d| drop(d.render(&map)));
                }
                false
            }
        });
        match result {
            Ok(ok) => compiled += u32::from(ok),
            Err(_) => panic!("compiler panicked on iteration {i}:\n{source}"),
        }
    }
    assert!(compiled > 0);
}
