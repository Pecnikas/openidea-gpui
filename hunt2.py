"""hunt2.py <exe> <work> <shots> [name...]: Ctrl+C, hard files, size, rest, restart."""
import json, os, re, shutil, subprocess, sys, time
from pathlib import Path
import hunt
from hunt import Hunt, copy, crlf_only, procs
from scenes import exe, work, shots
from ide import Ide
from gui import Gui


def ctrlc():
    def prepare(root):
        (root / "zzloop.py").write_text("import time\nwhile True:\n    print('tick', flush=True)\n    time.sleep(0.5)\n")
        (root / "zzloop.js").write_text("setInterval(() => console.log('tick'), 500)\n")
    with Hunt("ctrlc", "python-app", "pyproject.toml", prepare=prepare) as s:
        s.ui.key("alt+f12")
        time.sleep(4)
        for program, mark in (("python -u zzloop.py", "zzloop.py"), ("node zzloop.js", "zzloop.js")):
            stopped = []
            for i in range(6):
                if procs(mark):
                    for p in procs(mark):
                        subprocess.run(["taskkill", "/F", "/PID", p.split()[0]], capture_output=True)
                    time.sleep(1)
                s.ui.text(program + "\n")
                time.sleep(2)
                if not procs(mark):
                    stopped.append("never ran")
                    continue
                s.ui.key("ctrl+c")
                begun = time.time()
                while procs(mark) and time.time() - begun < 4:
                    pass
                stopped.append("no" if procs(mark) else round(time.time() - begun, 1))
                if stopped[-1] == "no":
                    s.shot(f"{mark}-{i}")
                    s.ui.key("ctrl+c")
                    time.sleep(2)
                    stopped[-1] = "only the second time" if not procs(mark) else "not even twice"
            print("   Ctrl+C", program, stopped, flush=True)


def hard():
    long = "очень_длинная_папка_" + "x" * 40
    def prepare(root):
        deep = root
        for i in range(6):
            deep = deep / f"{long}{i}"
        os.makedirs("\\\\?\\" + str(deep))
        with open("\\\\?\\" + str(deep / "Dockerfile"), "wb") as f:
            f.write(b"FROM alpine AS a\r\nRUM x\r\nCOPY --from=b /x /y\r\n")
        (root / "ro.yaml").write_bytes(b"a: 1\r\n")
        os.chmod(root / "ro.yaml", 0o444)
        (root / "locked.toml").write_bytes(b"a = 1\r\n")
        subprocess.run(["cmd", "/c", "mklink", "/J", str(root / "loop"), str(root)], capture_output=True)
        (root / "nul.conf").write_bytes(b"a\0b\r\n")
        (root / "bom.json").write_bytes(b"\xef\xbb\xbf{\r\n  \"a\": 1,\r\n  \"a\": 2\r\n}\r\n")
        (root / "utf16.yaml").write_bytes("a: 1\r\nb: [\r\n".encode("utf-16"))
        (root / "cp1251.env").write_bytes("NAME=привет\r\n".encode("cp1251"))
        (root / "empty.yaml").write_bytes(b"")
        (root / "oneline.json").write_bytes(b'{"a":"' + b"x" * 400000 + b'"}')
    with Hunt("hard", "docker-app", "ro.yaml", prepare=prepare) as s:
        s.ui.key("alt+6")
        begun = time.time()
        found = s.ide.call("search_file", q="*Dockerfile*", limit=300)
        print("   search_file", round(time.time() - begun, 2), "s,", str(found).count("Dockerfile"), "times")
        s.check("the junction to itself is not followed for ever", str(found).count("loop") < 20, str(found)[:300])
        deep = next((m for m in re.findall(r"[^'\"]*Dockerfile", str(found)) if "очень" in m and "loop" not in m), None)
        s.check("a path over 260 characters is found", deep is not None, str(found)[:300])
        if deep:
            deep = deep.replace("\\\\", "/").replace("\\", "/")
            print("   long path", len(str(s.root / deep)), str(s.ide.call("open_file_in_editor", filePath=deep))[:160])
            time.sleep(2)
            s.shot("long-path")
        for f in ("nul.conf", "bom.json", "utf16.yaml", "cp1251.env", "empty.yaml", "oneline.json"):
            print("   ", f, str(s.ide.call("open_file_in_editor", filePath=f))[:120])
            time.sleep(1.2)
            s.shot(f)
            s.check("alive after " + f, s.ide.app.poll() is None and not s.ui.hung())
        for f in ("bom.json", "utf16.yaml", "cp1251.env"):
            before = s.read(f)
            s.go(f)
            s.ui.key("ctrl+end")
            s.ui.text("\n#")
            s.ui.key("ctrl+s")
            time.sleep(1)
            after = s.read(f)
            s.check(f"{f} keeps its encoding", after[:len(before) - 2] == before[:-2] and after != before, f"{before[:20]!r} -> {after[:20]!r} ... {after[-20:]!r}")
        s.go("ro.yaml")
        s.ui.text("b: 2\n")
        s.ui.key("ctrl+s")
        time.sleep(1.5)
        s.shot("read-only")
        s.ui.key("esc", 2)
        import msvcrt, ctypes
        h = ctypes.windll.kernel32.CreateFileW(str(s.root / "locked.toml"), 0x80000000, 1, None, 3, 0, None)
        s.go("locked.toml")
        s.ui.text("b = 2\n")
        s.ui.key("ctrl+s")
        time.sleep(2)
        s.shot("locked")
        s.check("a locked file is left whole", s.read("locked.toml") == b"a = 1\r\n", s.read("locked.toml"))
        ctypes.windll.kernel32.CloseHandle(h)
        s.ui.key("esc", 2)
        s.ui.key("ctrl+s")
        time.sleep(1.5)
        s.check("saved once it is free", b"b = 2" in s.read("locked.toml"), s.read("locked.toml"))
        s.check("line ends of it", crlf_only(s.read("locked.toml")), s.read("locked.toml"))


