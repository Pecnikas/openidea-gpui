#!/usr/bin/env python3
"""A stdio MCP server (newline-delimited JSON-RPC) for the agent MCP tests: it offers two tools,
`echo` and `add`, and answers `initialize`, `tools/list` and `tools/call`. Every message it
receives goes to FAKE_MCP_LOG when set.
"""
import json
import os
import sys

LOG = os.environ.get("FAKE_MCP_LOG")
TOOLS = [
    {"name": "echo", "description": "Echoes its text", "inputSchema": {
        "type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]}},
    {"name": "add", "description": "Adds two numbers", "inputSchema": {
        "type": "object", "properties": {"a": {"type": "number"}, "b": {"type": "number"}}}},
]


def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


for line in sys.stdin:
    if not line.strip():
        continue
    message = json.loads(line)
    if LOG:
        with open(LOG, "a") as f:
            f.write(json.dumps(message) + "\n")
    method, id = message.get("method"), message.get("id")
    if id is None:
        continue
    if method == "initialize":
        result = {"protocolVersion": message["params"].get("protocolVersion", "2025-06-18"),
                  "capabilities": {"tools": {}}, "serverInfo": {"name": "fake-mcp", "version": "0.1.0"}}
    elif method == "tools/list":
        result = {"tools": TOOLS}
    elif method == "tools/call":
        args = message["params"].get("arguments") or {}
        if message["params"]["name"] == "echo":
            text = args.get("text", "")
        else:
            text = str(args.get("a", 0) + args.get("b", 0))
        result = {"content": [{"type": "text", "text": text}]}
    elif method == "ping":
        result = {}
    else:
        send({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "not supported"}})
        continue
    send({"jsonrpc": "2.0", "id": id, "result": result})
