//! Module tree flattening, name lookup and type layout.

use crate::hir::*;
use qore_diag::{Diagnostic, Span};
use qore_syntax::ast;
use std::collections::HashMap;

pub const RESERVED: &[&str] = &[
    "int",
    "float",
    "bool",
    "str",
    "print",
    "write",
    "len",
    "clone",
    "panic",
    "assert",
    "vec",
    "text",
    "vec_new",
    "vec_push",
    "vec_get",
    "vec_set",
    "vec_pop",
    "heap_reserve",
    "heap_clear",
    "heap_capacity",
    "heap_bytes",
    "text_new",
    "text_append",
    "text_append_text",
    "text_eq",
    "_",
];

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SymbolKind {
    Function(usize),
    Struct(usize),
    Enum(usize),
    Const(usize),
    Module,
}

#[derive(Debug, Clone, Copy)]
pub struct Symbol {
    pub kind: SymbolKind,
    pub public: bool,
}

/// An item together with the module that declares it (`""` is the root).
pub struct Decl<'a> {
    pub module: String,
    pub name: String,
    pub item: &'a ast::Item,
}

#[derive(Default)]
pub struct Items<'a> {
    pub symbols: HashMap<String, Symbol>,
    pub functions: Vec<Decl<'a>>,
    pub structs: Vec<Decl<'a>>,
    pub enums: Vec<Decl<'a>>,
    pub consts: Vec<Decl<'a>>,
}

pub fn qualify(module: &str, name: &str) -> String {
    if module.is_empty() {
        name.to_string()
    } else {
        format!("{module}::{name}")
    }
}

/// Is `inner` the module `outer` or one of its descendants?
pub fn within(inner: &str, outer: &str) -> bool {
    outer.is_empty() || inner == outer || inner.strip_prefix(outer).is_some_and(|r| r.starts_with("::"))
}

impl<'a> Items<'a> {
    pub fn collect(&mut self, module: &str, items: &'a [ast::Item], errors: &mut Vec<Diagnostic>) {
        for item in items {
            let short = &item.name.name;
            let name = qualify(module, short);
            if RESERVED.contains(&short.as_str()) {
                errors.push(Diagnostic::new("E0201", item.name.span, format!("`{short}` is a reserved name")));
                continue;
            }
            if self.symbols.contains_key(&name) {
                errors.push(Diagnostic::new("E0202", item.name.span, format!("`{short}` is defined more than once")));
                continue;
            }
            let decl = Decl { module: module.to_string(), name: name.clone(), item };
            let kind = match &item.kind {
                ast::ItemKind::Function(_) => {
                    self.functions.push(decl);
                    SymbolKind::Function(self.functions.len() - 1)
                }
                ast::ItemKind::Struct { .. } => {
                    self.structs.push(decl);
                    SymbolKind::Struct(self.structs.len() - 1)
                }
                ast::ItemKind::Enum { .. } => {
                    self.enums.push(decl);
                    SymbolKind::Enum(self.enums.len() - 1)
                }
                ast::ItemKind::Const { .. } => {
                    self.consts.push(decl);
                    SymbolKind::Const(self.consts.len() - 1)
                }
                ast::ItemKind::Module { items } => {
                    match items {
                        Some(items) => self.collect(&name, items, errors),
                        None => errors.push(Diagnostic::new("E0203", item.name.span, format!("module `{short}` was not loaded"))),
                    }
                    SymbolKind::Module
                }
            };
            self.symbols.insert(name, Symbol { kind, public: item.public || kind == SymbolKind::Module });
        }
    }

    /// Resolve `segments` as seen from `from`: the first segment is looked up in
    /// the current module, then in the root.
    pub fn resolve(&self, from: &str, segments: &[ast::Ident]) -> Result<Option<SymbolKind>, Diagnostic> {
        // An empty first segment is compiler-internal: the specialization pass
        // already resolved and checked access in the original call-site module.
        let absolute = segments.first().is_some_and(|seg| seg.name.is_empty());
        let segments = if absolute { &segments[1..] } else { segments };
        let Some(first) = segments.first() else { return Ok(None) };
        let mut module = if !absolute && self.symbols.contains_key(&qualify(from, &first.name)) { from.to_string() } else { String::new() };
        for (i, seg) in segments.iter().enumerate() {
            let name = qualify(&module, &seg.name);
            let Some(sym) = self.symbols.get(&name) else { return Ok(None) };
            if !absolute && !sym.public && !within(from, &module) {
                return Err(private(seg));
            }
            if i + 1 == segments.len() {
                return Ok(Some(sym.kind));
            }
            if matches!(sym.kind, SymbolKind::Struct(_) | SymbolKind::Enum(_)) && i + 2 == segments.len() {
                let last = &segments[i + 1];
                let Some(method) = self.symbols.get(&qualify(&name, &last.name)) else { return Ok(None) };
                if !absolute && !method.public && !within(from, &module) {
                    return Err(private(last));
                }
                return Ok(Some(method.kind));
            }
            if sym.kind != SymbolKind::Module {
                return Ok(None);
            }
            module = name;
        }
        Ok(None)
    }
}

