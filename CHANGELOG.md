# Changes

## 1.0.0-rc.1

A candidate for version 1.0. It becomes 1.0 when the owner of the project
approves it.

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
