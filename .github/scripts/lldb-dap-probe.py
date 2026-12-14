"""Temporary (cloud-tests/windows-tests only): which initCommands a Windows lldb-dap launch survives."""
import json
import os
import queue
import subprocess
import tempfile
import threading
import time


def start():
    p = subprocess.Popen(["lldb-dap"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    q, err = queue.Queue(), []

    def read():
        f = p.stdout
        while True:
            header = b""
            while not header.endswith(b"\r\n\r\n"):
                c = f.read(1)
                if not c:
                    q.put(None)
                    return
                header += c
            n = int(header.split(b"Content-Length:")[1].split(b"\r\n")[0])
            q.put(json.loads(f.read(n)))

    threading.Thread(target=read, daemon=True).start()
    threading.Thread(target=lambda: err.extend(p.stderr.read().decode(errors="replace").splitlines()),
                     daemon=True).start()
    return p, q, err


def send(p, seq, command, arguments):
    body = json.dumps({"seq": seq, "type": "request", "command": command, "arguments": arguments}).encode()
    try:
        p.stdin.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
        p.stdin.flush()
    except OSError:
        pass


def until(q, seen, done, timeout):
    end = time.time() + timeout
    while time.time() < end:
        try:
            m = q.get(timeout=max(0.01, end - time.time()))
        except queue.Empty:
            return "timeout"
        if m is None:
            return "closed"
        seen.append(m)
        if done(m):
            return "ok"
    return "timeout"


def case(name, program, init_commands):
    p, q, err = start()
    seen, stages = [], []
    send(p, 1, "initialize", {"clientID": "probe", "adapterID": "lldb-dap", "pathFormat": "path",
                              "linesStartAt1": True, "columnsStartAt1": True})
    stages.append(("initialize", until(q, seen, lambda m: m.get("command") == "initialize", 30)))
    send(p, 2, "launch", {"program": program, "initCommands": init_commands})
    stages.append(("launch", until(q, seen, lambda m: m.get("event") == "initialized" or
                                   (m.get("command") == "launch" and not m.get("success")), 60)))
    if stages[-1][1] != "closed":
        send(p, 3, "configurationDone", {})
        stages.append(("run", until(q, seen, lambda m: m.get("event") in ("exited", "terminated"), 60)))
    send(p, 4, "disconnect", {"terminateDebuggee": True})
    try:
        code = p.wait(timeout=15)
        code = f"{code} (0x{code & 0xFFFFFFFF:08X})"
    except subprocess.TimeoutExpired:
        p.kill()
        code = "still running (killed)"
    time.sleep(0.5)
    print(f"== {name}: {stages}, exit {code}")
    for m in seen:
        if m.get("type") == "event" and m.get("event") == "output":
            text = m["body"].get("output", "")
            if text.strip():
                print(f"   output[{m['body'].get('category')}]: {text.rstrip()[:300]}")
        elif m.get("type") == "response" and not m.get("success"):
            print(f"   failed {m.get('command')}: {m.get('message')} {json.dumps(m.get('body'))[:300]}")
    for line in err[-15:]:
        print(f"   stderr: {line[:300]}")
    if os.path.exists(MARKS):
        with open(MARKS) as f:
            print("   marks: " + " | ".join(f.read().splitlines()))
        os.remove(MARKS)
    print(flush=True)


def py_string(s):
    return "'" + s.replace("\\", "\\\\").replace("'", "\\'") + "'"


work = tempfile.mkdtemp()
MARKS = os.path.join(work, "marks.txt").replace("\\", "/")
os.makedirs(os.path.join(work, "src"))
with open(os.path.join(work, "Cargo.toml"), "w") as f:
    f.write('[package]\nname = "probe"\nversion = "0.1.0"\nedition = "2021"\n')
with open(os.path.join(work, "src", "main.rs"), "w") as f:
    f.write('fn main() {\n    let v = vec![1, 2, 3];\n    println!("{}", v.len());\n}\n')
subprocess.run(["cargo", "build", "--quiet"], cwd=work, check=True)
program = os.path.join(work, "target", "debug", "probe.exe")
sysroot = subprocess.run(["rustc", "--print", "sysroot"], capture_output=True, text=True).stdout.strip()
lookup = os.path.join(sysroot, "lib", "rustlib", "etc", "lldb_lookup.py")
subprocess.run(["lldb-dap", "--version"])
importing = f'command script import "{lookup}"'
guard = "all(any(hasattr(getattr(lldb, c), n) for c in dir(lldb) if c.startswith('SB')) for n in ['GetSyntheticValue'])"
mark = lambda t: f"open('{MARKS}', 'a').write({t!r} + chr(10))"
guarded = f"script if {guard}: lldb.debugger.HandleCommand({py_string(importing)})"
check = (f"script r = lldb.SBCommandReturnObject(); s = lldb.debugger.GetCommandInterpreter().HandleCommand('type category list', r); "
         f"open('{MARKS}', 'a').write(' / '.join(l for l in r.GetOutput().splitlines() if 'Rust' in l) + chr(10))")


def fixed(path):
    c = py_string(f'command script import "{path}"')
    return (f"script if {guard}: ci = lldb.debugger.GetCommandInterpreter(); r = lldb.SBCommandReturnObject(); "
            f"None if ci.HandleCommand({c}, r) != lldb.eReturnStatusFailed else print(r.GetError(), end='')")


# Attach, then disconnect without ending the program: is it still running afterwards?
os.makedirs(os.path.join(work, "sleeper", "src"))
with open(os.path.join(work, "sleeper", "Cargo.toml"), "w") as f:
    f.write('[package]\nname = "sleeper"\nversion = "0.1.0"\nedition = "2021"\n')
with open(os.path.join(work, "sleeper", "src", "main.rs"), "w") as f:
    f.write('fn tick(i: u64) -> u64 {\n    (i * 3) % 1000\n}\n\nfn main() {\n    let mut i = 0;\n    loop {\n'
            '        i = std::hint::black_box(tick(i + 1));\n        std::thread::sleep(std::time::Duration::from_millis(20));\n    }\n}\n')
subprocess.run(["cargo", "build", "--quiet"], cwd=os.path.join(work, "sleeper"), check=True)
sleeper = os.path.join(work, "sleeper", "target", "debug", "sleeper.exe")


def attach(name, breakpoint, clear, cont, kill=False):
    target = subprocess.Popen([sleeper])
    time.sleep(0.5)
    p, q, err = start()
    seen, stages = [], []
    send(p, 1, "initialize", {"clientID": "probe", "adapterID": "lldb-dap", "pathFormat": "path",
                              "linesStartAt1": True, "columnsStartAt1": True})
    stages.append(("initialize", until(q, seen, lambda m: m.get("command") == "initialize", 30)))
    send(p, 2, "attach", {"pid": target.pid})
    stages.append(("attach", until(q, seen, lambda m: m.get("event") == "initialized" or
                                   (m.get("command") == "attach" and not m.get("success")), 60)))
    source = {"path": os.path.join(work, "sleeper", "src", "main.rs")}
    if breakpoint:
        send(p, 3, "setBreakpoints", {"source": source, "breakpoints": [{"line": 2}]})
        stages.append(("breakpoint", until(q, seen, lambda m: m.get("command") == "setBreakpoints", 30)))
    send(p, 4, "configurationDone", {})
    stages.append(("configured", until(q, seen, lambda m: m.get("command") == "configurationDone", 30)))
    if breakpoint:
        stages.append(("stopped", until(q, seen, lambda m: m.get("event") == "stopped", 30)))
    else:
        send(p, 5, "pause", {"threadId": 0})
        stages.append(("stopped", until(q, seen, lambda m: m.get("event") == "stopped", 30)))
    if clear:
        send(p, 6, "setBreakpoints", {"source": source, "breakpoints": []})
        stages.append(("cleared", until(q, seen, lambda m: m.get("command") == "setBreakpoints" and m.get("request_seq") == 6, 30)))
    if cont:
        send(p, 7, "continue", {"threadId": 0})
        stages.append(("continued", until(q, seen, lambda m: m.get("command") == "continue", 30)))
    send(p, 8, "disconnect", {"terminateDebuggee": False})
    stages.append(("disconnect", until(q, seen, lambda m: m.get("command") == "disconnect", 15)))
    if kill:
        p.kill()
    try:
        code = p.wait(timeout=15)
        code = f"{code} (0x{code & 0xFFFFFFFF:08X})"
    except subprocess.TimeoutExpired:
        p.kill()
        code = "still running (killed)"
    time.sleep(2)
    alive = target.poll() is None
    gone = "" if alive else f" (exit {target.returncode} = 0x{target.returncode & 0xFFFFFFFF:08X})"
    print(f"== attach, {name}: {stages}, adapter exit {code}; program alive 2 s after: {alive}{gone}")
    for m in seen:
        if m.get("type") == "event" and m.get("event") in ("output", "exited", "terminated", "stopped"):
            print(f"   event {m.get('event')}: {json.dumps(m.get('body'))[:200]}")
        elif m.get("type") == "response" and not m.get("success"):
            print(f"   failed {m.get('command')}: {m.get('message')}")
    for line in err[-15:]:
        print(f"   stderr: {line[:300]}")
    if alive:
        target.kill()
    print(flush=True)


attach("paused, adapter killed at the answer", False, False, False, kill=True)
attach("at a breakpoint, adapter killed at the answer", True, False, False, kill=True)
attach("at a breakpoint, cleared, adapter killed at the answer", True, True, False, kill=True)
attach("at a breakpoint, adapter left to exit", True, False, False)
