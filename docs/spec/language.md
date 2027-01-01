# The Qore language, version 1.0

This describes what `qorec` 1.1.0 implements. Planned features are not listed
here as part of the language. Syntax is defined in [grammar.ebnf](grammar.ebnf).

## Types

| Type | Meaning |
|---|---|
| `int` | 64-bit signed integer |
| `float` | IEEE 754 binary64 |
| `bool` | `true` or `false` |
| `str` | immutable UTF-8 string literal; `len` counts bytes |
| `[T; N]` | fixed-size array; `N` is a constant expression |
| `struct`, `enum` | user-defined; enum variants may carry values |
| `vec[T]`, `text` | growable list and growable UTF-8 text, on the heap |

There are no implicit conversions; use `float(i)` and `int(f)`. Types of `let`
and `var` bindings are inferred from the initializer. Parameter, field, return
and `const` types are written out. A single value is at most 512 KiB.

## Integer bits and radix literals

Integer literals can use decimal, hexadecimal (`0xFF`), binary (`0b1010`)
or octal (`0o755`), with underscores as digit separators. Positive integer
values must fit signed 64 bits; `-0x8000000000000000` is the minimum int.

`&`, `|`, `^` and `~` operate on the signed integer's two's-complement
bit pattern. `<<` discards bits beyond 64 (it is not checked multiplication);
`>>` is arithmetic right shift with sign extension. Both shifts trap when
the count is negative or >=64. Constant expressions reject invalid counts
at compile time. Compound assignments `&=`, `|=`, `^=`, `<<=`, `>>=`
require a mutable int place. Binary precedence (high to low): multiplication,
addition, shifts, bitwise AND, XOR, OR, comparisons, equality, logical AND,
logical OR. Binary operators associate left; unary `&` remains a borrow.

## Bindings and control flow

`let` is immutable and `var` is mutable. `if`, `match` and blocks are
expressions: the final expression of a block is its value. `while`, `loop` and
`for i in a..b` (or `a..=b`) repeat. `for x in list` goes through an array or a
`vec`: scalars are copied into `x`, and structs, arrays and enums with payloads
are borrowed, so nothing is copied or moved. The list cannot be changed, moved
or replaced inside its own loop. `break` and `continue` apply to the
innermost loop. `match` must be exhaustive and unreachable arms are errors.
Variant patterns bind names or `_`; nested patterns are not supported yet.

## Methods

```qore
struct Point { x: float, y: float }

impl Point {
    fn new(x: float, y: float) -> Self { Self { x: x, y: y } }
    fn length(&self) -> float { (self.x * self.x + self.y * self.y).sqrt() }
    fn scale(&mut self, by: float) {
        self.x *= by
        self.y *= by
    }
}
```

`impl` adds functions to a struct or enum of the same module. `p.length()`
calls a function whose first parameter is `self`, `&self` or `&mut self`; `p`
is borrowed or moved as that parameter says, without writing `&`. A shared
borrow accepts a temporary. `Point::new(1.0, 2.0)` and `Point::length(&p)` name
the same functions directly. `Self` is the type, with its type parameters for a
generic `impl Pair[T, U]`. Methods are private to the module unless `pub`.

| Type | Methods |
|---|---|
| `int` | `abs()`, `min(x)`, `max(x)`, `to_float()`, `to_text()`, `to_json()` |
| `float` | `sqrt()`, `abs()`, `min(x)`, `max(x)`, `to_int()`, `to_text()`, `to_json()` |
| `str` | `len()`, `is_empty()`, `to_text()`, `to_json()` |
| arrays | `len()`, `is_empty()`, `clone()`, `to_text()`, `to_json()` |
| `vec[T]` | `push(x)`, `pop()`, `get(i)`, `set(i, x)`, `len()`, `is_empty()`, `clear()`, `reserve(n)`, `capacity()`, `clone()`, `to_text()`, `to_json()` |
| `text` | `append(x)`, `len()`, `is_empty()`, `clear()`, `reserve(n)`, `capacity()`, `clone()`, `to_text()`, `to_json()` |
| `bool`, structs, enums | `clone()`, `to_text()`, `to_json()` |

## Text with values inside

