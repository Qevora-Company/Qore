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
say what was measured. On twelve small programs, on a Kaggle machine, with
`--native` builds and anything within 5% counted as a tie:

- Against Blood, Qore was faster on six and tied on six. It was over 2 times as fast
  on recursive calls and on both text programs.
- Against Rust's default, Qore was faster on eight, tied on three and slower on one
  (Collatz sequences, by 39%). It was about 3 times as fast on both text programs.
  Rust's default also skips the overflow checks that Qore makes.

"Faster than Blood and Rust at everything" is not true today.
