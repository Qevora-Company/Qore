//! Ownership checking: no use after move, and no aliasing of a mutable borrow.
//!
//! References exist only as parameters, so a borrow lasts exactly as long as
//! one call. That makes these two checks sufficient; there are no lifetimes.

use crate::check::root_local;
use crate::hir::*;
use qore_diag::{Diagnostic, Span};
use qore_syntax::ast::BinOp;
use std::collections::{HashMap, HashSet};

/// A local and the offsets that lead to one of its fields.
type Path = (usize, Vec<u32>);

/// What may have been moved. `None` means the point is unreachable.
type State = Option<HashSet<Path>>;

/// The path to `e`, up to the first element, and whether that is all of it.
fn path_of(e: &Expr) -> Option<(Path, bool)> {
    match &e.kind {
        ExprKind::Local(id) => Some(((*id, Vec::new()), true)),
        ExprKind::Field(base, offset) => {
            let (mut path, whole) = path_of(base)?;
            if whole {
                path.1.push(*offset);
            }
            Some((path, whole))
        }
        ExprKind::Index(base, _) => path_of(base).map(|(path, _)| (path, false)),
        _ => None,
    }
}

fn join(a: State, b: State) -> State {
    match (a, b) {
        (Some(mut a), Some(b)) => {
            a.extend(b);
            Some(a)
        }
        (a, None) => a,
        (None, b) => b,
    }
}

#[derive(Default)]
struct LoopExits {
    breaks: State,
    continues: State,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Projection {
    Field(u32),
    Index(i64),
    Unknown,
}

#[derive(Clone)]
struct Place {
    root: usize,
    path: Vec<Projection>,
}

impl Place {
    fn fields((root, path): &Path) -> Self {
        Self { root: *root, path: path.iter().map(|&f| Projection::Field(f)).collect() }
    }

    fn of(e: &Expr) -> Option<Self> {
        match &e.kind {
            ExprKind::Local(root) => Some(Self { root: *root, path: Vec::new() }),
            ExprKind::Field(base, offset) => {
                let mut place = Self::of(base)?;
                place.path.push(Projection::Field(*offset));
                Some(place)
            }
            ExprKind::Index(base, index) => {
                let mut place = Self::of(base)?;
                let projection = match (&base.ty, &index.kind) {
                    (Type::Array(_, n), ExprKind::Int(i)) if *i >= 0 && *i < i64::from(*n) => Projection::Index(*i),
                    (Type::Vec(_), ExprKind::Int(i)) if *i >= 0 => Projection::Index(*i),
                    _ => Projection::Unknown,
                };
                place.path.push(projection);
                Some(place)
            }
            _ => None,
        }
    }

    // Only an unequal, statically known projection at the same level proves
    // disjointness. Dynamic indices and whole-place/prefix borrows overlap.
    fn overlaps(&self, other: &Self) -> bool {
        if self.root != other.root {
            return false;
        }
        for (a, b) in self.path.iter().zip(&other.path) {
            match (a, b) {
                (Projection::Field(a), Projection::Field(b)) if a != b => return false,
                (Projection::Index(a), Projection::Index(b)) if a != b => return false,
                (a, b) if a == b && *a != Projection::Unknown => {}
                _ => return true,
            }
        }
        true
    }
}

struct Checker<'a> {
    program: &'a Program,
    function: &'a Function,
    state: State,
    loops: Vec<LoopExits>,
    errors: Vec<Diagnostic>,
    /// One set per argument being evaluated: what it moves.
    moved_in_args: Vec<HashSet<Path>>,
    active: Vec<(Place, bool)>,
    /// Lists that must stay as they are: those being looped over, and those
    /// holding an element whose own index is still being computed.
    frozen: Vec<Place>,
    moved_at: HashMap<Path, Span>,
}

/// Is `e` inside an element of a vector, whose address dies if it grows?
fn in_vector(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Index(base, _) => matches!(base.ty, Type::Vec(_)) || in_vector(base),
        ExprKind::Field(base, _) => in_vector(base),
        _ => false,
    }
}