`"{name} is {age + 1}"` builds a `text`. Any expression may stand in the
braces, including one with strings in it, on one line. `{x:.2}` writes a `float`
with that many decimals, up to 17. `{{` and `}}` are plain braces. Values are
computed from left to right before anything is written. Structs, enums, arrays
and vectors are written as `Point { x: 1.0, y: 2.0 }`, `Some(3)` and
`[1, 2]`; a `str` or `text` inside them is quoted, without escapes. `print`, `write` and
`append` write the parts directly, without building a `text` first.

`\x1b` and the like in a string are ASCII characters by their hexadecimal code.

A `float` is written with the fewest digits that read back as the same value,
and without an exponent from 0.00001 up to, but not including, 1e16.

## JSON

`x.to_json()` writes any value as JSON: structs become objects, arrays and
vectors become lists, `Red` becomes `"Red"`, `Circle(2)` becomes `{"Circle":2}`
and `Box(1, 2)` becomes `{"Box":[1,2]}`. Strings are escaped, and a `float` that
JSON cannot hold becomes `null`.

`json { id: 7, tags: ["a", 1], owner: json { name: name } }` builds the `text` of
an object. Values are written as by `to_json`, and lists may mix types. A `text`
that already is JSON would become a string; `json::raw(x)` puts it in as it is.
A struct named `json` in the program takes the place of this form.

## Ownership and borrowing

* `int`, `float`, `bool`, `str` and enums without payloads are **copied**.
* `text`, `vec`, structs, arrays and enums with payloads are **moved** when used
  by value (bound, assigned, passed, returned, stored, or matched with a binding
  that takes a moved payload). Using a moved variable is an error until it is
  assigned again.
* A field can be moved out of a variable, as in `let n = person.name`. Then
  `person` as a whole cannot be used until the field is assigned again; its other
  fields can.
* A move out of an element or a borrow is an error. `clone(x)` copies all that `x`
  holds.
* `match` on a borrow, field or element borrows the payloads that would move, so
  `match self { Shape::Named(t) => t.len(), .. }` works for `&self`. What is
  matched cannot change until the arm is done.
* A parameter of type `&T` or `&mut T` borrows. The caller writes `&x` or
  `&mut x`; a reference parameter can be passed on by name. A temporary value
  can be passed for a `&T` as it is; it lives until the call returns.
* References exist only as parameters. They cannot be stored or returned, so
  Qore has no lifetime annotations.
* In one call, a variable borrowed with `&mut` cannot be borrowed by another
  argument, and a borrowed variable cannot be moved. Different fields count
  as different variables; see "Disjoint borrows" below.

## Generic functions and aggregate types

```qore
fn choose[T](a: T, b: T, first: bool) -> T {
    if first { a } else { b }
}
fn main() {
    print(choose(1, 2, true))
    print(choose::[float](1.0, 2.0, false))
}
```

Type arguments are worked out from the values given and from the type that is
expected, so `choose(1, 2, true)`, `Maybe::Some(3)`, `Pair { first: 1, second: 2 }`
and the patterns that match them need none. Where they cannot be, as in
`let m = Maybe::None`, the compiler asks for them (E0250). Explicit type
arguments use `::[...]`; declaration parameters use `[...]`. Types always write
their arguments, as in `Maybe[int]`.
The compiler emits one concrete function or aggregate layout for each distinct template/type-argument
tuple, checks its types and ownership, and resolves helper calls in the
template's declaring module. Concrete types may be primitives, named structs
or enums (including instantiated generic types), or fixed arrays with constant lengths evaluated at the call site.
Reference arguments such as `T = &int` are not allowed, but `&T` and `&mut T`
parameters are. Specializations are checked when instantiated; unused bodies
are parsed but are not type-checked. A recursive call using the identical
type arguments reuses its instance. Recursive type growth and specialization
explosions are bounded (8 type parameters, 1024 instances, 16 nested type
levels for type arguments, 4096-byte instance names, 8 MiB expanded source-span budget).

```qore
struct Pair[T, U] { first: T, second: U }
enum Maybe[T] { Some(T), None }
fn main() {
    let p = Pair { first: 42, second: true }
    match Maybe::Some(p.first) {
        Maybe::Some(v) => print(v)
        Maybe::None => print(0)
    }
}
```

Specialized aggregate layouts are nominal and distinct across differing arguments.
Nested applications and generic result enums work with existing `?` propagation.
Recursive by-value layouts, heap-owner fields and reference type arguments are
rejected. Trait bounds are not implemented.
See `examples/generics.qore` and `examples/generic_types.qore`.

## Functions as values

