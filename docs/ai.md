# AI in Qore

AI is part of the library: `ai::` asks language models, runs agents that use
functions of your program, and learns from examples without any server.
`qore new helper --agent` makes a working agent. [Library](library.md) lists
every function; `qore library ai::` prints them in the terminal.

## Which AI

| You want | Do |
|---|---|
| A free AI on your own computer | Install [Ollama](https://ollama.com) and get a model, such as `ollama pull qwen3`. Qore finds it. |
| Veyra | Set `AI_KEY` to your Veyra key, which starts with `qv_`. |
| Any other | Set `AI_URL`, `AI_MODEL` and `AI_KEY`, or call `ai::connect(server, model, key)`. |

Any server with the widespread `/chat/completions` interface should work. The
address ends before that part, as in `https://api.openai.com/v1`. Keep keys out
of your code. Qore sends a key only over `https://` or to your own computer.

## Ask

```qore
print(ai::ask("Name three rivers in Africa."))

let order = ai::fill("Two large pizzas to Nile Street 5", "what: str, count: int, street?: str")
print(order.json_int("count", 1))
```

`ai::ask` gives an empty text if it failed, and `ai::error()` says why.
`ai::fill` gives JSON that has your fields with the right types. If the AI gets
them wrong, Qore tells it what was wrong and asks again, up to three tries. The
types are `str`, `int`, `float` and `bool`, and `?` marks a field that may be
missing. The values can still be untrue: an AI makes mistakes.

## Agents

An agent is an AI that can use functions of your program. The loop looks like
that of a web server:

```qore
fn main() {
    ai::role("You help a shop. Be brief.")
    ai::tool("price", "The price of a product in dollars", "product: str")

    ai::say("What does tea cost?")
    while ai::next() {
        if ai::wants("price") {
            let product = ai::input().json_get("product")
            ai::give(if product == "tea" { "4" } else { "We do not sell that." })
        }
    }
    print(ai::answer())
}
```

What Qore takes care of:

* The AI can only ask for tools that you declared. Anything else is refused
  before your program sees it, and so is input without the declared fields.
* It stops after 20 steps for one message. `ai::steps(5)` changes that.
* When the server is busy, it tries again up to three times.
* `ai::tokens()` counts what was used.

What you take care of: the input of a tool is like input of a stranger. A web
page or mail that the AI reads can talk it into something. Check paths and
amounts, and ask the person before anything that cannot be undone.

## Chats on a website

A request to an AI takes seconds, and a Qore server does one thing at a time.
So let a task do it. Each task has its own role, tools and talk:

```qore
fn reply(history: text, message: text) -> text {
    ai::role("You are a friendly guide.")
    ai::resume(history)
    ai::say(message)
    while ai::next() { }
    json { answer: ai::answer(), error: ai::error(), talk: ai::talk() }
}
```

Start it with `spawn reply(..)`, and look with `.done()` when `web::tick()` is
true. Keep `talk` on the server, in `db::`. A browser that could send it back
could put words into the mouth of the AI.

## Learn from examples

```qore
ai::teach("win money now", "spam")
ai::teach("lunch tomorrow?", "friend")
print(ai::guess("free money"))   // spam
print(ai::sure())                // from 0.0 to 1.0
```

This needs no internet, no key and no model. It counts which words, and pairs of
words, each label had (a naive Bayes classifier), so it sorts messages, mails or
questions into groups that you choose. A few dozen examples for each label are a
good start. It does not understand meaning: a word it never saw says nothing.
Languages without spaces between words, such as Chinese, do not work well.
`ai::save` and `ai::load` keep what it learned.

`examples/ai/neurons.qore` is a neural network written in Qore alone.

## Not there yet

* Answers arrive whole, not word by word.
* No pictures, sound or embeddings.
* `curl` has to be there. Windows, macOS and most Linux systems have it.