pub fn check(program: &Program) -> Vec<Diagnostic> {
    let mut errors = Vec::new();
    for function in &program.functions {
        let mut c = Checker {
            program,
            function,
            state: Some(HashSet::new()),
            loops: Vec::new(),
            errors: Vec::new(),
            moved_in_args: Vec::new(),
            active: Vec::new(),
            frozen: Vec::new(),
            moved_at: HashMap::new(),
        };
        c.block(&function.body);
        errors.append(&mut c.errors);
    }
    errors
}

impl Checker<'_> {
    fn used(&mut self, path: &Path, span: Span) {
        let overlaps = |p: &&Path| p.0 == path.0 && p.1.iter().zip(&path.1).all(|(a, b)| a == b);
        // The same one in every run.
        if let Some(moved) = self.state.as_ref().and_then(|s| s.iter().filter(overlaps).min()) {
            let name = &self.function.locals[path.0].name;
            let what = if moved.1.is_empty() { "use of moved value" } else { "use of a moved part of" };
            let mut d = Diagnostic::new("E0302", span, format!("{what} `{name}`"));
            if let Some(&at) = self.moved_at.get(moved) {
                let (before, after) = (Span { end: at.start, ..at }, Span { start: at.end, ..at });
                let message = if at == span { "moved here, in an earlier pass of the loop" } else { "moved here" };
                d = d.with_related(at, message).with_fix("copy it with `clone`", vec![(before, "clone(".into()), (after, ")".into())]);
            }
            self.errors.push(d);
        }
    }

    /// Whether exactly this was moved.
    fn is_moved(&self, path: &Path) -> bool {
        self.state.as_ref().is_some_and(|s| s.contains(path))
    }

    fn init(&mut self, id: usize) {
        self.init_path(&(id, Vec::new()));
    }

    fn init_path(&mut self, path: &Path) {
        if let Some(s) = &mut self.state {
            s.retain(|p| p.0 != path.0 || !p.1.starts_with(&path.1));
        }
    }

    fn moved(&mut self, path: Path, span: Span) {
        self.used(&path, span);
        let place = Place::fields(&path);
        if self.frozen.iter().any(|p| p.overlaps(&place)) {
            let name = &self.function.locals[path.0].name;
            self.errors.push(Diagnostic::new("E0303", span, format!("cannot move `{name}` while it is being read")));
        }
        self.moved_at.insert(path.clone(), span);
        for set in &mut self.moved_in_args {
            set.insert(path.clone());
        }
        if let Some(s) = &mut self.state {
            s.insert(path);
        }
    }

    fn block(&mut self, b: &Block) {
        for s in &b.stmts {
            self.stmt(s);
        }
        if let Some(t) = &b.tail {
            self.expr(t);
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Let(id, init) => {
                self.expr(init);
                self.init(*id);
            }
            Stmt::Assign { target, op, value } => {
                self.expr(value);
                self.access(target, true);
                match (&target.kind, op) {
                    (ExprKind::Local(id), None) => self.init(*id),
                    (ExprKind::Field(base, _), None) if path_of(target).is_some_and(|p| p.1) => {
                        // What is left of a struct can be made whole again.
                        // An empty struct shares its offset with the next field.
                        if let Some((path, _)) = path_of(target).filter(|_| self.program.words(&target.ty) > 0) {
                            self.init_path(&path);
                        }
                        if let Some((mut path, _)) = path_of(base) {
                            while !path.1.is_empty() || self.is_moved(&path) {
                                if self.is_moved(&path) {
                                    self.used(&path, target.span);
                                    break;
                                }
                                path.1.pop();
                            }
                        }
                    }
                    _ => self.expr(target),
                }
            }
            Stmt::Expr(e) => self.expr(e),
            Stmt::While { cond, body } => self.repeat(Some(cond), &[], body),
            Stmt::For { var, start, end, body, each, .. } => {
                self.expr(start);
                self.expr(end);
                match each {
                    Some((item, element)) => {
                        let list = match &element.kind {
                            ExprKind::Index(list, _) => Place::of(list),
                            _ => None,
                        };
                        let depth = self.frozen.len();
                        self.frozen.extend(list);
                        self.repeat(None, &[*var, *item], body);
                        self.frozen.truncate(depth);
                    }
                    None => self.repeat(None, &[*var], body),
                }
            }
            Stmt::Loop(body) => {
                let entry = self.state.clone();
                let exits = self.fixpoint(entry, None, &[], body);
                self.state = exits;
            }
            Stmt::Break => {
                let s = self.state.take();
                if let Some(l) = self.loops.last_mut() {
                    l.breaks = join(l.breaks.take(), s);
                }
            }
            Stmt::Continue => {
                let s = self.state.take();
                if let Some(l) = self.loops.last_mut() {
                    l.continues = join(l.continues.take(), s);
                }
            }
            Stmt::Return(v) => {
                if let Some(v) = v {
                    self.expr(v);
                }
                self.state = None;
            }
        }
    }

    /// `while` and `for`, which may also exit at the head.
    fn repeat(&mut self, cond: Option<&Expr>, vars: &[usize], body: &Block) {
        let entry = self.state.clone();
        let exits = self.fixpoint(entry, cond, vars, body);
        self.state = exits;
    }

    /// Iterate until the state at the loop head stops growing, and return the
    /// state after the loop. `cond` and `vars` are empty for a plain `loop`.
    fn fixpoint(&mut self, mut head: State, cond: Option<&Expr>, vars: &[usize], body: &Block) -> State {
        loop {
            self.state = head.clone();
            if let Some(c) = cond {
                self.expr(c);
            }
            let at_exit = if cond.is_some() || !vars.is_empty() { self.state.clone() } else { None };
            for &v in vars {
                self.init(v);
            }
            self.loops.push(LoopExits::default());
            self.block(body);
            let exits = self.loops.pop().unwrap_or_default();
            let back = join(self.state.take(), exits.continues);
            let next = join(head.clone(), back);
            if next == head {
                return join(at_exit, exits.breaks);
            }
            head = next;
        }
    }

    fn expr(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Unit | ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) => {}
            ExprKind::Local(id) => self.used(&(*id, Vec::new()), e.span),
            ExprKind::Field(..) if path_of(e).is_some_and(|p| p.1) => {
                if let Some((path, _)) = path_of(e) {
                    self.used(&path, e.span);
                }
            }
            ExprKind::Take(place) => match path_of(place) {
                Some((path, true)) => self.moved(path, e.span),
                _ => self.expr(place),
            },
            ExprKind::Move(id) => {
                self.moved((*id, Vec::new()), e.span);
            }
            ExprKind::Field(base, _) => self.expr(base),
            ExprKind::Index(base, index) => {
                self.expr(base);
                let depth = self.frozen.len();
                if in_vector(base) {
                    self.frozen.extend(Place::of(base));
                }
                self.expr(index);
                self.frozen.truncate(depth);
            }
            ExprKind::StructLit(fields) | ExprKind::Variant(_, fields) => fields.iter().for_each(|f| self.expr(&f.1)),
            ExprKind::Array(elems) => elems.iter().for_each(|x| self.expr(x)),
            ExprKind::Repeat(v, _) => self.expr(v),
            ExprKind::Unary(_, v) => self.expr(v),
            ExprKind::Binary(op, l, r) => {
                self.expr(l);
                if matches!(op, BinOp::And | BinOp::Or) {
                    let skipped = self.state.clone();
                    self.expr(r);
                    self.state = join(skipped, self.state.take());
                } else {
                    self.expr(r);
                }
            }
            ExprKind::Call(_, args) | ExprKind::Spawn(_, args) => self.call(args, e.span),
            ExprKind::Builtin(builtin, args) => {
                for arg in args {
                    self.expr(arg);
                }
                let changes = matches!(
                    builtin,
                    Builtin::VecPush
                        | Builtin::VecSet
                        | Builtin::VecPop
                        | Builtin::HeapReserve
                        | Builtin::HeapClear
                        | Builtin::TextAppend
                        | Builtin::TextAppendText
                        | Builtin::Append
                );
                if changes || matches!(builtin, Builtin::Lib(f) if f.appends()) {
                    // The receiver is evaluated last.
                    if let Some(place) = args.last() {
                        self.access(place, true);
                    }
                }
            }
            ExprKind::If { cond, then, otherwise } => {
                self.expr(cond);
                let before = self.state.clone();
                self.block(then);
                let after_then = std::mem::replace(&mut self.state, before);
                if let Some(o) = otherwise {
                    self.expr(o);
                }
                self.state = join(after_then, self.state.take());
            }
            ExprKind::Match { scrutinee, arms } => {
                self.expr(scrutinee);
                // Parts that an arm borrows must stay where they are.
                let borrows = |id: &usize| matches!(self.function.locals[*id].kind, LocalKind::Ref { .. });
                let borrowed = arms.iter().any(|arm| match &arm.pattern {
                    Pattern::Bind(id) => borrows(id),
                    Pattern::Variant(_, binds) => binds.iter().any(|b| borrows(&b.1)),
                    _ => false,
                });
                let depth = self.frozen.len();
                if borrowed {
                    self.frozen.extend(Place::of(scrutinee));
                }
                let before = self.state.clone();
                let mut after = None;
                for arm in arms {
                    self.state = before.clone();
                    match &arm.pattern {
                        Pattern::Bind(id) => self.init(*id),
                        Pattern::Variant(_, binds) => binds.iter().for_each(|b| self.init(b.1)),
                        _ => {}
                    }
                    self.expr(&arm.body);
                    after = join(after, self.state.take());
                }
                self.frozen.truncate(depth);
                self.state = after;
            }
            ExprKind::Block(b) => self.block(b),
            ExprKind::Try { value, .. } => self.expr(value),
        }
        if e.ty == Type::Never {
            self.state = None;
        }
    }

    fn access(&mut self, e: &Expr, mutable: bool) {
        if let Some(place) = Place::of(e) {
            if mutable && self.frozen.iter().any(|other| place.overlaps(other)) {
                let name = &self.function.locals[place.root].name;
                let d = Diagnostic::new("E0303", e.span, format!("cannot change `{name}` while it is being read"));
                self.errors.push(d.with_note("it must stay as it is until the loop, `match` or element that uses it is done"));
            }
            if self.active.iter().any(|(other, exclusive)| (mutable || *exclusive) && place.overlaps(other)) {
                let name = &self.function.locals[place.root].name;
                self.errors.push(Diagnostic::new(
                    "E0303",
                    e.span,
                    format!("overlapping access to {name} while borrowed by an enclosing call"),
                ));
            }
        }
    }

    fn call(&mut self, args: &[Arg], span: Span) {
        let base = self.active.len();
        let mut roots = Vec::new();
        let mut moves = Vec::new();
        for (i, arg) in args.iter().enumerate() {
            self.moved_in_args.push(HashSet::new());
            match arg {
                Arg::Value(v) => self.expr(v),
                Arg::Ref { mutable, place } => {
                    self.expr(place);
                    self.access(place, *mutable);
                    if let Some(projected) = Place::of(place) {
                        roots.push((i, projected.clone()));
                        self.active.push((projected, *mutable));
                    } else if let Some(root) = root_local(place) {
                        // Remain conservative if a new place variant appears.
                        roots.push((i, Place { root, path: Vec::new() }));
                        self.active.push((Place { root, path: Vec::new() }, *mutable));
                    }
                }
            }
            moves.push(self.moved_in_args.pop().unwrap_or_default());
        }
        self.active.truncate(base);
        for (i, place) in roots {
            if moves.iter().flatten().any(|path| Place::fields(path).overlaps(&place)) {
                let name = &self.function.locals[place.root].name;
                let where_ = if let Some(Arg::Ref { place, .. }) = args.get(i) { place.span } else { span };
                self.errors.push(Diagnostic::new("E0303", where_, format!("{name} moved while borrowed by this call")));
            }
        }
    }
}
