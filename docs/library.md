# Library

Made from `crates/qore_sema/src/library.rs` by `qore library`. A `str` parameter also takes a `text`.

## Methods of `text` and `str`

- `.contains(what: str) -> bool`: Whether `what` is somewhere in it.
- `.starts_with(what: str) -> bool`: Whether it starts with `what`.
- `.ends_with(what: str) -> bool`: Whether it ends with `what`.
- `.find(what: str) -> int`: Byte position of the first `what`, or -1.
- `.byte(index: int) -> int`: One byte, 0 to 255.
- `.slice(start: int, end: int) -> text`: The bytes from `start` up to, not including, `end`.
- `.trim() -> text`: Without spaces and line breaks at both ends.
- `.lower() -> text`: With A to Z made small.
- `.upper() -> text`: With a to z made capital.
- `.replace(what: str, with: str) -> text`: With every `what` replaced.
- `.split(separator: str) -> vec[text]`: The parts between separators, as a list.
- `.lines() -> vec[text]`: Its lines, without their line breaks.
- `.words() -> vec[text]`: The parts between spaces and line breaks. None of them is empty.
- `.parts(separator: str) -> int`: How many parts there are between separators.
- `.part(separator: str, index: int) -> text`: One part, counted from 0. Empty if there is none.
- `.to_int(otherwise: int) -> int`: The number it holds, or `otherwise`.
- `.to_float(otherwise: float) -> float`: The number it holds, or `otherwise`.
- `.is_int() -> bool`: Whether it holds an `int`.
- `.html() -> text`: Safe to put into a web page: `<` becomes `&lt;`, and so on.
- `.url_encode() -> text`: Safe to put into a URL: a space becomes `%20`, and so on.
- `.url_decode() -> text`: Undo `url_encode`. A `+` becomes a space.
- `.is_json() -> bool`: Whether it is one valid JSON value.
- `.json_has(path: str) -> bool`: Whether JSON has a value at a path such as `user.tags.0`.
- `.json_get(path: str) -> text`: The string at a path, or the JSON of any other value. Empty if missing.
- `.json_int(path: str, otherwise: int) -> int`: The `int` at a path, or `otherwise`.
- `.json_float(path: str, otherwise: float) -> float`: The number at a path, or `otherwise`.
- `.json_bool(path: str, otherwise: bool) -> bool`: The `bool` at a path, or `otherwise`.
- `.json_len(path: str) -> int`: How many values an array or object has, or -1. The path of the whole is empty.

## `json::`

- `json::raw(value: str) -> text`: Inside `json { .. }`: put in text that already is JSON, without quotes.

## `web::`

