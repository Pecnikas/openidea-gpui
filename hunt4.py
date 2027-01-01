"""hunt4.py <exe> <work> <shots> [name...]: what was fixed after the first round."""
import sys, time
from hunt import Hunt, crlf_only
from hunt3 import at
import ci


def rename_at(s, file, needle, inside, new):
    at(s, file, needle, inside)
    s.ui.key("shift+f6")
    time.sleep(1)
    s.ui.key("back")
    s.ui.text(new)
    s.ui.key("enter")
    time.sleep(2)
    s.ui.key("ctrl+s")
    time.sleep(1)


def back():
    with Hunt("stage-back", "docker-app", "compose.yaml") as s:
        for f in ("Dockerfile", "compose.yaml"):
            s.ide.call("open_file_in_editor", filePath=f)
            time.sleep(1)
        rename_at(s, "compose.yaml", "target: build", 10, "maker")
        d, c = s.read("Dockerfile"), s.read("compose.yaml")
        s.check("target renamed in compose.yaml", b"target: maker\r\n" in c, c[:500])
        s.check("stage follows in the Dockerfile", b"AS maker\r\n" in d and b"--from=maker " in d, d)
        s.check("line ends", crlf_only(d) and crlf_only(c))
        s.shot()


def cifix():
    def prepare(root):
        ci.prepare(root)
        (root / ".gitlab-ci.yml").write_bytes((root / "bad" / ".gitlab-ci.yml").read_bytes())
    with Hunt("ci-fix", "just-app", None, prepare=prepare) as s:
        s.ui.key("alt+6")
        for f, old, new in ((".gitlab-ci.yml", "biuld", b"stage: build\r\n"), (".gitlab-ci.yml", ".bsae", b"extends: .base\r\n"),
                            (".github/workflows/bad.yml", "repositry", b"github.repository }}")):
            at(s, f, old, 2, 3)
            s.ui.key("alt+enter")
            time.sleep(1)
            s.shot("menu-" + old.strip("."))
            s.ui.key("enter")
            time.sleep(1)
            s.ui.key("ctrl+s")
            time.sleep(1)
            s.check(f"{old} fixed", new in s.read(f), s.read(f)[:400])
            s.check("line ends", crlf_only(s.read(f)))


if __name__ == "__main__":
    for n in sys.argv[4:] or ["back", "cifix"]:
        globals()[n]()
