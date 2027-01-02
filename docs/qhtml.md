# QHTML: mixed Qore and HTML (preview)

A `.qhtml` file combines static markup, browser CSS/JavaScript, and compiled Qore. Qore executes at native speed; it does not interpret PHP, React or JavaScript on the server.

```html
<?qore let name = "Qevora" ?>
<h1>Hello, <?= name ?></h1>
<?qore for n in 0..3 { ?>
<p>Item <?= n ?></p>
<?qore } ?>
```

- `<?qore ... ?>` contains Qore statements inside the render function.
- `<?= expression ?>` evaluates once and HTML-escapes its text.
- Ordinary markup, CSS and browser JavaScript are copied literally.
- Use interpolation only in HTML text or quoted, non-executable HTML attributes, not JavaScript, CSS, URLs or event handlers; those contexts require their own validation/escaping.
- Templates are trusted native programs. Do not run templates from untrusted users.

```sh
qore check examples/hello.qhtml
qore run examples/hello.qhtml > hello.html
qore build examples/hello.qhtml --release
qore page examples/hello.qhtml > hello_page.qore
```

The last command emits a reusable `pub fn render() -> text` module for an existing Qore web application. Add `mod hello_page`, then use `web::html(hello_page::render())`. Regenerate that module when the template changes. Direct package imports of .qhtml are not implemented yet.

Set environment variable `QORE_QHTML=0` to disable this feature. Existing .qore source and generated programs are unchanged. Diagnostics currently refer to generated source positions, and automatic repairs are disabled for .qhtml to avoid corrupting templates. Reserved generated names begin with `__qhtml_`. Page input is limited to 512 KiB.