pub fn private(name: &ast::Ident) -> Diagnostic {
    Diagnostic::new("E0204", name.span, format!("`{}` is private", name.name)).with_note("mark it `pub` to use it from another module")
}

/// Every method must belong to a type of its own module.
pub fn check_methods(items: &Items, errors: &mut Vec<Diagnostic>) {
    for decl in &items.functions {
        let Some((ty, method)) = decl.item.name.name.split_once("::") else { continue };
        let ast::ItemKind::Function(f) = &decl.item.kind else { continue };
        let span = decl.item.name.span;
        let owner = items.symbols.get(&qualify(&decl.module, ty)).map(|s| s.kind);
        let params = match owner {
            Some(SymbolKind::Struct(id)) => match &items.structs[id].item.kind {
                ast::ItemKind::Struct { type_params, .. } => type_params,
                _ => continue,
            },
            Some(SymbolKind::Enum(id)) => match &items.enums[id].item.kind {
                ast::ItemKind::Enum { type_params, variants } => {
                    if variants.iter().any(|v| v.name.name == method) {
                        errors.push(Diagnostic::new("E0202", span, format!("`{ty}` already has a variant named `{method}`")));
                    }
                    type_params
                }
                _ => continue,
            },
            _ => {
                let m = format!("`impl {ty}` needs a struct or enum named `{ty}` in the same module");
                errors.push(Diagnostic::new("E0211", span, m));
                continue;
            }
        };
        if f.type_params.len() < params.len() {
            let names: Vec<_> = params.iter().map(|p| p.name.as_str()).collect();
            errors.push(Diagnostic::new("E0250", span, format!("`{ty}` is generic; write `impl {ty}[{}]`", names.join(", "))));
        }
    }
}

/// Compute offsets and sizes of all structs and enums, rejecting recursive or
/// oversized types.
pub fn layout(structs: &mut [StructDef], enums: &mut [EnumDef], spans: &[(Type, Span)], errors: &mut Vec<Diagnostic>) {
    struct Layout<'x> {
        structs: &'x mut [StructDef],
        enums: &'x mut [EnumDef],
        /// 0 = not started, 1 = in progress, 2 = done
        state: HashMap<(bool, usize), u8>,
    }
    impl Layout<'_> {
        fn words(&mut self, ty: &Type, depth: u32) -> Result<u32, &'static str> {
            if depth > 200 {
                return Err("type is nested too deeply");
            }
            let n = match ty {
                Type::Int | Type::Float | Type::Bool | Type::Str | Type::Vec(_) | Type::Text | Type::Task(_) => 1,
                Type::Fn(..) => 1 + CAPTURE_WORDS,
                Type::Unit | Type::Never | Type::Error => 0,
                Type::Array(e, n) => self.words(e, depth + 1)?.saturating_mul(*n),
                Type::Struct(id) => self.named((false, *id), depth)?,
                Type::Enum(id) => self.named((true, *id), depth)?,
            };
            if n > MAX_TYPE_WORDS {
                return Err("type is larger than 512 KiB");
            }
            Ok(n)
        }

        fn named(&mut self, key: (bool, usize), depth: u32) -> Result<u32, &'static str> {
            let (is_enum, id) = key;
            match self.state.get(&key) {
                Some(1) => return Err("recursive type has infinite size"),
                Some(2) => return Ok(if is_enum { self.enums[id].words } else { self.structs[id].words }),
                _ => {}
            }
            self.state.insert(key, 1);
            let total = if is_enum {
                let mut max = 0;
                for v in 0..self.enums[id].variants.len() {
                    let mut offset = 1;
                    for f in 0..self.enums[id].variants[v].fields.len() {
                        let ty = self.enums[id].variants[v].fields[f].0.clone();
                        self.enums[id].variants[v].fields[f].1 = offset;
                        offset += self.words(&ty, depth + 1)?;
                        if offset > MAX_TYPE_WORDS {
                            return Err("type is larger than 512 KiB");
                        }
                    }
                    max = max.max(offset);
                }
                self.enums[id].words = max.max(1);
                max.max(1)
            } else {
                let mut offset = 0;
                for f in 0..self.structs[id].fields.len() {
                    let ty = self.structs[id].fields[f].ty.clone();
                    self.structs[id].fields[f].offset = offset;
                    offset += self.words(&ty, depth + 1)?;
                    if offset > MAX_TYPE_WORDS {
                        return Err("type is larger than 512 KiB");
                    }
                }
                self.structs[id].words = offset;
                offset
            };
            self.state.insert(key, 2);
            Ok(total)
        }
    }
    let mut l = Layout { structs, enums, state: HashMap::new() };
    for (ty, span) in spans {
        if let Err(message) = l.words(ty, 0) {
            errors.push(Diagnostic::new("E0205", *span, message));
            // Sizes are unreliable after this; one error is enough.
            return;
        }
    }
}
