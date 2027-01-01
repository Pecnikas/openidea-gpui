"""hunt.py <exe> <work> <shots> [name...]: does things in the app and checks what came of them."""
import os, re, shutil, subprocess, sys, time
sys.stdout.reconfigure(encoding="utf-8")
from pathlib import Path
import scenes
from scenes import Scene, work, shots


def copy(name, project, folder="p"):
    """A fresh copy of a sample for a test that changes files."""
    to = work.parent / "fresh" / name / folder / project
    if to.exists():
        shutil.rmtree(to, ignore_errors=True)
    shutil.copytree(work / project, to)
    return to


class Hunt(Scene):
    def __init__(self, name, project, file, folder="p", theme="dark", prepare=None):
        root = copy(name, project, folder)
        if prepare:
            prepare(root)
        super().__init__(name, root, file, theme)

    def go(self, file, line=1, col=1):
        """Opens the file and walks the caret there: Home, then line by line."""
        self.ide.call("open_file_in_editor", filePath=file)
        time.sleep(1.2)
        self.ui.key("ctrl+home")
        self.ui.key("down", line - 1)
        self.ui.key("home")
        self.ui.key("home")
        self.ui.key("ctrl+home") if line == 1 else None
        self.ui.key("right", col - 1)
        time.sleep(0.3)

    def where(self):
        v = self.ide.call("get_current_file")
        return v if isinstance(v, str) else str(v)[:300]

    def read(self, rel):
        return (self.root / rel).read_bytes()

    def check(self, what, ok, more=""):
        print(f"  {'ok  ' if ok else 'BAD '} {self.name}: {what} {more if not ok else ''}", flush=True)
        if not ok:
            self.shot("BAD")


def crlf_only(b):
    return not re.search(rb"(?<!\r)\n", b)


def save():
    """Typing and saving keeps the line ends and everything else."""
    for project, files in (("docker-app", ["Dockerfile", "compose.yaml", ".gitignore" if False else "nginx.conf"]), ("go-app", ["internal/store/queries.go"]),
                           ("ktor-app", ["src/main/resources/application.conf", "src/main/kotlin/com/example/orders/SiteRoutes.kt"]), ("markdown-app", ["README.md"]), ("just-app", ["justfile"])):
        with Hunt("save-" + project, project, files[0]) as s:
            for f in files:
                before = s.read(f)
                s.go(f)
                s.ui.key("ctrl+end")
                s.ui.text("\n# проба é 図\n")
                time.sleep(0.5)
                s.ui.key("ctrl+s")
                time.sleep(1)
                after = s.read(f)
                s.check(f"{f} saved", after != before)
                s.check(f"{f} line ends kept", crlf_only(after) or not crlf_only(before), repr(after[-60:]))
                s.check(f"{f} the rest untouched", after.startswith(before.rstrip()), repr(after[:80]))
                s.check(f"{f} letters", "проба é 図".encode() in after, repr(after[-60:]))


def rename():
    with Hunt("rename-md", "markdown-app", "docs/guide.md") as s:
        s.go("docs/guide.md", 5, 4)
        s.ui.key("shift+f6")
        time.sleep(1)
        s.shot("field")
        s.ui.key("back")
        s.ui.text("Установка")
        s.ui.key("enter")
        time.sleep(2.5)
        s.shot("after")
        s.ui.key("ctrl+s")
        time.sleep(1)
        s.check("heading renamed", "## Установка".encode() in s.read("docs/guide.md"))
        s.check("link in README.md", "guide.md#установка".encode() in s.read("README.md"), s.read("README.md")[:600])
        plan = next((s.root / "docs").glob("план*.md"))
        s.check("link in the Cyrillic file", "#установка".encode() in plan.read_bytes(), plan.read_text("utf-8")[:400])
        s.check("line ends", crlf_only(s.read("README.md")) and crlf_only(plan.read_bytes()))


def jump():
    with Hunt("jump", "docker-app", "compose.yaml", "проба [1] & co") as s:
        s.go("compose.yaml", 5, 16)
        s.ui.key("ctrl+b")
        time.sleep(1.5)
        s.check("compose target to Dockerfile", "Dockerfile" in s.where(), s.where())
        s.go("Dockerfile", 17, 7)
        s.ui.key("ctrl+b")
        time.sleep(1.5)
        s.shot("nginx-conf")
        (s.root / "ьфшт.txt").write_text("текст\n", "utf-8")
        (s.root / "Ж.K").write_text("x", "utf-8")
        time.sleep(1.5)
        found = s.ide.call("search_file", q="*ьфшт*")
        s.check("file with a Cyrillic name is found", "ьфшт.txt" in str(found), str(found))
        s.check("the app lives", s.ide.app.poll() is None)
        s.ui.key("alt+6")
        s.go("broken/.gitignore", 5, 5)
        s.ui.key("alt+enter")
        time.sleep(1)
        s.shot("gitignore-fix")
        s.ui.key("enter")
        time.sleep(0.8)
        s.ui.key("ctrl+s")
        time.sleep(0.8)
        s.check("backslash fixed in .gitignore", b"out/bin" in s.read("broken/.gitignore"), s.read("broken/.gitignore"))
    with Hunt("jump-graphql", "graphql-app", "queries/programme.graphql", "проба [1] & co") as s:
        text = s.read("queries/programme.graphql").decode().replace("\r\n", "\n")
        i = text.index("...FilmCard") + 5
        s.go("queries/programme.graphql", text[:i].count("\n") + 1, i - text.rfind("\n", 0, i))
        s.ui.key("ctrl+b")
        time.sleep(1.5)
        s.check("FilmCard opens its file", "film-card.graphql" in s.where(), s.where())
        s.shot()


