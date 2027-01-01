//! Inline through the commands the app calls, with the real servers: what it makes of each case compiles and gives
//! the values the code gave before. `#[ignore]`d: it needs `gopls` and `go` on `PATH`.

mod common;

use ide_core::{DocId, Pos, Range};
use ide_host::{Host, Project, ops};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Rig {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    host: Host,
    project: Arc<Project>,
}

impl Rig {
    async fn new(files: &[(&str, &str)]) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap().join("app");
        for (name, text) in files {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let host = Host::new(common::host_config(&tmp.path().join(".app")));
        host.set_project_trust(&root, true, false).await.unwrap();
        let project = host.open_project("main", &root).unwrap();
        Self { _tmp: tmp, root, host, project }
    }

    async fn open(&self, file: &str) -> DocId {
        ops::doc::doc_open(&self.host, "main", self.root.join(file)).await.unwrap().id
    }

    fn text(&self, doc: DocId) -> String {
        self.project.documents.snapshot(doc).unwrap().text
    }

    /// Runs the action whose title starts with `title` at byte `at` of `text`.
    async fn inline(&self, doc: DocId, text: &str, at: usize, title: &str) -> String {
        if self.text(doc) != text {
            self.project.documents.replace_all(doc, text).unwrap();
        }
        let line = text[..at].rfind('\n').map_or(0, |i| i + 1);
        let pos = Pos::new(text[..at].matches('\n').count() as u32, text[line..at].encode_utf16().count() as u32);
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let range = Range::point(pos);
            let found = ops::lsp::lsp_code_actions(&self.host, "main", doc, range, vec!["refactor".into()]).await;
            if let Some(action) = found.iter().flatten().find(|a| a.title.starts_with(title)) {
                let action = ops::lsp::lsp_resolve_code_action(&self.host, "main", doc, action.clone()).await.unwrap();
                ops::lsp::lsp_apply_code_action(&self.host, "main", doc, action).await.unwrap();
                return self.text(doc);
            }
            assert!(Instant::now() < deadline, "no {title:?} in {text}: {found:?}");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

/// The output of a command that has to succeed.
fn run(dir: &Path, command: &str, args: &[&str]) -> String {
    let out = Command::new(command).args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "{command} {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

const GO_MOD: &str = "module app\n\ngo 1.21\n";
const GO: &str = "func f() (int, int) { return 1, 2 }\nfunc g() int { return 4 }\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs gopls and go on PATH"]
async fn an_inlined_go_variable_leaves_code_that_compiles() {
    // The use at `‸` is inlined.
    let cases = [
        "sum := a + b\n\treturn ‸sum * 2",
        "var sum = a + b\n\treturn ‸sum * 2",
        "var sum int = a + b\n\treturn ‸sum * 2",
        "var (\n\t\tsum = a + b\n\t)\n\treturn ‸sum",
        "sum, k := a+b, 2\n\treturn ‸sum * k",
        "k := 1\n\ta += k\n\tsum, k := a+b, 2\n\treturn ‸sum * k",
        "sum, _ := a+b, g()\n\treturn ‸sum",
        "sum := a + b // é why\n\treturn ‸sum",
        "sum := a /* why */ + b; return ‸sum * 2",
        "sum := a + b; return ‸sum * 2",
        "sum := a + b\n\treturn ‸sum * sum",
        "sum := g()\n\treturn ‸sum",
        "if sum := a + b; ‸sum > 1 {\n\t\treturn 1\n\t}\n\treturn 2",
        "for sum := a; ‸sum > 1; {\n\t\treturn 1\n\t}\n\treturn 2",
        "switch sum := a; ‸sum {\n\tcase 1:\n\t\treturn 1\n\t}\n\treturn 2",
        "switch a {\n\tcase 1:\n\t\tsum := b\n\t\treturn ‸sum\n\t}\n\treturn 2",
        "sum := a\n\t{\n\t\tsum := b\n\t\t_ = sum\n\t}\n\treturn ‸sum",
        "sum := a\n\t{\n\t\tsum := b\n\t\ta += ‸sum\n\t}\n\treturn sum",
        "sum := a\n\th := func() int { return ‸sum }\n\treturn h()",
    ];
    let rig = Rig::new(&[("go.mod", GO_MOD), ("main.go", "package main\n")]).await;
    let doc = rig.open("main.go").await;
    let (mut functions, mut calls) = (String::new(), String::new());
    for (i, case) in cases.iter().enumerate() {
        let source = format!(
            "package main\n\n{GO}\nfunc main() {{ println(t(1, 2)) }}\n\nfunc t(a, b int) int {{\n\t{case}\n}}\n"
        );
        let text = source.replace('‸', "");
        let after = rig.inline(doc, &text, source.find('‸').unwrap(), "Inline variable").await;
        println!("{}", after.split("func t(").nth(1).unwrap());
        // `sum` stays declared exactly where something still uses it.
        for (name, text) in [("old", &text), ("new", &after)] {
            functions += &format!("\nfunc {name}{i}({}", text.split("func t(").nth(1).unwrap());
        }
        calls += &format!(
            "\tfor a := -3; a < 4; a++ {{\n\t\tfor b := -3; b < 4; b++ {{\n\t\t\tif old{i}(a, b) != new{i}(a, b) {{\n\t\t\t\tpanic({i})\n\t\t\t}}\n\t\t}}\n\t}}\n"
        );
    }
    let main = format!("package main\n\n{GO}\nfunc main() {{\n{calls}\tprintln(\"same\")\n}}\n{functions}");
    let out = tempfile::tempdir().unwrap();
    std::fs::write(out.path().join("go.mod"), GO_MOD).unwrap();
    std::fs::write(out.path().join("main.go"), main).unwrap();
    run(out.path(), "go", &["build", "./..."]);
    run(out.path(), "go", &["run", "."]);
}
