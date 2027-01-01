"""scenes.py <exe> <work> <shots> [name...]: opens samples in the app and takes pictures."""
import sys, time, traceback
from pathlib import Path
from ide import Ide
from gui import Gui

exe, work, shots = sys.argv[1], Path(sys.argv[2]), Path(sys.argv[3])
shots.mkdir(parents=True, exist_ok=True)


class Scene:
    def __init__(self, name, project, file, theme="dark"):
        self.name, self.n = name, 0
        home = work.parent / "homes" / name
        self.root = work / project
        self.ide = Ide(exe, home, self.root, [self.root / file] if file else [], theme)
        self.ide.connect()
        self.ui = Gui(self.ide.app.pid)
        time.sleep(2)

    def __enter__(self):
        return self

    def shot(self, tag=""):
        self.n += 1
        self.ui.shot(shots / f"{self.name}-{self.n}{'-' + tag if tag else ''}.png")
        if self.ui.hung():
            print(self.name, "HUNG at", tag)

    def open(self, file, wait=1.5):
        print(" open", file, self.ide.call("open_file_in_editor", filePath=file) if self.ide else "")
        time.sleep(wait)

    def __exit__(self, kind, value, trace):
        if kind:
            print(self.name, "FAILED", "".join(traceback.format_exception(kind, value, trace))[-700:])
        code = self.ide.app.poll()
        if code is None:
            import ctypes
            ctypes.windll.user32.PostMessageW(self.ui.hwnd, 0x10, 0, 0)
            try:
                self.ide.app.wait(12)
            except Exception:
                print(self.name, "did not close by itself")
                self.shot("NOT-CLOSED")
        self.ide.close(3)
        print(self.name, "exit", self.ide.app.returncode, "pictures", self.n, flush=True)
        return True


def problems(s, files):
    s.ui.key("alt+6")
    time.sleep(1)
    for f in files:
        s.open(f)
        s.shot(Path(f).name)


def formats():
    with Scene("formats", "corpus", "broken/schema.yaml") as s:
        problems(s, ["broken/schema.yaml", "broken/schema.json", "broken/duplicate-key.toml", "broken/mismatch.xml", "broken/unknown-type.proto"])
def docker():
    with Scene("docker", "docker-app", "Dockerfile") as s:
        problems(s, ["Dockerfile", "compose.yaml", "broken/Dockerfile", "broken/compose.yaml", "broken/.gitignore", "broken/CODEOWNERS"])
def servers():
    with Scene("servers", "server-configs", "README.md") as s:
        problems(s, ["hocon/broken/application.conf", "nginx/broken.conf", "systemd/broken.service"])
def markdown():
    with Scene("markdown", "markdown-app", "README.md") as s:
        problems(s, ["README.md", "broken.md"])
def misc():
    with Scene("misc-just", "just-app", "justfile") as s:
        problems(s, ["justfile"])
    with Scene("misc-graphql", "graphql-app", "queries/programme.graphql", "light") as s:
        problems(s, ["queries/programme.graphql", "queries/film-card.graphql"])
    with Scene("misc-req", "requirements-app", "requirements/dev.txt", "light") as s:
        problems(s, ["requirements/dev.txt"])


if __name__ == "__main__":
    for n in sys.argv[4:] or ["formats", "docker", "servers", "markdown", "misc"]:
        globals()[n]()
