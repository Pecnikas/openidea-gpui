#!/usr/bin/env python3
"""An lldb-dap that starts the program outside its own process group and can leave before the program does.

FAKE_DAP_DIR gets a file `launched-<pid>` per program; the adapter exits once `end-<pid>` is there.
"""
import json
import os
import subprocess
import sys
import threading
import time

seq = 0
lock = threading.Lock()


def send(message):
    global seq
    with lock:
        seq += 1
        body = json.dumps({"seq": seq, **message}).encode()
        sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
        sys.stdout.buffer.flush()


def reply(request, body=None):
    send({"type": "response", "request_seq": request["seq"], "command": request["command"], "success": True,
          "body": body or {}})


def leave_when_told(pid):
    while not os.path.exists(os.path.join(os.environ["FAKE_DAP_DIR"], f"end-{pid}")):
        time.sleep(0.02)
    os._exit(0)


launch = None
while True:
    size = 0
    while (line := sys.stdin.buffer.readline()).strip():
        name, value = line.split(b":", 1)
        if name.lower() == b"content-length":
            size = int(value)
    if not line:
        break
    request = json.loads(sys.stdin.buffer.read(size))
    command = request["command"]
    if command == "initialize":
        reply(request, {"supportsConfigurationDoneRequest": True})
    elif command == "launch":
        launch = request
        program = subprocess.Popen([request["arguments"]["program"]], start_new_session=True,
                                   stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        send({"type": "event", "event": "process", "body": {"name": "program", "systemProcessId": program.pid}})
        send({"type": "event", "event": "initialized"})
        open(os.path.join(os.environ["FAKE_DAP_DIR"], f"launched-{program.pid}"), "w").close()
        threading.Thread(target=leave_when_told, args=(program.pid,), daemon=True).start()
    elif command == "configurationDone":
        reply(request)
        reply(launch)
    elif command == "threads":
        reply(request, {"threads": [{"id": 1, "name": "main"}]})
    else:
        reply(request)