- `web::listen(port: int)`: Start a server. Port 0 picks a free one. Only this computer can connect unless the variable `HOST` is `0.0.0.0`.
- `web::port() -> int`: The port that `web::listen` uses.
- `web::next() -> bool`: Wait for the next request, message or tick. False when the server should stop.
- `web::get(path: str) -> bool`: Whether this is a GET request for a path such as `/`, `/users/:id` or `/docs/*page`.
- `web::post(path: str) -> bool`: The same for POST.
- `web::put(path: str) -> bool`: The same for PUT.
- `web::patch(path: str) -> bool`: The same for PATCH.
- `web::delete(path: str) -> bool`: The same for DELETE.
- `web::route(method: str, path: str) -> bool`: The same for any method.
- `web::param(name: str) -> text`: The part of the path that `:name` stands for.
- `web::query(name: str) -> text`: A value after `?` in the URL. Empty if missing.
- `web::form(name: str) -> text`: A field of a submitted HTML form. Empty if missing.
- `web::body() -> text`: What the client sent: the body of a request, or a WebSocket message.
- `web::header(name: str) -> text`: A header of the request. Empty if missing.
- `web::cookie(name: str) -> text`: A cookie of the request. Empty if missing.
- `web::method() -> text`: `GET`, `POST` and so on.
- `web::path() -> text`: The path, without the part after `?`.
- `web::ip() -> text`: Address of the client.
- `web::status(status: int)`: Status of the answer that follows. It is 200 otherwise.
- `web::set_header(name: str, value: str)`: Add a header to the answer that follows.
- `web::set_cookie(name: str, value: str, seconds: int)`: Set a cookie that scripts cannot read, for this long. 0 removes it.
- `web::text(body: str)`: Answer with plain text.
- `web::json(body: str)`: Answer with JSON.
- `web::html(body: str)`: Answer with a web page.
- `web::answer(type: str, body: str)`: Answer with any content type.
- `web::redirect(url: str)`: Send the browser to another page.
- `web::file(path: str) -> bool`: Answer with a file. False if there is none.
- `web::files(folder: str) -> bool`: Answer with the file in `folder` that the path names, such as a page, style or picture. False if there is none.
- `web::allow(origin: str)`: Let pages of another site, such as `https://example.com`, use this server. `*` allows every site.
- `web::opened(path: str) -> bool`: Whether a client is opening a WebSocket here. Asking accepts it, unless you answer with an error.
- `web::message(path: str) -> bool`: Whether a WebSocket message came in here. Read it with `web::body`.
- `web::closed(path: str) -> bool`: Whether a WebSocket closed here.
- `web::client() -> int`: Number of the client that this is about.
- `web::reply(message: str)`: Send a WebSocket message to the current client.
- `web::send(client: int, message: str) -> bool`: Send a WebSocket message to any client. False if it left.
- `web::broadcast(path: str, message: str) -> int`: Send a message to every WebSocket open at exactly this path. Tells how many.
- `web::clients(path: str) -> int`: How many WebSockets are open at exactly this path.
- `web::close(client: int)`: Close a client's WebSocket.
- `web::every(ms: int)`: Make `web::next` also return on a timer.
- `web::tick() -> bool`: Whether this is the timer.
- `web::workers(count: int)`: Run this many copies of the server to use more processor cores, and replace any that panic. 0 means one for each core. Copies do not share memory.
- `web::worker() -> int`: Which copy this is, counted from 0.
- `web::stop()`: Make the next `web::next` return false.

## `db::`

- `db::open(path: str)`: Keep the store in a file. Without this it is only in memory.
- `db::set(key: str, value: str)`: Store a value.
- `db::get(key: str) -> text`: The value of a key. Empty if missing.
- `db::has(key: str) -> bool`: Whether there is a value.
- `db::remove(key: str) -> bool`: Remove a value. False if there was none.
- `db::len() -> int`: How many values there are.
- `db::key(index: int) -> text`: One of the keys, oldest first.

## `file::`

- `file::read(path: str) -> text`: The whole file. Panics if it cannot be read.
- `file::exists(path: str) -> bool`: Whether there is a file or folder.
- `file::write(path: str, content: str) -> bool`: Replace a file. False if that failed.
- `file::append(path: str, content: str) -> bool`: Add to the end of a file. False if that failed.
- `file::size(path: str) -> int`: How many bytes a file has, or -1.
- `file::changed(path: str) -> int`: When a file last changed, in milliseconds since 1970, or -1.
- `file::is_folder(path: str) -> bool`: Whether there is a folder.
- `file::list(path: str) -> text`: The names in a folder in order, one per line. Folders end with `/`.
- `file::make_folder(path: str) -> bool`: Make a folder and those around it. False if that failed.
- `file::move(from: str, to: str) -> bool`: Rename or move a file or folder. Replaces a file. False if that failed.
- `file::remove(path: str) -> bool`: Delete a file or an empty folder. False if that failed.

## `process::`

