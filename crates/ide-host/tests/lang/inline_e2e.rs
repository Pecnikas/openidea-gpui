//! Inline through the commands the app calls, with the real servers: what it makes of each case compiles and gives
//! the values the code gave before. `#[ignore]`d: it needs `gopls` and `go`, or `rust-analyzer` and `cargo`, on `PATH`.

use crate::common;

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

const CARGO: &str = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
const RUST: &str = r#"#[derive(Clone, Copy, Debug, PartialEq)]
pub struct W { pub v: i32 }
impl W {
    pub fn plus(&self, n: i32) -> i32 { self.v + n }
    pub fn get(self) -> i32 { self.v - 1 }
}
impl std::ops::Add for W { type Output = W; fn add(self, o: W) -> W { W { v: self.v + o.v } } }
pub fn next(x: i32) -> i32 { x + 1 }
pub fn twice(x: i32) -> i32 { x * 2 }
pub fn add(a: W, b: W) -> W { a + b }
pub fn neg(x: i32) -> i32 { -x }
pub fn block(x: i32) -> i32 { let z = x; z + 1 }
pub fn is(x: i32) -> bool { x < 1 }
pub fn or(x: bool, y: bool) -> bool { x || y }
pub fn cast(x: i32) -> i64 { x as i64 }
pub fn make(x: i32) -> W { W { v: x } }
pub fn closure(x: i32) -> impl Fn(i32) -> i32 { move |z| x + z }
pub fn range(x: i32) -> std::ops::Range<i32> { 0..x }
pub fn deref(x: &i32) -> i32 { *x + 1 }
pub fn pick(x: i32) -> i32 { if x > 0 { 1 } else { 2 } }
pub fn result(x: i32) -> Result<i32, i32> { if x > 0 { Ok(x) } else { Err(x) } }
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs rust-analyzer and cargo on PATH"]
async fn an_inlined_rust_call_keeps_its_value() {
    // The call at `‸` is inlined; the type of the expression beside it.
    let cases = [
        ("‸next(y) * 3", "i32"),
        ("3 - ‸next(y)", "i32"),
        ("-‸next(y)", "i32"),
        ("!‸next(y)", "i32"),
        ("‸next(y).abs()", "i32"),
        ("‸next(y) as i64", "i64"),
        ("*&‸next(y)", "i32"),
        ("‸next(y)..5", "std::ops::Range<i32>"),
        ("0..‸next(y)", "std::ops::Range<i32>"),
        ("‸next(y) < 2", "bool"),
        ("‸next(y)", "i32"),
        ("{ ‸next(y); 1 }", "i32"),
        ("{ let k = ‸next(y); k }", "i32"),
        ("‸next(y).max(next(3))", "i32"),
        ("next(3).max(‸next(y))", "i32"),
        ("match ‸next(y) { 1 => 1, _ => 2 }", "i32"),
        ("[1, 2, 3][(‸next(y) as usize) % 3]", "i32"),
        ("‸twice(y + 1)", "i32"),
        ("3 - ‸twice(y + 1)", "i32"),
        ("‸twice(-1) * y", "i32"),
        ("‸neg(y).pow(2)", "i32"),
        ("‸neg(y) * 2", "i32"),
        ("1-‸neg(y)", "i32"),
        ("7&-‸neg(y)", "i32"),
        ("‸neg(-1) * y", "i32"),
        ("‸block(y) * 2", "i32"),
        ("‸is(y) == true", "bool"),
        ("!‸is(y)", "bool"),
        ("‸or(is(y), true) && false", "bool"),
        ("{ let (p, q) = (is(y), true); ‸or(p, q) && false }", "bool"),
        ("{ let (p, q) = (is(y), true); if let false = ‸or(p, q) { 1 } else { 2 } }", "i32"),
        ("‸cast(y) < 5", "bool"),
        ("1 + ‸cast(y) < 5", "bool"),
        ("‸cast(y) << 2", "i64"),
        ("{ let (a, b) = (W { v: 1 }, W { v: y }); ‸add(a, b).v }", "i32"),
        ("{ let (a, b) = (W { v: 1 }, W { v: y }); ‸add(a, b).plus(2) * 2 }", "i32"),
        ("‸make(y).v", "i32"),
        ("if ‸make(y).v > 1 { 1 } else { 2 }", "i32"),
        ("match ‸make(y) { W { v: 1 } => 1, _ => 2 }", "i32"),
        ("{ let W { v: 1 } = ‸make(y) else { return 3 }; 1 }", "i32"),
        ("‸closure(y)(2)", "i32"),
        ("‸range(y).count()", "usize"),
        ("{ let mut n = 0; for i in ‸range(y) { n += i } n }", "i32"),
        ("W { v: y }.‸plus(2) * 3", "i32"),
        ("{ let w = W { v: y }; w.‸plus(2) * 3 }", "i32"),
        ("{ let w = W { v: y }; w.‸get() * 3 }", "i32"),
        ("{ let w = W { v: y }; -W::‸get(w) }", "i32"),
        ("‸deref(&y) * 2", "i32"),
        ("‸pick(y) * 2", "i32"),
        ("{ let k = ‸pick(y) * 2; k }", "i32"),
        ("{ ‸pick(y) * 2 }", "i32"),
        ("(|q| ‸next(q) * 2)(y)", "i32"),
        ("(|q| ‸next(q))(y)", "i32"),
        ("{ ‸result(y)?; Ok(1) }", "Result<i32, i32>"),
        ("Ok(‸result(y)? * 2)", "Result<i32, i32>"),
        ("{ let é = \"😀\"; let _ = é; ‸next(y) * 3 }", "i32"),
    ];
    let rig = Rig::new(&[("Cargo.toml", CARGO), ("src/lib.rs", RUST)]).await;
    let doc = rig.open("src/lib.rs").await;
    let mut program = format!("#![allow(unused, clippy::all)]\n{RUST}");
    let mut calls = String::new();
    for (i, (case, ty)) in cases.iter().enumerate() {
        let source = format!("{RUST}pub fn t(y: i32) -> {ty} {{ {case} }}\n");
        let text = source.replace('‸', "");
        let after = rig.inline(doc, &text, source.find('‸').unwrap(), "Inline `").await;
        println!("{case}\n    {}", after[RUST.len()..].trim());
        assert_ne!(after, text, "{case}");
        for (name, text) in [("old", &text), ("new", &after)] {
            program += &text[RUST.len()..].replace("pub fn t(", &format!("pub fn {name}{i}("));
        }
        calls += &format!("    for y in -4..5 {{ assert_eq!(old{i}(y), new{i}(y), \"{i} {{y}}\"); }}\n");
    }
    program += &format!("fn main() {{\n{calls}}}\n");
    let out = tempfile::tempdir().unwrap();
    std::fs::write(out.path().join("main.rs"), program).unwrap();
    run(out.path(), "rustc", &["--edition", "2024", "main.rs", "-o", "values"]);
    run(out.path(), out.path().join("values").to_str().unwrap(), &[]);
}