def wincase():
    def prepare(root):
        (root / "win.Dockerfile").write_bytes("# escape=`\r\nFROM mcr.microsoft.com/windows/nanoserver:ltsc2022\r\nCOPY site\\index.html C:\\app\\\r\nCOPY site\\missing.html C:\\app\\\r\nCOPY SITE/index.html /x/\r\nRUN dir `\r\n  C:\\\r\n".encode())
    with Hunt("wincase", "docker-app", "win.Dockerfile", prepare=prepare) as s:
        s.ui.key("alt+6")
        time.sleep(1.5)
        s.shot("escape")
        text = s.read("Dockerfile").decode()
        line = next(i for i, l in enumerate(text.splitlines(), 1) if "COPY nginx.conf" in l)
        s.go("Dockerfile", line, 6)
        s.ui.key("delete")
        s.ui.text("N")
        time.sleep(1.5)
        s.shot("Nginx.conf")


def russian():
    """Shortcuts with the Russian keyboard."""
    with Hunt("russian", "docker-app", "compose.yaml") as s:
        s.check("Russian keyboard is there", s.ui.layout(0x0419))
        s.go("compose.yaml", 5, 16)
        s.ui.key("ctrl+b")
        time.sleep(1.5)
        s.check("Ctrl+B", "Dockerfile" in s.where(), s.where())
        s.ui.key("ctrl+end")
        s.ui.key("enter")
        s.ui.text("# раз")
        s.ui.key("ctrl+s")
        time.sleep(1)
        s.check("Ctrl+S", "# раз".encode() in s.read("Dockerfile"))
        s.ui.key("ctrl+z", 8)
        s.ui.key("ctrl+s")
        time.sleep(1)
        s.check("Ctrl+Z", "# раз".encode() not in s.read("Dockerfile"), s.read("Dockerfile")[-60:])
        s.ui.key("ctrl+shift+n")
        time.sleep(0.8)
        s.ui.text("nginx")
        time.sleep(1)
        s.shot("ctrl-shift-n")
        s.ui.key("enter")
        time.sleep(1)
        s.check("Ctrl+Shift+N", "nginx.conf" in s.where(), s.where())
        s.ui.key("ctrl+a")
        s.ui.key("ctrl+c")
        s.ui.key("ctrl+e")
        time.sleep(0.8)
        s.shot("ctrl-e")


def procs(mark):
    out = subprocess.run(["powershell", "-NoProfile", "-Command",
                          f"Get-CimInstance Win32_Process | Where-Object {{ $_.CommandLine -like '*{mark}*' -and $_.Name -notin 'powershell.exe','openidea-gpui.exe' }} | ForEach-Object {{ \"$($_.ProcessId) $($_.Name)\" }}"],
                         capture_output=True, text=True, creationflags=0x08000000).stdout.split("\n")
    return [l.strip() for l in out if l.strip()]


def runs():
    def prepare(root):
        (root / "zzloop.py").write_text("import time\nwhile True:\n    print('tick', flush=True)\n    time.sleep(0.5)\n")
    with Hunt("runs", "python-app", "zzloop.py", "a b", prepare=prepare) as s:
        r = s.ide.call("execute_run_configuration", filePath="zzloop.py", line=1, waitForExit=False)
        time.sleep(4)
        s.check("the loop runs", bool(procs("zzloop.py")), str(r)[:300])
        s.shot("running")
        listed = s.ide.call("list_runs")
        print("   runs:", str(listed)[:260])
        s.ui.key("ctrl+f2")
        time.sleep(3)
        s.check("Ctrl+F2 ends it and its children", not procs("zzloop.py"), procs("zzloop.py"))
        s.ui.key("alt+f12")
        time.sleep(3)
        s.ui.text("python -u zzloop.py\n")
        time.sleep(3)
        s.check("runs in the terminal", bool(procs("zzloop.py")))
        s.ui.key("ctrl+c")
        time.sleep(1.5)
        s.check("Ctrl+C ends it in the terminal", not procs("zzloop.py"), procs("zzloop.py"))
        s.ui.text("echo привет-é > zzout.txt\n")
        time.sleep(1.5)
        s.shot("terminal")
        s.check("the terminal still works", (s.root / "zzout.txt").exists())
        s.ui.text("python -u zzloop.py\n")
        time.sleep(2)
    s2 = procs("zzloop.py")
    print("  ", "ok  " if not s2 else "BAD ", "runs: nothing is left after the app closed", s2)


if __name__ == "__main__":
    for n in sys.argv[4:]:
        globals()[n]()