- `process::run(folder: str, program: str, arguments: str, input: str) -> text`: Run a program in a folder and wait for what it writes, errors included. Each line of `arguments` is one argument. No shell looks at them.
- `process::result() -> int`: The exit status of the last `process::run`, or -1 if it could not start.
- `process::start(folder: str, program: str, arguments: str) -> int`: Start a program and go on. The number stands for it. 0 if it could not start. It stops when this program ends.
- `process::output(id: int) -> text`: What it wrote since the last call, errors included. Does not wait.
- `process::write(id: int, input: str) -> bool`: Type something into it. False if it no longer listens.
- `process::running(id: int) -> bool`: Whether it still runs.
- `process::status(id: int) -> int`: Wait until it ends. Its exit status, or -1 if it was stopped.
- `process::stop(id: int)`: Stop it, and what it started.
- `process::open(what: str) -> bool`: Show a web page, file or folder in the program that the person uses for it.

## `window::`

- `window::open(title: str, address: str, width: int, height: int, color: str) -> bool`: Show a web page, such as one that this program serves, in a window of its own. Until it is there, the program's icon is on `color`, such as `#0b0d12`. One window at a time. Only on Windows so far: elsewhere, and where WebView2 is missing, nothing happens and it is false.
- `window::is_open() -> bool`: Whether that window is still there.

## `http::`

- `http::get(url: str) -> text`: Fetch a page or file with `http` or `https`. Uses the `curl` that Windows, macOS and most Linux systems have.
- `http::post(url: str, body: str) -> text`: Send a body, such as JSON, and wait for the answer.
- `http::send(method: str, url: str, headers: str, body: str) -> text`: Any request. Each line of `headers` is one, as in `Accept: text/html`.
- `http::status() -> int`: The status of the last answer, such as 200, or 0 if there was none.
- `http::error() -> text`: Why there was no answer. Empty if there was one.

## `ai::`

- `ai::ask(prompt: str) -> text`: Ask a language model one question. Empty if that failed: see `ai::error`. Without `ai::connect` it uses the variables `AI_URL`, `AI_MODEL` and `AI_KEY`, or else Ollama on this computer, which is free.
- `ai::fill(prompt: str, fields: str) -> text`: Ask for JSON with fields such as `city: str, days: int, note?: str`. A wrong answer is sent back, up to three tries. Empty if that failed.
- `ai::connect(server: str, model: str, key: str)`: Choose the AI for the whole program: any server with `/chat/completions`, such as `https://api.openai.com/v1`.
- `ai::role(instructions: str)`: Tell the AI what it is and how to behave, in this task.
- `ai::tool(name: str, about: str, fields: str)`: Let the AI ask the program to do something, with fields as in `ai::fill`.
- `ai::say(message: str)`: Add a message of the person to the talk.
- `ai::next() -> bool`: Wait for the AI. True when it wants a tool, false when it has answered or failed.
- `ai::wants(tool: str) -> bool`: Whether it wants this tool now.
- `ai::input() -> text`: What it gives to the tool, as JSON that has the fields. Treat it like input of a stranger.
- `ai::give(result: str)`: Tell it what came out of the tool.
- `ai::answer() -> text`: The answer, after `ai::next` was false. Empty if it failed.
- `ai::error() -> text`: Why the last request failed. Empty if it did not.
- `ai::steps(most: int)`: How many times the AI may speak for one message before it is stopped. It is 20 otherwise.
- `ai::tokens() -> int`: How many tokens this task used so far, as the server counts them.
- `ai::talk() -> text`: The talk as JSON, to keep it. Never let a client send it back.
- `ai::resume(talk: str) -> bool`: Go on with a talk from `ai::talk`. An empty one starts anew. False if it is broken.
- `ai::forget()`: Start a new talk with the same role and tools.
- `ai::teach(example: str, label: str)`: Learn that a text such as `win money now` belongs to a label such as `spam`. Needs no internet and no key.
- `ai::guess(text: str) -> text`: The label that fits best, from what `ai::teach` learned. Empty if it learned nothing.
- `ai::sure() -> float`: How sure the last guess was against the other labels, from 0.0 to 1.0. Usually too sure for long texts.
- `ai::save(path: str) -> bool`: Keep what it learned in a file. False if that failed.
- `ai::load(path: str) -> bool`: Learn what a file from `ai::save` holds, and forget the rest. False if that failed.