const LIB: &str = r#"pub mod more;
pub mod other;
pub struct W { pub v: i32 }
/// The one after `x`.
pub fn next(x: i32) -> i32 {
    x + 1 // why
}
pub fn a(y: i32, z: i32) -> i32 { next(y) * 3 + next(z) * next(7) }
pub fn b(y: i32) -> i32 { let é = "😀"; let _ = é; -next(y * 2) - next(y) }
pub fn c(y: i32) -> i32 { next(y).pow(2) + (next(y) as i64 * 2) as i32 }
pub fn d(w: W) -> i32 { [next(w.v)].len() as i32 }
pub fn e(y: i32) -> bool { next(y) < 2 && !(next(y) == 3) }
"#;
const OTHER: &str = "use crate::next;\npub fn o(y: i32) -> i32 { -next(y) }\npub fn p(y: i32) -> i32 {\n    next(y)\n        .abs()\n}\npub fn q(y: i32) -> i32 { if y > 1 { next(y) } else { 2 * next(y) } }\n";
const MORE: &str = "use crate::{W, next};\npub fn r(w: &W) -> i32 { next(w.v) * 2 - next(3) * 2 }\npub fn s(y: i32) -> i32 { -crate::next(y) }\n";
const MAIN: &str = "use app::{W, a, b, c, d, e, more::*, other::*};\nfn main() {\n    for y in -4..5 {\n        println!(\"{} {} {} {} {} {} {} {} {} {}\", a(y, 2), b(y), c(y), d(W { v: y }), e(y), o(y), p(y), q(y), r(&W { v: y }), s(y));\n    }\n}\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs rust-analyzer and cargo on PATH"]
async fn a_rust_function_inlined_into_all_callers_keeps_every_value() {
    let files = [
        ("Cargo.toml", CARGO),
        ("src/lib.rs", LIB),
        ("src/other.rs", OTHER),
        ("src/more.rs", MORE),
        ("src/main.rs", MAIN),
    ];
    let rig = Rig::new(&files).await;
    let before = run(&rig.root, "cargo", &["run", "-q"]);
    let doc = rig.open("src/lib.rs").await;
    let others = [rig.open("src/other.rs").await, rig.open("src/more.rs").await];
    let lib = rig.inline(doc, LIB, LIB.find("next(x").unwrap(), "Inline into all callers").await;
    for text in [lib, rig.text(others[0]), rig.text(others[1])] {
        println!("{text}");
        assert!(!text.contains("next("), "{text}");
    }
    rig.project.documents.save_all().unwrap();
    assert_eq!(run(&rig.root, "cargo", &["run", "-q"]), before);
}