def usage(pid):
    out = subprocess.run(["powershell", "-NoProfile", "-Command", f"$p = Get-Process -Id {pid}; \"$($p.CPU) $([int]($p.PrivateMemorySize64/1MB)) $($p.HandleCount) $($p.Threads.Count)\""],
                         capture_output=True, text=True, creationflags=0x08000000).stdout.split()
    return float(out[0].replace(",", ".")), int(out[1]), int(out[2]), int(out[3])


def big():
    def prepare(root):
        rows = ",\r\n".join(f'  "key{i}": {{"name": "имя {i}", "value": {i}, "list": [1, 2, 3]}}' for i in range(60000))
        (root / "big.json").write_bytes(("{\r\n" + rows + "\r\n}\r\n").encode())
        (root / "big.yaml").write_bytes("".join(f"key{i}:\r\n  name: имя {i}\r\n  list: [1, 2]\r\n" for i in range(30000)).encode())
        for i in range(3000):
            d = root / "many" / f"d{i % 60}"
            d.mkdir(parents=True, exist_ok=True)
            (d / f"f{i}.md").write_bytes(f"# Title {i}\r\n\r\n[next](../d{(i + 1) % 60}/f{i + 1}.md)\r\n".encode())
    with Hunt("big", "docker-app", "README.md", prepare=prepare) as s:
        print("   start", usage(s.ide.app.pid))
        for f in ("big.json", "big.yaml"):
            begun = time.time()
            s.ide.call("open_file_in_editor", filePath=f)
            time.sleep(3)
            a = usage(s.ide.app.pid)
            s.ui.key("ctrl+end")
            begun = time.time()
            s.ui.text("abcdefghij" * 3, 0.03)
            s.shot(f + "-typed")
            took = time.time() - begun
            hung = s.ui.hung()
            time.sleep(3)
            b = usage(s.ide.app.pid)
            print(f"   {f}: typing took {took:.1f} s, hung {hung}, processor {b[0] - a[0]:.1f} s, memory {b[1]} MB")
            s.ui.key("ctrl+z", 30)
        s.go("many/d0/f0.md")
        s.ui.key("ctrl+b")
        time.sleep(2)
        s.ui.key("ctrl+s")
        for w in range(3):
            a = usage(s.ide.app.pid)
            time.sleep(10)
            b = usage(s.ide.app.pid)
            print(f"   at rest: {(b[0] - a[0]) / 10 * 100:.1f}% of a core, memory {b[1]} MB, handles {b[2]}, threads {b[3]}", flush=True)


def restart():
    root = copy("restart", "docker-app", "пере запуск")
    home = work.parent / "homes" / "restart"
    shutil.rmtree(home, ignore_errors=True)
    import ctypes
    for n in (1, 2):
        ide = Ide(exe, home, root, [root / "Dockerfile"] if n == 1 else [])
        ide.connect()
        ui = Gui(ide.app.pid)
        time.sleep(2)
        if n == 1:
            for f in ("compose.yaml", "nginx.conf"):
                ide.call("open_file_in_editor", filePath=f)
                time.sleep(1)
            ui.key("ctrl+end")
            ui.text("# unsaved")
            time.sleep(1)
        else:
            got = str(ide.call("get_all_open_file_paths"))
            print("   after the restart:", got[:200])
            print("  ", "ok  " if all(f in got for f in ("Dockerfile", "compose.yaml", "nginx.conf")) else "BAD ", "restart: tabs are back")
        ui.shot(shots / f"restart-{n}.png")
        ctypes.windll.user32.PostMessageW(ui.hwnd, 0x10, 0, 0)
        try:
            ide.app.wait(10)
            print("   closed with", ide.app.returncode)
        except subprocess.TimeoutExpired:
            ui.shot(shots / f"restart-{n}-NOT-CLOSED.png")
            print("   did not close")
            ide.app.kill()
        if n == 1:
            print("   unsaved text was", "kept" if b"# unsaved" in (root / "nginx.conf").read_bytes() else "NOT written")
        ide.close(3)


if __name__ == "__main__":
    for n in sys.argv[4:]:
        globals()[n]()
