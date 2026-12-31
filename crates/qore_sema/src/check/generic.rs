//! Working out type arguments that a program leaves out.
//!
//! Generic items are copied for each set of type arguments before checking.
//! When a use does not write its arguments, they are derived here from the
//! types of its values and recorded; the program is then expanded with them
//! and checked again, so inferred code passes exactly the same checks.

use super::*;
use crate::specialize::{absolute, generic};
use qore_syntax::ast::{ItemKind, TypeExpr};

type Bindings = HashMap<String, Type>;

fn without_borrow(t: &TypeExpr) -> &TypeExpr {
    match t {
        TypeExpr::Ref { inner, .. } => inner,
        _ => t,
    }
}

/// How a parameter of this type is passed, as in `Type::Fn`.
pub(super) fn by_reference(t: &TypeExpr) -> Option<bool> {
    match t {
        TypeExpr::Ref { mutable, .. } => Some(*mutable),
        _ => None,
    }
}

fn param_names(params: &[ast::Ident]) -> Vec<String> {
    params.iter().map(|p| p.name.clone()).collect()
}

impl<'a> Checker<'a> {
    pub(super) fn generic_types(&mut self, instances: &HashMap<String, Instance>) {
        let structs = self.program.structs.iter().enumerate().map(|(id, d)| (Type::Struct(id), d.name.clone()));
        let enums = self.program.enums.iter().enumerate().map(|(id, d)| (Type::Enum(id), d.name.clone()));
        for (ty, name) in structs.chain(enums).collect::<Vec<_>>() {
            if let Some(instance) = instances.get(&name) {
                let args = instance.args.iter().map(|t| self.resolve_type("", t)).collect();
                self.instances.push((ty, instance.template.clone(), args));
            }
        }
    }

    /// The generic type that `ty` was made from, and its type arguments.
    pub(super) fn instance(&self, ty: &Type) -> Option<(&String, &Vec<Type>)> {
        self.instances.iter().find(|(t, ..)| t == ty).map(|(_, name, args)| (name, args))
    }

    /// Names of the type parameters of the type at `p`, if it is generic.
    pub(super) fn type_params(&self, module: &str, p: &ast::Path) -> Option<Vec<String>> {
        let item = match self.templates.resolve(module, &p.segments).ok()?? {
            SymbolKind::Struct(id) => self.templates.structs[id].item,
            SymbolKind::Enum(id) => self.templates.enums[id].item,
            _ => return None,
        };
        match &item.kind {
            ItemKind::Struct { type_params, .. } | ItemKind::Enum { type_params, .. } if !type_params.is_empty() => {
                Some(param_names(type_params))
            }
            _ => None,
        }
    }

    pub(super) fn generic_function(&self, p: &ast::Path) -> Result<Option<usize>, Diagnostic> {
        Ok(match self.templates.resolve(&self.module, &p.segments)? {
            Some(SymbolKind::Function(id)) if generic(self.templates.functions[id].item) => Some(id),
            _ => None,
        })
    }

    pub(super) fn generic_struct(&self, p: &ast::Path) -> Option<usize> {
        match self.templates.resolve(&self.module, &p.segments).ok()?? {
            SymbolKind::Struct(id) if generic(self.templates.structs[id].item) => Some(id),
            _ => None,
        }
    }

    /// The generic enum that `p` names a variant of.
    pub(super) fn generic_enum(&self, p: &ast::Path) -> Option<usize> {
        match self.templates.resolve(&self.module, p.segments.split_last()?.1).ok()?? {
            SymbolKind::Enum(id) if generic(self.templates.enums[id].item) => Some(id),
            _ => None,
        }
    }

