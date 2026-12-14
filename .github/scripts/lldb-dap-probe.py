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


# Stop at a breakpoint and read the variables, with and without the formatters.
coll = os.path.join(work, "coll")
os.makedirs(os.path.join(coll, "src"))
with open(os.path.join(coll, "Cargo.toml"), "w") as f:
    f.write('[package]\nname = "coll"\nversion = "0.1.0"\nedition = "2021"\n')
main_rs = os.path.join(coll, "src", "main.rs")
with open(main_rs, "w") as f:
    f.write('use std::collections::HashMap;\n\nfn main() {\n    let v = vec![String::from("a"), String::from("b")];\n'
            '    let mut m = HashMap::new();\n    m.insert(String::from("one"), 1);\n    let o = Some(5);\n'
            '    println!("{} {} {:?}", v.len(), m.len(), o);\n}\n')
subprocess.run(["cargo", "build", "--quiet"], cwd=coll, check=True)
coll_exe = os.path.join(coll, "target", "debug", "coll.exe")


def variables(name, init_commands, exe=None, src=None, line=8):
    p, q, err = start()
    seen, stages = [], []
    t0 = time.time()
    def ask(seq, command, arguments, timeout=30):
        send(p, seq, command, arguments)
        r = until(q, seen, lambda m: m.get("type") == "response" and m.get("request_seq") == seq, timeout)
        resp = next((m for m in reversed(seen) if m.get("type") == "response" and m.get("request_seq") == seq), None)
        stages.append((command, r if resp is None else ("ok" if resp.get("success") else "error: " + str(resp.get("message"))),
                       round(time.time() - t0, 1)))
        return resp
    ask(1, "initialize", {"clientID": "probe", "adapterID": "lldb-dap", "pathFormat": "path",
                          "linesStartAt1": True, "columnsStartAt1": True})
    send(p, 2, "launch", {"program": exe or coll_exe, "initCommands": init_commands, "cwd": coll})
    stages.append(("launch", until(q, seen, lambda m: m.get("event") == "initialized" or
                                   (m.get("command") == "launch" and not m.get("success")), 60)))
    ask(3, "setBreakpoints", {"source": {"path": src or main_rs}, "breakpoints": [{"line": line}]})
    ask(4, "configurationDone", {})
    stages.append(("stopped", until(q, seen, lambda m: m.get("event") == "stopped", 60), round(time.time() - t0, 1)))
    stopped = next((m for m in seen if m.get("event") == "stopped"), None)
    out = []
    if stopped:
        tid = stopped["body"].get("threadId")
        st = ask(5, "stackTrace", {"threadId": tid, "startFrame": 0, "levels": 20})
        frames = (st or {}).get("body", {}).get("stackFrames", [])
        out.append("frames: " + "; ".join(f"{f.get('name')}:{f.get('line')}" for f in frames[:3]))
        if frames:
            sc = ask(6, "scopes", {"frameId": frames[0]["id"]})
            scopes = (sc or {}).get("body", {}).get("scopes", [])
            if scopes:
                vs = ask(7, "variables", {"variablesReference": scopes[0]["variablesReference"]}, 60)
                seq = 8
                for v in (vs or {}).get("body", {}).get("variables", []):
                    out.append(f"{v.get('name')} = {v.get('value')} : {v.get('type')}")
                    if v.get("variablesReference") and seq < 12:
                        kids = ask(seq, "variables", {"variablesReference": v["variablesReference"]}, 60)
                        seq += 1
                        out.append("  " + ", ".join(f"{k.get('name')}={k.get('value')}" for k in (kids or {}).get("body", {}).get("variables", [])[:4]))
    send(p, 20, "disconnect", {"terminateDebuggee": True})
    try:
        code = p.wait(timeout=15)
        code = f"{code} (0x{code & 0xFFFFFFFF:08X})"
    except subprocess.TimeoutExpired:
        p.kill()
        code = "still running (killed)"
    time.sleep(0.5)
    print(f"== variables, {name}: {stages}, exit {code}")
    for line in out:
        print(f"   {line[:300]}")
    for m in seen:
        if m.get("type") == "event" and m.get("event") == "output" and m["body"].get("category") != "console":
            print(f"   output[{m['body'].get('category')}]: {m['body'].get('output', '').rstrip()[:300]}")
    for line in err[-15:]:
        print(f"   stderr: {line[:300]}")
    print(flush=True)


simple = os.path.join(work, "simple")
os.makedirs(os.path.join(simple, "src"))
with open(os.path.join(simple, "Cargo.toml"), "w") as f:
    f.write('[package]\nname = "simple"\nversion = "0.1.0"\nedition = "2021"\n')
simple_rs = os.path.join(simple, "src", "main.rs")
with open(simple_rs, "w") as f:
    f.write('fn main() {\n    let a: i32 = 1;\n    let b: i32 = a + 2;\n    println!("{}", a + b);\n}\n')
subprocess.run(["cargo", "build", "--quiet"], cwd=simple, check=True)
variables("i32 locals, no formatters", [], os.path.join(simple, "target", "debug", "simple.exe"), simple_rs, 4)
c_src = os.path.join(work, "hello.c")
with open(c_src, "w") as f:
    f.write('#include <stdio.h>\n\nint main(void) {\n    int a = 1;\n    int b = a + 2;\n    printf("%d\\n", a + b);\n    return 0;\n}\n')
c_exe = os.path.join(work, "hello.exe")
print("clang:", subprocess.run(["clang", "-g", "-O0", c_src, "-o", c_exe], capture_output=True, text=True).returncode, flush=True)
if os.path.exists(c_exe):
    variables("C, no formatters", [], c_exe, c_src, 6)
