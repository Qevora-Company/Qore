# Demo programs

Short programs made for showing Qore on screen. Run these from the repository
root after `cargo build --locked --release`, with `target/release` on your path.

| Show | Command |
|---|---|
| A real program in about 60 lines | `qore run examples/video/tour.qore` |
| Its built-in tests | `qore test examples/video/tour.qore` |
| Only the tests that a change can affect | `qore test examples/video/tour.qore --affected-by Player::rate` |
| A picture in the terminal | `qore run examples/video/mandelbrot.qore` |
| The same picture, compiled for speed | `qore run --release examples/video/mandelbrot.qore` |
| Clear errors | `qore check examples/video/mistakes.qore` |
| Errors that repair themselves | `qore fix examples/video/mistakes.qore` |

`qore fix` edits the file. `git checkout examples/video/mistakes.qore` brings
the mistakes back for another take.

To show a failing test, change `0.5` to `0.6` in `tour.qore` and run the tests
again: Qore prints both sides of the comparison.

## Speed claims you can make

Use the measured numbers in [docs/benchmarks.md](../../docs/benchmarks.md), and
say what was measured. On the eight small programs there, `--release` builds:

- built text about 2.5 times faster than Rust,
- matched or beat Rust on all eight when Rust makes the same overflow checks, and
- were up to 14% slower than Rust's default, which skips those checks.

"Faster than Rust" without saying at what is not true today.