## `math::`

- `math::sin(x: float) -> float`: The sine of an angle in radians.
- `math::cos(x: float) -> float`: The cosine of an angle in radians.
- `math::tan(x: float) -> float`: The tangent of an angle in radians.
- `math::atan2(y: float, x: float) -> float`: The angle of the direction `x`, `y` in radians.
- `math::exp(x: float) -> float`: `e` to the power of `x`.
- `math::log(x: float) -> float`: The natural logarithm.
- `math::pow(base: float, exponent: float) -> float`: `base` to the power of `exponent`.
- `math::floor(x: float) -> float`: The whole number below.
- `math::ceil(x: float) -> float`: The whole number above.
- `math::round(x: float) -> float`: The nearest whole number.
- `math::pi() -> float`: 3.14159...

## `game::`

- `game::open(title: str, width: int, height: int)`: Show a picture of this size to draw on, which fills the page. Games run in the browser: `qore build game.qore --wasm`.
- `game::next() -> bool`: Show what was drawn and wait for the next frame, about 60 times a second.
- `game::seconds() -> float`: How long the last frame took, at most 0.1. Multiply speeds with it.
- `game::clear(color: str)`: Fill the picture with a color, such as `#0b0d12` or `navy`.
- `game::rect(x: float, y: float, width: float, height: float, color: str)`: Draw a rectangle. `x`, `y` is its left top corner; `y` grows downward.
- `game::circle(x: float, y: float, radius: float, color: str)`: Draw a filled circle around `x`, `y`.
- `game::line(x1: float, y1: float, x2: float, y2: float, width: float, color: str)`: Draw a line.
- `game::text(words: str, x: float, y: float, size: float, color: str)`: Write words, with `x`, `y` as their middle. An emoji is a picture too.
- `game::key(name: str) -> bool`: Whether a key is down: `left`, `right`, `up`, `down`, `space`, `enter`, `escape`, `shift`, `a` to `z` or `0` to `9`.
- `game::pressed(name: str) -> bool`: Whether a key went down since the last frame.
- `game::mouse_x() -> float`: Where the mouse or finger is.
- `game::mouse_y() -> float`: Where the mouse or finger is.
- `game::mouse_down() -> bool`: Whether the mouse button or a finger is down.
- `game::clicked() -> bool`: Whether it went down since the last frame.
- `game::beep(pitch: float, seconds: float)`: Play a tone, such as 440.0. Browsers are silent until the first key or click.

## `env::`

- `env::get(name: str, otherwise: str) -> text`: An environment variable, or `otherwise`.
- `env::set(name: str, value: str)`: Change an environment variable for this program and those it starts.
- `env::args() -> int`: How many arguments the program was started with.
- `env::arg(index: int) -> text`: One of them, counted from 0. Empty if there is none.
- `env::program() -> text`: Where this program is, as a full path with `/`.
- `env::folder() -> text`: The folder that it was started in, with `/`.
- `env::os() -> text`: `windows`, `macos` or `linux`.

## `input::`

- `input::line() -> text`: Wait for a line from the keyboard or another program. Empty at the end.
- `input::ended() -> bool`: Whether there are no more lines. Waits for the next one.

## `time::`

- `time::now() -> int`: Milliseconds since 1970.
- `time::format(ms: int) -> text`: A time as `2026-01-31T12:00:00.000Z`.
- `time::sleep(ms: int)`: Wait. A server should use `web::every` instead.

## `random::`

- `random::int(low: int, high: int) -> int`: A random number from `low` up to, not including, `high`.
- `random::token() -> text`: 32 random characters that nobody can guess, for sessions and links.
