# The Qore language, version 0.1

This describes what `qorec` 0.1.0 implements. Planned features are not listed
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
`for i in a..b` (or `a..=b`) repeat; `break` and `continue` apply to the
innermost loop. `match` must be exhaustive and unreachable arms are errors.
Variant patterns bind names or `_`; nested patterns are not supported yet.

## Ownership and borrowing

* `int`, `float`, `bool`, `str` and enums without payloads are **copied**.
* Structs, arrays and enums with payloads are **moved** when used by value
  (bound, assigned, passed, returned, stored, or matched with a binding that
  takes a moved payload). Using a moved variable is an error until it is
  assigned again.
* A move out of a field, element or borrow is an error. `clone(x)` copies.
* A parameter of type `&T` or `&mut T` borrows. The caller writes `&x` or
  `&mut x`; a reference parameter can be passed on by name.
* References exist only as parameters. They cannot be stored or returned, so
  Qore has no lifetime annotations.
* In one call, a variable borrowed with `&mut` cannot be borrowed by another
  argument, and a borrowed variable cannot be moved. The check is per variable,
  so borrowing two different fields of one struct mutably is also rejected.

## Generic functions

```qore
fn choose[T](a: T, b: T, first: bool) -> T {
    if first { a } else { b }
}
fn main() {
    print(choose::[int](1, 2, true))
}
```

Explicit type arguments use `::[...]`; declaration parameters use `[...]`.
The compiler emits one concrete function for each distinct template/type-argument
tuple, checks its types and ownership, and resolves helper calls in the
template's declaring module. Concrete types may be primitives, named structs
or enums, or fixed arrays with constant lengths evaluated at the call site.
Reference arguments such as `T = &int` are not allowed, but `&T` and `&mut T`
parameters are. Specializations are checked when instantiated; unused bodies
are parsed but are not type-checked. A recursive call using the identical
type arguments reuses its instance. Recursive type growth and specialization
explosions are bounded (8 type parameters, 256 instances, 16 nested array
levels for type arguments, 4096-byte instance names, 8 MiB expanded source-span budget).
No implicit generic inference, bounds/traits or generic aggregate declarations
are implemented. See `examples/generics.qore`.

## Errors

An enum with exactly the variants `Ok(T)` and `Err(E)` works with `?`. In a
function returning such an enum, `value?` yields the `Ok` payload or returns
`Err` immediately. Both error types must be identical. Generic enum declarations are not supported yet, so each combination is declared separately.

## Runtime checks

These stop the program with a message and source location, exit status 101, in
every build: integer overflow, division or remainder by zero, invalid shift counts, out-of-bounds
indexing, `int(f)` of NaN or an out-of-range value, `panic(msg)` and
`assert(cond)`.

## Modules

`mod name { ... }` declares an inline module. `mod name` loads `name.qore` from
the declaring file's module directory (`a.qore`'s submodules live in `a/`).
Items are private to their module and its descendants unless marked `pub`.
Struct fields and enum variants follow their type. A path's first segment is
looked up in the current module, then in the root. There is no `use` yet.

## Built-ins

`print(x)`, `write(x)` (no newline) for `int`, `float`, `bool`, `str`;
`len(array_or_str)`; `clone(x)`; `float(i)`; `int(f)`; `panic(str)`;
`assert(bool)`.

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

## Not in 0.1

Heap allocation, growable collections, string concatenation, generic structs/enums, trait bounds, traits,
closures, methods, `use`, other integer widths, C or Rust interop, concurrency,
WebAssembly and cross-compilation.
