#!/usr/bin/env python3
"""A scripted ACP agent (newline-delimited JSON-RPC on stdio) for the Agent window's tests.

Each prompt streams a reply in two chunks, then asks permission to run `echo hi`: allowed, the
tool call completes with its output and the agent says "Done."; rejected, the tool call fails
and the agent reports the denial. Every message it receives goes to FAKE_ACP_LOG when set.
"""
import json
import os
import sys

LOG = os.environ.get("FAKE_ACP_LOG")
next_id = 1000


def log(message):
    if LOG:
        with open(LOG, "a") as f:
            f.write(json.dumps(message) + "\n")


def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def update(session, body):
    send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session, "update": body}})


def say(session, text):
    update(session, {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}})


def read():
    line = sys.stdin.readline()
    if not line:
        sys.exit(0)
    message = json.loads(line)
    log(message)
    return message


def answer(message):
    """Answers a request that is not a prompt."""
    method = message.get("method")
    if "id" not in message or method is None:
        return
    if method == "initialize":
        result = {
            "protocolVersion": 1,
            "agentCapabilities": {"loadSession": True, "promptCapabilities": {"image": True, "embeddedContext": True}},
            "authMethods": [],
        }
    elif method == "session/new":
        result = {"sessionId": "scripted-1"}
    elif method in ("session/load", "session/resume"):
        result = {}
    else:
        send({"jsonrpc": "2.0", "id": message["id"], "error": {"code": -32601, "message": "not supported"}})
        return
    send({"jsonrpc": "2.0", "id": message["id"], "result": result})


def ask(session):
    """Asks to run `echo hi`; returns the chosen option id (None when cancelled)."""
    global next_id
    next_id += 1
    asked = next_id
    send({
        "jsonrpc": "2.0",
        "id": asked,
        "method": "session/request_permission",
        "params": {
            "sessionId": session,
            "toolCall": {"toolCallId": "t1", "title": "Run echo hi", "kind": "execute",
                         "rawInput": {"command": "echo hi"}},
            "options": [
                {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                {"optionId": "reject", "name": "Deny", "kind": "reject_once"},
            ],
        },
    })
    while True:
        message = read()
        if message.get("id") == asked and "method" not in message:
            outcome = (message.get("result") or {}).get("outcome") or {}
            return outcome.get("optionId") if outcome.get("outcome") == "selected" else None
        answer(message)


def prompt(message):
    session = message["params"]["sessionId"]
    say(session, "Hello from ")
    say(session, "the scripted agent.")
    update(session, {"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Run echo hi", "kind": "execute",
                     "status": "pending", "rawInput": {"command": "echo hi"}})
    if ask(session) == "allow":
        update(session, {"sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed",
                         "content": [{"type": "content", "content": {"type": "text", "text": "hi"}}],
                         "rawOutput": "hi"})
        say(session, " Done.")
    else:
        update(session, {"sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "failed"})
        say(session, " The user denied running echo hi.")
    send({"jsonrpc": "2.0", "id": message["id"], "result": {"stopReason": "end_turn"}})


while True:
    message = read()
    if message.get("method") == "session/prompt":
        prompt(message)
    else:
        answer(message)