    /// Match a declared type against the type of a value, binding type
    /// parameters. Fails with the parameter that would need two types.
    fn unify(&self, module: &str, names: &[String], declared: &TypeExpr, actual: &Type, bound: &mut Bindings) -> Result<(), String> {
        if matches!(actual, Type::Error | Type::Never | Type::Unit) {
            return Ok(());
        }
        match (declared, actual) {
            (TypeExpr::Path(p), _) if p.segments.len() == 1 && names.contains(&p.segments[0].name) => {
                let name = &p.segments[0].name;
                match bound.get(name) {
                    Some(t) if t != actual => Err(format!("`{name}` cannot be both `{}` and `{}`", self.name(t), self.name(actual))),
                    _ => {
                        bound.insert(name.clone(), actual.clone());
                        Ok(())
                    }
                }
            }
            (TypeExpr::Ref { inner, .. }, _) => self.unify(module, names, inner, actual, bound),
            (TypeExpr::Vec { elem, .. }, Type::Vec(t))
            | (TypeExpr::Task { elem, .. }, Type::Task(t))
            | (TypeExpr::Array { elem, .. }, Type::Array(t, _)) => self.unify(module, names, elem, t, bound),
            (TypeExpr::Fn { params, ret, .. }, Type::Fn(f)) => {
                for (declared, (actual, _)) in params.iter().zip(&f.params) {
                    self.unify(module, names, declared, actual, bound)?;
                }
                ret.as_ref().map_or(Ok(()), |t| self.unify(module, names, t, &f.ret, bound))
            }
            (TypeExpr::Apply { path, args, .. }, _) => {
                let Some((template, types)) = self.instance(actual) else { return Ok(()) };
                if self.template_name(module, path).as_ref() == Some(template) {
                    for (declared, actual) in args.iter().zip(types) {
                        self.unify(module, names, declared, actual, bound)?;
                    }
                }
                Ok(())
            }
            // A plain mismatch is reported when the call itself is checked.
            _ => Ok(()),
        }
    }

    fn template_name(&self, module: &str, path: &ast::Path) -> Option<String> {
        match self.templates.resolve(module, &path.segments).ok()?? {
            SymbolKind::Struct(id) => Some(self.templates.structs[id].name.clone()),
            SymbolKind::Enum(id) => Some(self.templates.enums[id].name.clone()),
            _ => None,
        }
    }

    /// The type that `declared` stands for, if its parameters are bound and
    /// it has been generated already.
    fn bind(&mut self, module: &str, names: &[String], declared: &TypeExpr, bound: &Bindings) -> Option<Type> {
        match declared {
            TypeExpr::Path(p) if p.segments.len() == 1 && names.contains(&p.segments[0].name) => bound.get(&p.segments[0].name).cloned(),
            TypeExpr::Ref { inner, .. } => self.bind(module, names, inner, bound),
            TypeExpr::Vec { elem, .. } => Some(Type::Vec(Box::new(self.bind(module, names, elem, bound)?))),
            TypeExpr::Task { elem, .. } => Some(Type::Task(Box::new(self.bind(module, names, elem, bound)?))),
            TypeExpr::Fn { params, ret, .. } => {
                let params = params.iter().map(|t| Some((self.bind(module, names, t, bound)?, by_reference(t)))).collect::<Option<_>>()?;
                let ret = match ret {
                    Some(t) => self.bind(module, names, t, bound)?,
                    None => Type::Unit,
                };
                Some(Type::function(params, ret))
            }
            TypeExpr::Array { elem, len, .. } => {
                let elem = self.bind(module, names, elem, bound)?;
                match self.consts.eval(&self.items, module, len) {
                    Ok(Value::Int(n)) => Some(Type::Array(Box::new(elem), u32::try_from(n).ok()?)),
                    _ => None,
                }
            }
            TypeExpr::Apply { path, args, .. } => {
                let args = args.iter().map(|t| self.bind(module, names, t, bound)).collect::<Option<Vec<_>>>()?;
                let name = self.template_name(module, path)?;
                self.instances.iter().find(|(_, n, a)| *n == name && *a == args).map(|(t, ..)| t.clone())
            }
            TypeExpr::Path(_) => {
                let errors = self.errors.len();
                let ty = self.resolve_type(module, declared);
                self.errors.truncate(errors);
                (ty != Type::Error).then_some(ty)
            }
        }
    }

    /// `ty` in a form that can be expanded again from the original program.
    fn written(&self, ty: &Type, span: Span) -> TypeExpr {
        let plain = |name: &str| {
            let name = ast::Ident { name: name.to_string(), span };
            TypeExpr::Path(ast::Path { segments: vec![name], span })
        };
        if let Some((template, args)) = self.instance(ty) {
            let (module, name) = template.rsplit_once("::").unwrap_or(("", template));
            let args = args.iter().map(|t| self.written(t, span)).collect();
            return TypeExpr::Apply { path: absolute(module, name, span), args, span };
        }
        let named = |d: &items::Decl| TypeExpr::Path(absolute(&d.module, &d.item.name.name, span));
        match ty {
            Type::Struct(id) => named(&self.items.structs[*id]),
            Type::Enum(id) => named(&self.items.enums[*id]),
            Type::Vec(t) => TypeExpr::Vec { elem: Box::new(self.written(t, span)), span },
            Type::Task(t) => TypeExpr::Task { elem: Box::new(self.written(t, span)), span },
            Type::Fn(f) => TypeExpr::Fn {
                params: f
                    .params
                    .iter()
                    .map(|(t, by)| {
                        let ty = self.written(t, span);
                        match by {
                            Some(mutable) => TypeExpr::Ref { mutable: *mutable, inner: Box::new(ty), span },
                            None => ty,
                        }
                    })
                    .collect(),
                ret: (f.ret != Type::Unit).then(|| Box::new(self.written(&f.ret, span))),
                span,
            },
            Type::Array(t, n) => {
                let len = Box::new(ast::Expr { kind: ast::ExprKind::Int(u64::from(*n)), span });
                TypeExpr::Array { elem: Box::new(self.written(t, span)), len, span }
            }
            other => plain(&self.name(other)),
        }
    }