`fn(int) -> int` is the type of a function that takes and returns an `int`. A
parameter can be a reference, as in `fn(&Point) -> bool`. A value of such a type
is the name of a function, or a closure:

```qore
fn twice(f: fn(int) -> int, n: int) -> int { f(f(n)) }

fn main() {
    let by = 10
    print(twice(|n| n + by, 1))
    let long = |n: int| -> int {
        if n < 0 { return 0 }
        n * by
    }
    print(long(4))
}
```

The types of a closure's parameters can be left out where its user says them.
What it returns is worked out, but must be written to use `return` inside.

A closure keeps copies of the variables it names, from the moment it is made. It
cannot change them. The copies have room for eight numbers, so a closure cannot
capture `text`, `vec` or another function; pass those as parameters. Function
values are copied when they are used, may be in structs, enums and lists, and
cannot be compared or printed. Making and calling one allocates nothing.

`list.map(f)` makes a new list from what `f` returns for each element, and
`list.filter(f)` keeps the elements for which `f` returns `true`. Both borrow
structs, texts and lists: `players.filter(|p| p.wins > 3)`.

## Tasks

`spawn work(1, 2)` runs a function at the same time as the rest of the program,
and is a `task[T]` for the `T` that it returns. `.wait()` waits for the result,
and `.done()` says whether it is there.

```qore
fn count(from: int, to: int) -> int {
    var n = 0
    for i in from..to { if i % 7 == 0 { n += 1 } }
    n
}

fn main() {
    let a = spawn count(0, 5_000_000)
    let b = spawn count(5_000_000, 10_000_000)
    print(a.wait() + b.wait())
}
```

Each task has its own thread. Arguments are moved or copied into it and
references are refused, so two tasks never share memory and there are no data
races. The result is given out once: waiting for the same task twice is a panic.
A panic in a task ends the program. `web::` and `db::` belong to the thread that
started the program and panic in a task. The program ends when `main` does, even
if tasks still run.

## Errors

An enum with exactly the variants `Ok(T)` and `Err(E)` works with `?`. In a
function returning such an enum, `value?` yields the `Ok` payload or returns
`Err` immediately. Both error types must be identical. A generic
`enum Result[T, E] { Ok(T), Err(E) }` covers every combination.

## Runtime checks

These stop the program with a message and source location, exit status 101, in
every build: integer overflow, division or remainder by zero, invalid shift counts, out-of-bounds
indexing, `int(f)` of NaN or an out-of-range value, `panic(msg)` and
`assert(cond)`. A failed `assert` of a comparison also prints both sides.

## Tests

```qore
test "adding" { assert(1 + 1 == 2) }
```

A `test` may stand anywhere an item may, and sees what its module sees. `qore
test` runs each one in its own process, several at a time, and stops any that
takes over 60 seconds. A test passes if it returns. Tests are type checked by
`qore check` and left out of `qore build` and `qore run`.

## Modules

`mod name { ... }` declares an inline module. `mod name` loads `name.qore` from
the declaring file's module directory (`a.qore`'s submodules live in `a/`).
Items are private to their module and its descendants unless marked `pub`.
Struct fields and enum variants follow their type. A path's first segment is
looked up in the current module, then in the root. There is no `use` yet.

## Built-ins

`print(x)` and `write(x)` (no newline) for any value; `len(x)` for arrays,
`str`, `text` and `vec`; `clone(x)`; `float(i)`; `int(f)`; `panic(message)` with
a `str` or `text`; `assert(bool)`. `==` and `!=` compare numbers, `bool`, `str`,
`text` and enums without payloads.

The bundled library adds `web::`, `db::`, `file::`, `env::`, `time::` and
`random::`, and more methods of `text` and `str`. [Library](../library.md) lists
every function, and [Websites and APIs](../web.md) shows how they work together.
Where they take a `str`, a `text` works too and is only read. An item of the
program with the same name comes first.

`fn main()` or `fn main() -> int` (the process exit status) is the entry point.

## Safety guarantees and their limits

The checks above are intended to rule out use of uninitialized or moved values,
mutable aliasing through references, dangling references and out-of-bounds
access. The entire compiler and ownership model are **not formally verified**.
The separate bounded property checker can prove properties of the supported
lowered integer/boolean subset over a stated finite input domain.

* Deep recursion overflows the stack. Stack probes make this a process crash
  instead of silent memory corruption, but there is no Qore panic message.
* The C runtime is a small trusted component.

## Scoped heap collections and text

