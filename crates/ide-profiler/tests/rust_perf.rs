//! Profile of a `cargo run` configuration with the real perf (Linux): the program's frames carry demangled Rust names
//! and, when it is built with debug info, the source file and the `fn` line of each function, inlined ones included.
//! A build without debug info is named in `without_debug_info`. Without perf (or perf events) the tests return early.

use ide_profiler::{Profile, ProfileMode, ProfilePrepared, collect, prepare};
use ide_run::RunConfig;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

const MAIN: &str = "fn work(n: u64) -> u64 {
    let mut a = 0u64;
    for i in 0..n {
        a = a.wrapping_mul(31).wrapping_add(i ^ (a >> 3));
    }
    a
}

fn busy(rounds: u64) -> u64 {
    let mut t = 0;
    for _ in 0..rounds {
        t ^= work(std::hint::black_box(1_000_000));
    }
    t
}

fn main() {
    let rounds = if cfg!(debug_assertions) { 30 } else { 300 };
    println!(\"{}\", busy(rounds));
}
";

/// 0-based lines of the functions' `fn`.
const WORK: u32 = 0;
const BUSY: u32 = 8;
const ENTRY: u32 = 16;

/// Whether perf can sample a program here (installed, and perf events allowed).
fn perf() -> bool {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("probe.data");
    Command::new("perf")
        .args(["record", "-o"])
        .arg(&data)
        .args(["--", "true"])
        .output()
        .is_ok_and(|o| o.status.success())
}

fn project() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"hot\"\nversion = \"0.1.0\"\nedition = \"2021\"\n")
        .unwrap();
    std::fs::create_dir(root.join("src")).unwrap();
    std::fs::write(root.join("src/main.rs"), MAIN).unwrap();
    (dir, root)
}

fn profile(root: &Path, args: &[&str], env: &[(&str, &str)]) -> Profile {
    let config = RunConfig {
        id: "hot".into(),
        name: "hot".into(),
        kind: "cargo".into(),
        command: "cargo".into(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        cwd: Some(root.to_path_buf().into()),
        env: env.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect::<BTreeMap<_, _>>(),
        detected: true,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    let out = tempfile::tempdir().unwrap();
    let (launch, spec) = match prepare(root, &config, out.path(), ProfileMode::Cpu, "") {
        ProfilePrepared::Ready { launch, spec, .. } => (launch, spec),
        other => panic!("{other:?}"),
    };
    let mut command = Command::new(&launch.command);
    // CI builds without debug information, which is what this test is about.
    for (name, _) in std::env::vars_os().filter(|(name, _)| name.to_string_lossy().starts_with("CARGO_PROFILE")) {
        command.env_remove(name);
    }
    let run = command.args(&launch.args).current_dir(root).envs(&launch.env).output().unwrap();
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    collect(&spec).unwrap()
}

/// The frame named `name`, with its file and line.
fn frame(p: &Profile, name: &str) -> Option<(Option<PathBuf>, Option<u32>)> {
    p.frames
        .iter()
        .find(|f| f.name == name)
        .map(|f| (f.file.as_ref().map(|p| AsRef::<Path>::as_ref(p).to_path_buf()), f.line))
}

/// The share of samples whose stack holds `name`.
fn share(p: &Profile, name: &str) -> f64 {
    // Nodes are depth-first, children after their parent: one pass marks every node under a `name` node.
    let mut within = vec![false; p.nodes.len()];
    for (i, n) in p.nodes.iter().enumerate() {
        within[i] |= p.frames[n.frame as usize].name == name;
        if within[i] {
            for c in &n.children {
                within[*c as usize] = true;
            }
        }
    }
    p.nodes.iter().zip(within).filter(|(_, w)| *w).map(|(n, _)| n.self_weight).sum::<f64>() / p.total
}

fn names(p: &Profile) -> Vec<&str> {
    let mut names: Vec<&str> = p.frames.iter().map(|f| f.name.as_str()).collect();
    names.sort_unstable();
    names
}

#[test]
fn a_cargo_run_profile_names_rust_functions_and_opens_their_source() {
    if !cfg!(target_os = "linux") || !perf() {
        return ide_core::needs::skipped("perf", "perf cannot record here");
    }
    let (_dir, root) = project();
    let main = root.join("src/main.rs");

    // A debug build: every function has its frame, file and `fn` line.
    let p = profile(&root, &["run"], &[]);
    println!("debug: {} samples, {:?}", p.total, names(&p));
    assert!(p.without_debug_info.is_empty(), "{:?}", p.without_debug_info);
    assert_eq!(frame(&p, "hot::work"), Some((Some(main.clone()), Some(WORK))));
    assert_eq!(frame(&p, "hot::busy"), Some((Some(main.clone()), Some(BUSY))));
    assert_eq!(frame(&p, "hot::main"), Some((Some(main.clone()), Some(ENTRY))));
    assert!(share(&p, "hot::work") > 0.5, "work() is where the time goes: {}", share(&p, "hot::work"));
    assert!(!p.frames.iter().any(|f| f.name.starts_with("_R") || f.name.starts_with("_ZN")), "{:?}", names(&p));

    // A release build without debug info: names, no source, and the binary is named.
    let p = profile(&root, &["run", "--release"], &[]);
    println!("release: {} samples, {:?}", p.total, names(&p));
    let binary = root.join("target/release/hot");
    let without: Vec<&Path> = p.without_debug_info.iter().map(AsRef::as_ref).collect();
    assert_eq!(without, [binary.as_path()]);
    let (file, _) = frame(&p, "hot::main").expect("hot::main, demangled");
    assert_eq!(file, None);

    // With debug info: work() and busy(), inlined into main(), get their frames and source back.
    let p = profile(&root, &["run", "--release"], &[("CARGO_PROFILE_RELEASE_DEBUG", "true")]);
    println!("release with debug info: {} samples, {:?}", p.total, names(&p));
    assert!(p.without_debug_info.is_empty());
    assert_eq!(frame(&p, "hot::work"), Some((Some(main.clone()), Some(WORK))), "inlined work()");
    assert!(share(&p, "hot::work") > 0.5);
    assert_eq!(frame(&p, "hot::main").and_then(|f| f.0), Some(main));
}
