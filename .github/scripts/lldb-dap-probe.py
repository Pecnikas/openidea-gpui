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
case("python runs", program, [f"script {mark('ran')}"])
case("the guard alone", program, [f"script {mark('a')}; ok = {guard}; {mark('b')}; open('{MARKS}', 'a').write(str(ok) + chr(10))"])
case("nested HandleCommand('version')", program,
     [f"script {mark('a')}; lldb.debugger.HandleCommand('version'); {mark('b')}"])
case("nested HandleCommand(import)", program,
     [f"script {mark('a')}; lldb.debugger.HandleCommand({py_string(importing)}); {mark('b')}"])
case("nested SBCommandInterpreter.HandleCommand(import)", program,
     [f"script {mark('a')}; r = lldb.SBCommandReturnObject(); "
      f"lldb.debugger.GetCommandInterpreter().HandleCommand({py_string(importing)}, r); "
      f"open('{MARKS}', 'a').write('b ' + str(r.Succeeded()) + ' ' + str(r.GetError()) + chr(10))"])
case("the IDE's guarded line", program, [guarded])
wrapper = os.path.join(work, "openidea_rust_formatters.py")
with open(wrapper, "w") as f:
    f.write("import lldb\n\n\ndef __lldb_init_module(debugger, internal_dict):\n"
            f"    {mark('a')}\n"
            f"    if {guard}:\n"
            f"        debugger.HandleCommand({py_string(importing)})\n"
            f"    {mark('b')}\n")
case("a module that checks and imports", program, [f'command script import "{wrapper}"',
                                                   f"script {mark('c')}; open('{MARKS}', 'a').write(str(lldb.debugger.GetCategory('Rust').IsValid()) + chr(10))"])
case("import, then disable the category without the API", program,
     [importing, f"script lldb.debugger.GetCategory('Rust').SetEnabled({guard}); {mark('done')}"])
