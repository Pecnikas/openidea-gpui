#!/usr/bin/env python3
"""A language server with fixed answers: inlay hints on every `let` and a fixed completion list.

It does no analysis, so it is quiet as soon as it has answered and costs every variant the same."""
import json, re, sys

docs = {}
LET = re.compile(r"\blet (?:mut )?([a-z_][a-z0-9_]*)(?= =)")
ITEMS = [{"label": f"item_{i:03}", "kind": 3, "detail": f"fn(usize) -> Item{i}", "insertText": f"item_{i:03}"} for i in range(200)]


def read():
    size = 0
    while (line := sys.stdin.buffer.readline().strip()):
        if line.lower().startswith(b"content-length:"):
            size = int(line.split(b":")[1])
    return json.loads(sys.stdin.buffer.read(size)) if size else None


def send(message):
    data = json.dumps({"jsonrpc": "2.0", **message}).encode()
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(data) + data)
    sys.stdout.buffer.flush()


def hints(params):
    lines = docs.get(params["textDocument"]["uri"], "").split("\n")
    first, last = params["range"]["start"]["line"], params["range"]["end"]["line"]
    return [
        {"position": {"line": n, "character": m.end(1)}, "label": ": Type", "kind": 1}
        for n in range(first, min(last + 1, len(lines)))
        for m in LET.finditer(lines[n])
    ]


while (msg := read()) is not None:
    method, params = msg.get("method"), msg.get("params") or {}
    if method == "textDocument/didOpen":
        docs[params["textDocument"]["uri"]] = params["textDocument"]["text"]
    elif method == "textDocument/didChange":
        docs[params["textDocument"]["uri"]] = params["contentChanges"][-1]["text"]
    elif method == "exit":
        break
    if "id" not in msg or method is None:
        continue
    result = None
    if method == "initialize":
        result = {
            "capabilities": {
                "textDocumentSync": 1,
                "inlayHintProvider": True,
                "completionProvider": {"triggerCharacters": ["."]},
            },
            "serverInfo": {"name": "fixed-answers"},
        }
    elif method == "textDocument/inlayHint":
        result = hints(params)
    elif method == "textDocument/completion":
        result = {"isIncomplete": False, "items": ITEMS}
    send({"id": msg["id"], "result": result})
