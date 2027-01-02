"""Exercise the packaged Qore CLI using framed JSON-RPC, without an editor."""
import json
import pathlib
import subprocess
import sys


def frames(data):
    while data:
        header, sep, rest = data.partition(b"\r\n\r\n")
        if not sep:
            raise AssertionError("missing LSP frame separator")
        size = int(header.split(b":", 1)[1].strip())
        assert len(rest) >= size
        yield json.loads(rest[:size])
        data = rest[size:]


def encode(message):
    body = json.dumps(message, ensure_ascii=False).encode("utf-8")
    return b"Content-Length: %d\r\n\r\n" % len(body) + body


def main():
    if len(sys.argv) != 2:
        raise SystemExit("usage: lsp_smoke.py <qore executable>")
    uri = "file:///unsaved-😀.qore"

    def request(method, **extra):
        return {"jsonrpc": "2.0", "method": method, **extra}

    commands = [
        request("initialize", id=1, params={}),
        request("initialized"),
        request("textDocument/didOpen", params={"textDocument": {
            "uri": uri, "version": 1, "text": "fn main() { print(no_such_variable) }",
        }}),
        request("textDocument/didChange", params={
            "textDocument": {"uri": uri, "version": 2},
            "contentChanges": [{"text": 'fn main() { print("😀") }'}],
        }),
        request("textDocument/documentSymbol", id=2, params={"textDocument": {"uri": uri}}),
        request("workspace/symbol", id=4, params={"query": "MAIN"}),
        request("shutdown", id=3),
        request("exit"),
    ]
    result = subprocess.run(
        [str(pathlib.Path(sys.argv[1]).resolve()), "lsp"],
        input=b"".join(encode(x) for x in commands),
        capture_output=True, timeout=60, check=True,
    )
    replies = list(frames(result.stdout))
    assert len(replies) == 6, replies
    assert replies[0]["result"]["capabilities"]["documentSymbolProvider"]
    assert replies[1]["params"]["diagnostics"]
    assert replies[2]["params"]["diagnostics"] == []
    assert replies[3]["result"][0]["name"] == "main"
    assert replies[4]["result"][0]["name"] == "main"
    assert replies[5]["result"] is None
    print("Qore LSP packaged CLI smoke passed")


if __name__ == "__main__":
    main()
