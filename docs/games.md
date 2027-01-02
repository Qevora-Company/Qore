# Games and WebAssembly

`qore build game.qore --wasm` makes one page, `game.html`, with the whole
program inside as WebAssembly. Open it with a double click, send it to a friend,
or put it on any website. It needs no server and no installation.

It needs Clang from [LLVM](https://llvm.org) with its linker `wasm-ld`. The
compiler that comes with the Windows setup of Qore and the one of Xcode cannot
make WebAssembly. `QORE_WASM_CC` names another one.

## A game

```qore
fn main() {
    game::open("Square", 800, 500)
    var x = 400.0
    while game::next() {
        if game::key("left") { x -= 300.0 * game::seconds() }
        if game::key("right") { x += 300.0 * game::seconds() }
        game::clear("#0b0d12")
        game::rect(x - 20.0, 230.0, 40.0, 40.0, "gold")
    }
}
```

`game::next()` shows what was drawn and waits for the next frame, about 60 times
a second. Everything is drawn anew in each frame. Multiply speeds with
`game::seconds()`, so that the game is as fast on every screen.

| Draw | Ask |
|---|---|
| `game::clear`, `game::rect`, `game::circle`, `game::line` | `game::key("left")` while it is down, `game::pressed("space")` once |
| `game::text`, also for emoji as pictures | `game::mouse_x()`, `game::mouse_y()`, `game::mouse_down()`, `game::clicked()`; a finger works too |
| `game::beep(440.0, 0.1)` for a tone | `math::sin`, `math::atan2`, `random::int` |

`examples/stars.qore` is a whole game with points, lives and another round.
`qore test` runs the tests of a game without a browser.

This is a small library for games in two dimensions. It is not an engine: there
are no picture files, music, physics or 3D.

## What works in the browser

Programs without `game::` work too: what they print appears on the page. The
language does the same as in native programs, and the same tests check it. So do
text, JSON, `math::`, `random::`, `time::`, `ai::teach`, `ai::guess` and
`ai::sure`, and `db::` in memory.

Files, other programs, `web::`, `http::`, `input::`, `env::`, `spawn` and the
language models of `ai::` do not. The compiler says so. For those, let a Qore
server answer the page.

`game::next` and `time::sleep` need Chrome or Edge 137, Firefox 153, Safari 27,
or newer.
