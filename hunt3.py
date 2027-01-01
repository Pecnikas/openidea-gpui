"""hunt3.py <exe> <work> <shots> [name...]: jumps, renames, fixes and completion of the toolkits."""
import os, sys, time
from hunt import Hunt, crlf_only


def at(s, file, needle, inside=1, wait=1.5):
    """Puts the caret into `needle` with Go to File `name:line:column`."""
    text = (s.root / file).read_text("utf-8").replace("\r\n", "\n")
    i = text.index(needle) + inside
    line, col = text[:i].count("\n") + 1, i - text.rfind("\n", 0, i)
    s.ui.key("ctrl+shift+n")
    time.sleep(0.7)
    s.ui.text(f"{file}:{line}:{col}")
    time.sleep(1)
    s.ui.key("enter")
    time.sleep(wait)
    return line, col


def related():
    with Hunt("rel-koin", "kotlin-koin", "build.gradle.kts") as s:
        print("   at", at(s, "src/main/kotlin/com/example/library/Library.kt", "BookStore by", 3))
        s.ui.key("ctrl+alt+home")
        time.sleep(1.5)
        s.shot("koin")
        s.ui.key("enter")
        time.sleep(1.2)
        s.check("Koin definition opens", "Modules.kt" in s.where(), s.where())
    with Hunt("rel-grpc", "go-grpc-app", "go.mod") as s:
        at(s, "api/library/v1/library.proto", "rpc GetBook(", 6)
        s.ui.key("ctrl+alt+home")
        time.sleep(2)
        s.check("rpc leads to Go", s.where().count(".go") == 1, s.where())
        s.shot("go")
    with Hunt("rel-jooq", "kotlin-jooq", "build.gradle.kts") as s:
        at(s, "src/main/kotlin/com/example/orders/OrderRepository.kt", "ORDERS.STATUS.eq", 9)
        s.ui.key("ctrl+alt+home")
        time.sleep(2)
        s.shot("status")
        s.check("jOOQ column leads to a migration", ".sql" in s.where(), s.where())
    with Hunt("rel-ktor", "ktor-app", "build.gradle.kts") as s:
        at(s, "src/main/kotlin/com/example/orders/Application.kt", '"orders.greeting"', 5)
        s.ui.key("ctrl+b")
        time.sleep(2)
        s.shot("greeting")
        s.ui.key("esc")
        at(s, "src/main/kotlin/com/example/orders/SiteRoutes.kt", 'get("/health")', 6)
        s.shot("routes")


def stage():
    with Hunt("stage", "docker-app", "compose.yaml") as s:
        for f in ("Dockerfile", "compose.yaml"):
            s.ide.call("open_file_in_editor", filePath=f)
            time.sleep(1)
        at(s, "Dockerfile", "AS build", 4)
        s.ui.key("shift+f6")
        time.sleep(1)
        s.ui.key("back")
        s.ui.text("stage1")
        s.ui.key("enter")
        time.sleep(2)
        s.ui.key("ctrl+s")
        time.sleep(1)
        d, c = s.read("Dockerfile"), s.read("compose.yaml")
        s.check("stage renamed in the Dockerfile", b"AS stage1\r\n" in d and b"--from=stage1 " in d, d)
        s.check("target in compose.yaml", b"target: stage1" in c or b"target: build" in c, c)
        print("   compose follows:", b"target: stage1" in c)
        s.check("line ends", crlf_only(d) and crlf_only(c))
        s.shot()


def fixes():
    with Hunt("fix-md", "markdown-app", "broken.md") as s:
        at(s, "broken.md", "docs/guidde.md", 8)
        s.ui.key("alt+enter")
        time.sleep(1)
        s.shot("menu")
        s.ui.key("enter")
        time.sleep(1)
        s.ui.key("ctrl+s")
        time.sleep(1)
        s.check("broken link fixed", b"(docs/guide.md)" in s.read("broken.md").split(b"\n")[2], s.read("broken.md")[:200])
        s.check("line ends", crlf_only(s.read("broken.md")))
    with Hunt("fix-sleep", "kotlin-coroutines", "build.gradle.kts") as s:
        f = "src/main/kotlin/com/example/orders/Orders.kt"
        at(s, f, "        tick()\n    }", 8)
        s.ui.key("end")
        s.ui.text("\nThread.sleep(10)")
        time.sleep(1.5)
        s.ui.key("left", 7)
        s.ui.key("alt+enter")
        time.sleep(1.2)
        s.shot("menu")
        s.ui.key("enter")
        time.sleep(1.2)
        s.ui.key("ctrl+s")
        time.sleep(1)
        s.check("Thread.sleep became delay", b"        delay(10)" in s.read(f), s.read(f)[-900:-500])


def complete():
    with Hunt("compl", "corpus", "valid/schema.yaml") as s:
        s.ui.key("ctrl+end")
        s.ui.key("enter") if not s.read("valid/schema.yaml").endswith(b"\n") else None
        s.ui.key("ctrl+space")
        time.sleep(1.5)
        s.shot("schema")
        s.ui.key("esc")
    with Hunt("compl-hocon", "server-configs", "README.md", theme="light") as s:
        at(s, "hocon/src/main/resources/application.conf", "port", 2)
        s.ui.key("f1")
        time.sleep(1.5)
        s.shot("hover")


def rust():
    for name, project, file, theme in (("rust-axum", "axum-app", "src/broken.rs", "light"), ("rust-sqlx", "sqlx-app", "src/main.rs", "dark"), ("go-strings", "go-app", "internal/store/strings.go", "light"), ("go-jet", "go-jet-app", "internal/store/titles.go", "dark")):
        with Hunt(name, project, file, theme=theme) as s:
            s.ui.key("alt+6")
            time.sleep(1.5)
            s.shot()


def nojust():
    with Hunt("nojust", "just-app", "justfile") as s:
        print("   just is not installed:", str(s.ide.call("execute_run_configuration", configurationName="just default", timeout=8000))[:400])
        time.sleep(1)
        s.shot()


if __name__ == "__main__":
    for n in sys.argv[4:]:
        globals()[n]()
