# Changes

## Next

* **AI in the language.** `ai::ask` asks a language model, `ai::fill` gets checked JSON
  from it, and `ai::tool` lets it use functions of your program. `ai::teach` and
  `ai::guess` learn from examples without a model, key or internet. [Guide](docs/ai.md)
* `qore new --agent` makes an AI agent for the terminal.
* **WebAssembly.** `qore build --wasm` makes one page that runs the program in a
  browser. It needs Clang from LLVM. [Guide](docs/games.md)
* **Games.** `game::` draws, plays tones, and reads keys, the mouse and fingers, in the
  browser. Try `examples/stars.qore`.
* `math::`: sine, cosine, powers, logarithms and rounding.
* **`text` and lists anywhere.** Structs, enums, arrays and lists can hold `text` and
  other lists: `vec[text]`, `vec[vec[int]]`, `struct Person { name: text }`, trees.
  Everything is freed exactly once, without a garbage collector.
* Fields can be moved out of a variable: `let n = person.name`.
* `match` on something borrowed borrows its parts instead of refusing.
* `split`, `lines`, `words` and `join` turn text into lists and back, and `sort` sorts
  lists of numbers and texts.
* **Small lists and texts are much cheaper.** A program that builds trees takes about half
  the time it did. [Against Rust](docs/benchmarks.md#qore-and-rust-with-lists-inside-lists-2027-01-01)

Still missing: answers of an AI word by word, picture files and sound files in games,
and WebAssembly with the compiler of the Windows setup.

## 1.1.0

* **Qore Studio has a window of its own on Windows.** It opens with the Qore logo at
  once. Before, it borrowed a window of Edge, whose logo came first.
* A new look for Studio, an animated welcome, and two more color sets.
* Studio knows the names of the whole project: completion with your own functions,
  what a call expects while you write it, going to a name with Ctrl click or F12, and
  Ctrl P for names.
* Errors stand at the end of their line, with a button that repairs them. Tests and
  `main` have a play button, which turns green or red.
* Say what you want on the start page, and Veyra builds it in a new project. Veyra can
  change several files at once, and **Undo** takes all of it back. Select code to have
  it explained, changed or tested.
* **Requests** lists the addresses of your website or API and tries them.
* `window::open` shows a web page in a window of its own, for your programs too. Only
  on Windows so far.
* A `main.qore` without `fn main` is an error also when it has tests.

## 1.0.1

* **Qore Studio**: an editor for Qore, written in Qore. Projects, live preview of
  websites, repairs, tests, GitHub, plugins, and Veyra. [Guide](docs/studio.md)
* **A setup for Windows** that installs Qore, Qore Studio, a C compiler and Git in
  a folder you choose. Nothing else is needed.
* Closures and functions as values: `list.map(|n| n * 2)`, `fn(int) -> int`.
* Tasks: `spawn work(5)` runs a function at the same time as the rest.
* `http::`: requests to other servers, with HTTPS.
* `process::`: run other programs, read what they print, and stop them.
* `file::`: folders, sizes, moving and removing. `env::`: arguments and the system.
  `input::`: lines from the keyboard. `time::sleep`.
* `qore fix` repairs more misspelled words, such as `retrun` and `flase`. In a test
  with 600 random typos it repaired 74%, up from 56%.
* `qore build --window --icon app.ico` for Windows programs without a console.
* On Windows, paths and printed text can have any letters.
* New website projects look better.

Still missing: traits, `text` and `vec` inside structs and lists, channels
between tasks, calls to C, a package registry, and HTTPS in the web server
itself. The setup is not signed, so Windows asks before it starts.

## 1.0.0 (2026-12-31)

The first version that promises to stay compatible.

New since 0.1:

* Websites and APIs: a web server with routes, forms, cookies, files and
  WebSockets, in the library. [Guide](docs/web.md)
* `qore new` offers three projects: program, website, API.
* JSON: `to_json()` on every value, `json { .. }`, and reading by path.
* Text: search, slice, split, replace, trim, numbers, HTML and URL safety.
* Files, environment variables, time, random numbers and a small store.
* `qore library` prints every library function, for people and agents.
* Release builds through C, and faster lists, loops and choices.

What 1.0 promises: a program that this version compiles, and that does not
depend on a bug, keeps compiling and doing the same in every 1.x.

What it lacks, and programs have to work around:

* `text` and `vec` cannot be inside structs, enums or other vectors.
* No closures, traits, threads or async. A server handles one request at a time
  in each process.
* No calls to C or Rust, and no package registry.
* No HTTPS and no database driver.
* Linux and Windows on x86-64 are tested. macOS is not.
