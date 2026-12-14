"""Temporary (cloud-tests/windows-tests only): how the image's lldb-dap and lldb run Python commands."""
import json
import os
import subprocess


def frame(seq, command, arguments):
    body = json.dumps({"seq": seq, "type": "request", "command": command, "arguments": arguments}).encode()
    return b"Content-Length: %d\r\n\r\n" % len(body) + body


def show(name, run):
    try:
        p = run()
        code, out, err = p.returncode, p.stdout, p.stderr
        code = f"{code} (0x{code & 0xFFFFFFFF:08X})"
    except subprocess.TimeoutExpired as e:
        code, out, err = "timeout", e.stdout or b"", e.stderr or b""
    print(f"== {name}: exit {code}")
    print("stdout:", out.decode(errors="replace")[-2500:])
    print("stderr:", err.decode(errors="replace")[-2500:], flush=True)


def dap(name, init_commands):
    program = os.path.join(os.environ["SystemRoot"], "System32", "whoami.exe")
    requests = [
        frame(1, "initialize", {"clientID": "probe", "adapterID": "lldb-dap", "pathFormat": "path",
                                "linesStartAt1": True, "columnsStartAt1": True}),
        frame(2, "launch", {"program": program, "initCommands": init_commands}),
        frame(3, "configurationDone", {}),
    ]
    show(f"lldb-dap {name}", lambda: subprocess.run(["lldb-dap"], input=b"".join(requests), capture_output=True,
                                                    timeout=60))


def cli(name, *args):
    show(f"lldb {name}", lambda: subprocess.run(["lldb", *args], capture_output=True, timeout=60))


sysroot = subprocess.run(["rustc", "--print", "sysroot"], capture_output=True, text=True).stdout.strip()
lookup = os.path.join(sysroot, "lib", "rustlib", "etc", "lldb_lookup.py")
print("lldb_lookup.py:", lookup, os.path.isfile(lookup))
cli("-P", "-P")
cli("script sys", "-b", "-o", "script import sys; print(sys.version); print(sys.prefix); print(sys.path)")
cli("import lookup", "-b", "-o", f'command script import "{lookup}"')
dap("no initCommands", [])
dap("script print", ["script print(1)"])
dap("script sys", ["script import sys; print(sys.version); print(sys.prefix)"])
dap("import lookup", [f'command script import "{lookup}"'])
