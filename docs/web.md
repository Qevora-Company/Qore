# Websites and APIs

Qore has a web server in its library. `qore new shop --website` and
`qore new shop --api` make working projects to start from. [Library](library.md)
lists every function; `qore library web::` prints them in the terminal.

## How a server works

```qore
fn main() {
    web::listen(8080)
    while web::next() {
        if web::get("/hello/:name") {
            web::text("Hello, {web::param("name")}!")
        }
    }
}
```

`web::next()` waits for one thing to happen and returns true. The program then
asks what it was, and answers. There are no callbacks, so ordinary variables
hold the state of the server. A request that nothing answers gets
`404 Not Found`, or `405 Method Not Allowed` if the path exists for another
method. `web::next()` returns false after `web::stop()`, Ctrl+C or SIGTERM.

In a path, `:name` stands for one part and `*rest`, at the end, for everything
that is left. Read them with `web::param`.

| Read | Answer |
|---|---|
| `web::query("q")` from `/search?q=tea` | `web::json(x)`, `web::html(x)`, `web::text(x)` |
| `web::form("email")` from an HTML form | `web::files("public")` for styles, scripts and pictures |
| `web::body()`, then `.json_get("user.name")` | `web::status(201)` before the answer |
| `web::header("Authorization")`, `web::cookie("sid")` | `web::set_header`, `web::set_cookie`, `web::redirect` |

## JSON

```qore
struct Todo { id: int, title: str, done: bool }

web::json(Todo { id: 1, title: "Tea", done: false }.to_json())
web::json(json { ok: true, count: 3, tags: ["new", "hot"] })

let order = web::body()
let name = order.json_get("customer.name")      // "" if missing
let first = order.json_int("items.0.amount", 0) // 0 if missing
for i in 0..order.json_len("items") { print(order.json_get("items.{i}.id")) }
```

The first look at a document reads it all, and further looks at the same one,
up to 1 MB, find their way quickly. A broken document has no values.

## Realtime

A WebSocket is a connection that stays open, so the server can speak first.

```qore
if web::opened("/room/:id") {
    web::reply("Welcome to room {web::param("id")}")
} else if web::message("/room/:id") {
    web::broadcast(web::path(), web::body())    // everyone in this room
} else if web::closed("/room/:id") {
    web::broadcast(web::path(), "someone left")
}
```

`web::client()` is the number of the current client; keep it to `web::send` to
that client later. To refuse one, answer with an error after `web::opened`:
`web::status(401)` and `web::text("Sign in first")`. `web::every(1000)` makes
`web::next` also return once a second, when `web::tick()` is true.

In the browser: `new WebSocket("ws://localhost:8080/room/1")`.

## Storing things

`db::set(key, value)` and `db::get(key)` keep text by key. `db::open("shop.db")`
at the start keeps it in a file too: every change is added to the file before
the answer that follows it is sent. All values are also in memory, so this is
for data that fits there. A power cut can lose the last moments, because Qore
does not force the disk to write.

## Asking other servers, and slow work

`http::get("https://..")` and `http::post(url, body)` return what a server
answers; `http::status()` is its status, or 0 if there was no answer, and then
`http::error()` says why. `http::send(method, url, headers, body)` does the rest.
They use the `curl` that comes with Windows, macOS and most Linux systems.

The server waits while a request like that runs. Give slow work to a task, and
send the result over a WebSocket when it is ready:

```qore
fn weather(city: text) -> text { http::get("https://wttr.in/{city.url_encode()}?format=3") }

fn main() {
    web::listen(8080)
    web::every(50)
    var jobs: vec[task[text]] = []
    while web::next() {
        if web::post("/weather/:city") {
            jobs.push(spawn weather(web::param("city")))
            web::text("on its way")
        } else if web::opened("/news") {
        } else if web::tick() && !jobs.is_empty() && jobs[0].done() {
            let job = jobs.pop()
            web::broadcast("/news", job.wait())
        }
    }
}
```

## Speed and more processor cores

`qore run shop --release` is the fast build. One process answers one request at
a time, and most are done in microseconds. `web::workers(0)` before
`web::listen` runs one copy for each core. Copies share the port but not
memory, so `db::` stops with a panic there, and `web::broadcast` reaches the
clients of its own copy. This works on Linux; on Windows there is always one.

A panic ends the process: the client gets `500`, and other clients are
disconnected. With `web::workers`, even `web::workers(1)`, a new copy starts.

## Putting it online

* The server listens to this computer only. Start it with `HOST=0.0.0.0` to let
  others connect, and set `PORT` if the project reads it, as the templates do.
* The server itself has no HTTPS or HTTP/2. Put a proxy such as Caddy or nginx in
  front; Caddy needs one line, `example.com { reverse_proxy localhost:8080 }`, and
  gets the certificate by itself. Requests that your program makes with `http::`
  can use HTTPS.
* Text from visitors belongs into a page only as `.html()`, which makes `<`
  harmless. `json { .. }` and `to_json` escape by themselves.
* Browsers may open WebSockets, and read answers, only from pages of the same
  site. `web::allow("https://example.com")` lets in another one.
* `web::files` never leaves its folder and never shows names that start with a
  dot, but it follows symbolic links that you put there.

Limits: 64 KB of headers, 16 MB for a body or message, 30 seconds to send a
request head, 75 seconds of silence on a kept connection.