    /// Record the type arguments of a use at `key`, or explain which are
    /// unknown. `errors` counts the errors from before its values were checked.
    fn settle(&mut self, names: &[String], bound: &Bindings, key: Span, uncertain: bool, example: &str) -> bool {
        let missing: Vec<_> = names.iter().filter(|n| !bound.contains_key(*n)).map(|n| format!("`{n}`")).collect();
        if missing.is_empty() {
            let args = names.iter().map(|n| self.written(&bound[n], key)).collect();
            self.requests.insert((self.function.clone(), key), args);
            return true;
        }
        // An unknown value type means an error, or a request, came before.
        if !uncertain {
            let d = Diagnostic::new("E0250", key, format!("cannot work out {} from this use", missing.join(" and ")));
            self.errors.push(d.with_note(format!("write the types: `{example}`")));
        }
        false
    }

    /// Bind type parameters from values. True if some value has no known type.
    fn infer_from<'e>(
        &mut self,
        module: &str,
        names: &[String],
        values: impl Iterator<Item = (&'e TypeExpr, &'e ast::Expr)>,
        bound: &mut Bindings,
    ) -> bool {
        let mut uncertain = false;
        for (declared, value) in values {
            let want = self.bind(module, names, declared, bound);
            let value = match &value.kind {
                ast::ExprKind::Borrow { expr, .. } => expr,
                _ => value,
            };
            let ty = match (&value.kind, declared) {
                // What is known already says what the closure takes.
                (ast::ExprKind::Closure(c), TypeExpr::Fn { params, ret, .. }) if want.is_none() => {
                    let hints: Vec<_> = params.iter().map(|t| (self.bind(module, names, t, bound), by_reference(t))).collect();
                    let ret = match ret {
                        Some(t) => self.bind(module, names, t, bound),
                        None => Some(Type::Unit),
                    };
                    self.closure(c, &hints, ret.as_ref(), value.span).ty
                }
                _ => self.expr(value, want.as_ref()).ty,
            };
            uncertain |= ty == Type::Error;
            if let Err(m) = self.unify(module, names, declared, &ty, bound) {
                self.error("E0250", value.span, m);
                uncertain = true;
            }
        }
        uncertain
    }

    fn infer_from_expected(&self, module: &str, names: &[String], declared: &TypeExpr, expected: Option<&Type>, bound: &mut Bindings) {
        if let Some(expected) = expected {
            let mut trial = bound.clone();
            if self.unify(module, names, declared, expected, &mut trial).is_ok() {
                *bound = trial;
            }
        }
    }

    /// Call the generic function `id`. `given` are its first type arguments.
    /// `at` is the name used and the whole call.
    pub(super) fn infer_call(
        &mut self,
        id: usize,
        given: Vec<Type>,
        receiver: Option<Expr>,
        args: &[ast::Expr],
        expected: Option<&Type>,
        at: (Span, Span),
    ) -> Expr {
        let (key, span) = at;
        let templates = self.templates;
        let decl = &templates.functions[id];
        let ItemKind::Function(f) = &decl.item.kind else { unreachable!("function table holds functions") };
        let names = param_names(&f.type_params);
        let short = &decl.item.name.name;
        let implied = usize::from(receiver.is_some());
        if f.params.len() != args.len() + implied {
            let m = format!("`{short}` takes {} argument(s), found {}", f.params.len() - implied, args.len());
            return self.error("E0229", span, m);
        }
        if given.len() > names.len() {
            return self.error("E0250", key, format!("`{short}` has {} type parameter(s)", names.len()));
        }
        let mut bound: Bindings = names.iter().cloned().zip(given).filter(|(_, t)| *t != Type::Error).collect();
        let mut uncertain = false;
        if let (Some(receiver), Some(p)) = (&receiver, f.params.first()) {
            uncertain |= self.unify(&decl.module, &names, &p.ty, &receiver.ty, &mut bound).is_err();
        }
        let values = f.params[implied..].iter().map(|p| &p.ty).zip(args);
        uncertain |= self.infer_from(&decl.module, &names, values, &mut bound);
        if let Some(ret) = &f.ret {
            self.infer_from_expected(&decl.module, &names, ret, expected, &mut bound);
        }
        let example = format!("{short}::[{}](..)", names.join(", "));
        let settled = self.settle(&names, &bound, key, uncertain, &example);
        if let (true, Some(_)) = (settled, &receiver) {
            // The receiver chose the method, so the expansion needs its name.
            let method = TypeExpr::Path(absolute(&decl.module, short, key));
            self.requests.entry((self.function.clone(), key)).or_default().push(method);
        }
        let ty = match &f.ret {
            None => Type::Unit,
            Some(ret) => self.bind(&decl.module, &names, without_borrow(ret), &bound).unwrap_or(Type::Error),
        };
        Expr { ty, span, kind: ExprKind::Unit }
    }

    /// `Option::Some(1)`. Reached only if the expected type does not already
    /// say which instance is meant.
    pub(super) fn infer_variant(&mut self, id: usize, p: &ast::Path, args: &[ast::Expr], expected: Option<&Type>, span: Span) -> Expr {
        let templates = self.templates;
        let decl = &templates.enums[id];
        let ItemKind::Enum { type_params, variants } = &decl.item.kind else { unreachable!("enum table holds enums") };
        let names = param_names(type_params);
        let last = p.segments.last().map_or("", |s| s.name.as_str());
        let Some(variant) = variants.iter().find(|v| v.name.name == last) else {
            let d = Diagnostic::new("E0228", p.span, format!("`{}` has no variant `{last}`", decl.name));
            let at = p.segments.last().map_or(p.span, |s| s.span);
            return self.report(d.did_you_mean(at, closest(last, variants.iter().map(|v| v.name.name.as_str()))));
        };
        if variant.fields.len() != args.len() {
            let m = format!("`{}` takes {} value(s), found {}", p.text(), variant.fields.len(), args.len());
            return self.error("E0229", span, m);
        }
        let mut bound = Bindings::new();
        let uncertain = self.infer_from(&decl.module, &names, variant.fields.iter().zip(args), &mut bound);
        self.instance_of(&decl.name, &names, &bound, p.span, uncertain, &format!("::{last}"), expected, span)
    }

    pub(super) fn infer_struct(
        &mut self,
        id: usize,
        p: &ast::Path,
        fields: &[(ast::Ident, ast::Expr)],
        expected: Option<&Type>,
        span: Span,
    ) -> Result<usize, Expr> {
        let templates = self.templates;
        let decl = &templates.structs[id];
        if let Some(Type::Struct(instance)) = expected.filter(|t| self.instance(t).is_some_and(|(name, _)| *name == decl.name)) {
            return Ok(*instance);
        }
        let ItemKind::Struct { type_params, fields: declared } = &decl.item.kind else { unreachable!("struct table holds structs") };
        let names = param_names(type_params);
        for (name, _) in fields {
            if !declared.iter().any(|f| f.name.name == name.name) {
                self.unknown_field(p, name, fields, declared.iter().map(|f| f.name.name.as_str()));
                return Err(Expr { ty: Type::Error, span, kind: ExprKind::Unit });
            }
        }
        let mut bound = Bindings::new();
        let values = fields.iter().filter_map(|(name, value)| Some((&declared.iter().find(|f| f.name.name == name.name)?.ty, value)));
        let uncertain = self.infer_from(&decl.module, &names, values, &mut bound);
        Err(self.instance_of(&decl.name, &names, &bound, p.span, uncertain, "", expected, span))
    }

    #[allow(clippy::too_many_arguments)]
    fn instance_of(
        &mut self,
        template: &str,
        names: &[String],
        bound: &Bindings,
        key: Span,
        uncertain: bool,
        suffix: &str,
        expected: Option<&Type>,
        span: Span,
    ) -> Expr {
        let short = template.rsplit("::").next().unwrap_or(template);
        let uncertain = uncertain || expected == Some(&Type::Error);
        self.settle(names, bound, key, uncertain, &format!("{short}::[{}]{suffix}", names.join(", ")));
        let args: Option<Vec<_>> = names.iter().map(|n| bound.get(n).cloned()).collect();
        let known = self.instances.iter().find(|(_, n, a)| n == template && Some(a) == args.as_ref());
        Expr { ty: known.map_or(Type::Error, |(t, ..)| t.clone()), span, kind: ExprKind::Unit }
    }
}