```qore
struct Player { name: text, score: int, tags: vec[text] }

fn main() {
    var players: vec[Player] = []
    players.push(Player { name: "Ada", score: 3, tags: ["new"] })
    players[0].score += 1
    players[0].name.append(" L.")
    for p in players { print("{p.name}: {p.score}") }

    let zeros: vec[int] = [0; players.len() * 10]
    var line: text = "Hello"
    line.append(" Qore")
    print("{line}, {zeros.len()}")
}
```

`vec[T]` is a growable, heap-backed vector of any type, `text` and other vectors
included. A struct or enum can hold a `vec` of itself, which makes trees.
`[a, b]`, `[]` and `[value; count]` build one where a `vec` is expected; that
count may be computed at run time, and every element is a copy of its own, so
`[[0; width]; height]` is a table. `v[i]` reads, assigns and borrows elements
like those of an array, except that an element of a `vec[bool]` cannot be
borrowed. A struct, text or list stays in the vector until it is cloned or popped.
`v.sort()` sorts numbers from small to large and texts by their bytes, and
`v.join(", ")` makes one `text` of a `vec[text]`; `split`, `lines` and `words` of a
`text` go the other way. The
functions `vec_new()`, `vec_push(v, x)`, `vec_set(v, i, x)`, `vec_get(v, i)` and
`vec_pop(v)` do the same as the literals and methods. No call can grow, shrink
or replace a vector while one of its elements is borrowed. Bounds and empty-pop
violations panic at the call site. A string literal becomes a `text` where one
is expected. `text_new(str)` creates an owned UTF-8
buffer; `text_append(t, str)`, `text_append_text(t, other)` (including self
append), `text_eq(t, str)`, `print(t)`, and `write(t)` are supported.
`len` of text counts UTF-8 bytes, not Unicode code points.

Both types are move-only, with explicit deep `clone`. They may be bound
or moved into local owners, passed by value to a function, returned by
value, or borrowed through `&` / `&mut` parameters, including generic functions. Mutating built-ins take a named mutable owner
or mutable borrowed parameter, or a field or element of one.
Other operands are evaluated before the receiver's handle is loaded.
Owners can be produced by conditionals, match arms, blocks and function calls,
and kept in structs, enums, arrays and lists, which free them. A `text` cannot be
matched directly. A closure cannot capture an owner. Constructed and returned
values can be discarded safely. The compiler clears moved slots and releases owners
on normal scope exit, break, continue, return and error propagation with
`?`. During argument evaluation, previously evaluated owned arguments are
staged in temporary owner slots until the actual call transfers them to the
callee. If a later argument exits early, these staged values are released. No garbage collector or general allocator
interface is exposed.

`heap_reserve(owner, capacity)` reserves elements (bytes for text);
`heap_capacity(owner)` returns allocated capacity; `heap_clear(owner)`
resets length without releasing capacity. `heap_bytes()` reports live
runtime payload capacity plus allocation headers, excluding allocator
metadata. `vec[bool]` elements take one byte, other scalar elements
eight, and structs, arrays and enums their own size. Growth is checked and geometric; each allocation payload is
limited to 256 MiB and total live accounted allocations to 1 GiB.
Allocation failure traps; panic terminates the process. The heap runtime
is not formally verified.

## Not in 1.1.0

Owners inside structs, enums, arrays and lists, and WebAssembly came after it.
Still missing: trait bounds and traits, `use`, other integer widths, C or Rust
interop, `async`, channels between tasks and cross-compilation.

### Disjoint borrows and verification contracts

For call-scoped references, different statically known struct fields or
in-bounds literal fixed-array indices can be borrowed mutably at once.
Overlapping paths, a whole value versus one of its fields, dynamic array
indices, and moves of an owner borrowed by the same call remain rejected.
Nested calls or assignments that conflict with an already evaluated
borrow are rejected. This is not a general lifetime system.

Symbolic verification can restrict a full-width scalar property with a
separate bool-returning function of the same by-value parameter types:

    qore prove examples/properties.qore --symbol increment_contract --symbolic --assume safe_increment_input

The verifier proves that the property returns true without trapping on
every input satisfying the precondition, requires a nonempty domain,
and treats any trapping precondition as a failure. Counterexamples are
independently replayed in the lowered IR; unsupported constructs or
exhausted BDD resource limits yield unknown, not proved. This covers
only the supported scalar symbolic subset, not whole-program verification.
