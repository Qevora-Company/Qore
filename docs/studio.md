# Qore Studio

An editor for Qore, and itself a Qore program. The source is in [studio](../studio).

![A website in Qore Studio](studio.png)

## Get it

**Windows (all users)**: use `qore-setup-all-users.exe` when available. It requires administrator approval, installs in `Program Files\Qore`, adds Qore to the machine PATH and includes Studio. Open a new terminal after installation (sign out and back in if needed). The installer removes only its own PATH entry on uninstall. The older per-user installer stays available.

**Windows (current user)**: start `qore-setup.exe` from the
[releases](https://github.com/Qevora-Company/Qore/releases) and choose a folder. It
installs `qore`, Qore Studio, a C compiler (Clang from llvm-mingw) and Git, and needs
no administrator. The setup is not signed yet, so Windows may say that it protected
your PC: "More info" shows the button that starts it anyway. Compare its SHA-256 with
the one on the release page if you want to be sure that it is the right file.
"Open in Qore Studio" is then also in the menu of every folder.

**Linux and macOS**: unpack the release and start `qore-studio`. You need `cc` and
`git`, and Chrome, Chromium or Edge for a window of its own. Without one of these,
Studio opens in your usual browser.

**From source**: `cargo build --release`, then `cd studio` and
`../target/release/qore run main.qore` with `QORE=../target/release/qore`.

## Use it

* **Start page**: say what you want and Veyra builds it, or make an empty website, API
  or program, open a folder, or clone a repository.
* **Run** with F5. A website opens in the preview next to your code. It loads again
  when you change a page or a style, and starts again when you change the program and
  it has no errors. The arrow next to Run has full speed, tests, and a build to share.
* **Errors** stand at the end of their line. **Repair** applies what Qore suggests.
* **Play buttons** next to `main` and to each test run just that. A test's turns green or
  red.
* **Names**: completion has your own functions, types and fields. Ctrl click or F12 goes
  to where a name is declared, and the line above the code shows where you are.
* **Requests** lists the addresses that your program answers, sends one, and shows the
  answer and how long it took.
* **Find files, names and commands** with Ctrl P. Ctrl J and Ctrl B hide the lower and the
  right part.
* **Website parts** has blocks for pages, and adds a page with its route.
* The line under the output is for commands, or for what your program asks.
* Files are saved while you write.

## Veyra

Veyra sees the errors that Qore finds, and what a program says when it stops. Once you
pause, it shows them and asks: **Run the fixer**, **Ask Veyra to repair it**, or
**No, leave it**. Nothing changes before you answer.

The fixer is part of Qore. It works without an account and without the internet. For
the rest, connect your Veyra account. Studio then sends your question, the open file, up
to two files with errors, the names of the files in the project, the errors, and the
end of the output to the Veyra site. Veyra answers with whole files; you see the
difference, and choose whether to write it. **Undo** takes back everything that was
written for that answer. Select code to have it explained, changed or tested, or press
Ctrl I where something should be written. Studio also sends the names that the other
files declare.

## GitHub

Connect GitHub to see your repositories, clone one, or put a project in a new one. The
panel commits, pulls, pushes, makes branches and shows what changed. **Change** sends
the project to another repository. Studio uses Git, so everything also works from a
terminal.

You sign in on the Veyra site, which asks GitHub for access to your repositories. The
key stays on this computer: in the settings folder (`%APPDATA%\Qore Studio`,
`~/.config/qore-studio` or `~/Library/Application Support/Qore Studio`), readable for
your user account. It is not encrypted there. **Settings** removes it.

## Plugins

GitHub and Veyra are plugins that you can switch off. More come from repositories on
GitHub, with a `plugin.json` and a script, here `main.js`:

```json
{ "name": "Hello", "about": "Says hello.", "by": "You", "script": "main.js" }
```

```js
export default (studio) => {
  studio.command("Say hello", () => studio.toast("Hello from " + studio.file()));
};
```

| `studio.` | |
|---|---|
| `command(name, act)` | adds a command to Ctrl P |
| `block({ name, art, html })` | adds a website part; `art` is SVG for its picture |
| `theme({ "--red": "#0af" })` | changes colors |
| `file()`, `text()`, `selection()` | what is open |
| `insert(text)`, `open(path, line)` | write at the cursor, open a file |
| `run(mode)`, `ask(words)`, `toast(words)` | run, ask Veyra, show a message |

A plugin can do whatever Studio can, such as change your files. Add only those that you
trust; Studio asks first.

## How it is made

`main.qore` is a web server on this computer that only the window can use: each start has
a new random key, and pages from other sites are refused. On Windows the window is
Studio's own and shows the page with WebView2, a part of Windows 10 and 11. Without it,
and on other systems, the window is Edge or Chrome without its bars. Slow work, such as a clone or a question to Veyra, runs in tasks. When
the window closes, the program ends.

## Obsidian and compiler controls

Choose Obsidian under Settings or switch to an existing theme. Compact mode and animation controls reduce interface overhead; system reduced-motion preferences are respected. Toggle live diagnostics, optimized runs and mixed QHTML pages independently. Run still checks code when live diagnostics are off. Studio is compiled from Qore and retains its native Windows WebView2 window, without Electron.

Create a `.qhtml` file and Run it for rendered markup in Output. Mixed files use HTML syntax highlighting; generated diagnostic spans cannot safely be applied to them yet. See [QHTML](qhtml.md) for browser output and module integration.

## Universal source editor (preview)

Open, edit, create and search any UTF-8 text file, regardless of extension, including extensionless files. Binary, unreadable, malformed UTF-8, and oversized files are rejected. The editor uses full existing Qore/HTML/CSS/JavaScript/TypeScript/JSON/Markdown parsers and lightweight highlighting for Rust, C/C++, C#, Python, Java, Go, PHP, shell, SQL, configuration and more; unknown types use plain text. This does not compile other languages or import VS Code extensions. Studio's existing local plugin system works separately.

The text editor reads up to 2 MB per file. Search scans at most 32 MB per request and up to 500 KB per file, with 300 results. Nothing about opening other source types adds dependencies to Qore-generated executables.

## Compiler developer commands

Open the command palette for Format Qore file, Lint Qore project and Generate Qore reference. Studio saves the open buffers before running the native compiler CLI with fixed arguments, never through a shell for these commands. Format changes the active .qore file, then refreshes the editor and checks it. Lint and generated documentation are shown in Output. The commands require a Qore CLI build that includes the new developer tools.
