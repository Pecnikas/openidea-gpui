//! A Rust program built by cargo and debugged with the real lldb-dap: a breakpoint condition and a
//! watch in Rust syntax, which lldb-dap would parse as C, are refused with a message that names
//! CodeLLDB; a C condition on a number (`i > 2`) still stops where it holds. (lldb's C evaluator
//! misreads fields of Rust structs, such as a `Vec`'s `len`, so the message does not suggest them.)
//!
//! Also: the debug build of a program that is still running finds it first (#32), and no lldb-dap
//! process is left once a session ends.
//!
//! `cargo test -p ide-dap --test rust_lldb_dap -- --ignored --nocapture` (needs cargo and lldb-dap,
//! `lldb-dap-18` on Debian/Ubuntu).

use ide_core::event::DebugEvent;
use ide_core::{DebugSessionId, IdeEvent, SharedSink};
use ide_dap::*;
use ide_language::LanguageRegistry;
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAIN: &str = r#"fn main() {
    let mut v: Vec<String> = Vec::new();
    for i in 0..5 {
        v.push(format!("item {i}"));
        println!("{}", v.len());
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}
"#;
/// 0-based line of `println!`.
const LOOP_LINE: u32 = 4;

/// One of the tests counts the lldb-dap processes of this process, so they run one at a time.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn project(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rust-lldb-dap-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(dir.join("src/main.rs"), MAIN).unwrap();
    dir
}

fn launch(cwd: &Path) -> LaunchConfig {
    LaunchConfig {
        name: "cargo run".into(),
        adapter: "lldb-dap".into(),
        request: "launch".into(),
        program: None,
        args: vec![],
        cwd: Some(cwd.into()),
        env: BTreeMap::new(),
        extra_json: Some(
            serde_json::json!({ "cargo": { "args": ["build"], "filter": { "kind": "bin" } }, "env": [] }).to_string(),
        ),
    }
}

fn bp(condition: &str) -> Breakpoint {
    Breakpoint {
        line: LOOP_LINE,
        condition: Some(condition.into()),
        hit_condition: None,
        log_message: None,
        enabled: true,
    }
}

fn manager() -> (Arc<DebugManager>, SessionOwner, Events) {
    let events: Arc<Mutex<Vec<(DebugSessionId, DebugEvent)>>> = Arc::default();
    let sink_events = events.clone();
    let sink: SharedSink = Arc::new(move |e: IdeEvent| {
        if let IdeEvent::Debug { session, event } = e {
            sink_events.lock().push((session, event));
        }
    });
    let manager = DebugManager::new(Arc::new(LanguageRegistry::from_configs(Vec::new())));
    (manager, SessionOwner::new("test", sink), Events(events))
}

/// The adapters this process started: other tests may run theirs at the same time. On Windows all of them.
fn lldb_dap_processes() -> Vec<u32> {
    let own = if cfg!(windows) { Vec::new() } else { children() };
    attach::list_processes()
        .unwrap()
        .into_iter()
        .filter(|p| p.exe.rsplit('/').next().is_some_and(|n| n.starts_with("lldb-dap") || n.starts_with("lldb-vscode")))
        .map(|p| p.pid)
        .filter(|pid| cfg!(windows) || own.contains(pid))
        .collect()
}

fn children() -> Vec<u32> {
    let out = std::process::Command::new("ps").args(["-A", "-o", "pid=,ppid="]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let parent = std::process::id().to_string();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| line.trim().split_once(char::is_whitespace))
        .filter(|(_, of)| of.trim() == parent)
        .map(|(pid, _)| pid.parse().unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs cargo and lldb-dap"]
async fn a_running_program_is_found_and_stopped_before_its_debug_build() {
    let _serial = SERIAL.lock().await;
    let dir = project("running");
    let source = dir.join("src/main.rs");
    let built = std::process::Command::new("cargo").arg("build").current_dir(&dir).status().unwrap();
    assert!(built.success());
    // What Run (or a terminal) started and is still running.
    let mut running =
        std::process::Command::new(dir.join("target/debug/demo")).stdout(std::process::Stdio::null()).spawn().unwrap();

    let found = rebuild::running_debuggees(&launch(&dir)).await.unwrap();
    println!("running before the debug build: {found:?}");
    assert_eq!(found.iter().map(|d| d.pid).collect::<Vec<_>>(), [running.id()]);
    // A plain native launch of the same binary is found the same way.
    let mut native = launch(&dir);
    (native.program, native.extra_json) = (Some("target/debug/demo".into()), None);
    assert_eq!(rebuild::running_debuggees(&native).await.unwrap().len(), 1);

    rebuild::stop_debuggees(found.iter().map(|d| d.pid).collect(), Duration::from_secs(3)).await.unwrap();
    assert!(running.try_wait().unwrap().is_some(), "the running program was stopped");
    assert!(rebuild::running_debuggees(&launch(&dir)).await.unwrap().is_empty());

    // The debug session then builds and stops as usual, and leaves no lldb-dap behind.
    let before = lldb_dap_processes();
    let (manager, owner, events) = manager();
    let mut line = bp("i > 0");
    line.condition = None;
    manager.set_breakpoints("test", source.clone(), vec![line]).await.unwrap();
    let id = manager.start(launch(&dir), owner).await.expect("lldb-dap session starts");
    let (s, _) = events.stopped_after(0).await.expect("stops at the breakpoint");
    assert_eq!(s, id);
    assert!(lldb_dap_processes().len() > before.len(), "the session runs an lldb-dap");
    manager.stop(s).await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while lldb_dap_processes().len() > before.len() {
        assert!(Instant::now() < deadline, "lldb-dap is still running after the session ended");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    println!("no lldb-dap left after the session");
    std::fs::remove_dir_all(&dir).ok();
}

struct Events(Arc<Mutex<Vec<(DebugSessionId, DebugEvent)>>>);

impl Events {
    async fn stopped_after(&self, seen: usize) -> Option<(DebugSessionId, i64)> {
        let deadline = Instant::now() + Duration::from_secs(120);
        while Instant::now() < deadline {
            let (found, ended) = {
                let list = self.0.lock();
                let found = list.iter().skip(seen).find_map(|(s, e)| match e {
                    DebugEvent::Stopped { thread_id, .. } => Some((*s, *thread_id)),
                    _ => None,
                });
                (found, list.iter().skip(seen).any(|(_, e)| matches!(e, DebugEvent::Terminated)))
            };
            if found.is_some() || ended {
                return found;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        None
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs cargo and lldb-dap"]
async fn rust_syntax_is_refused_under_lldb_dap() {
    let _serial = SERIAL.lock().await;
    let dir = project("syntax");
    let source = dir.join("src/main.rs");
    let events: Arc<Mutex<Vec<(DebugSessionId, DebugEvent)>>> = Arc::default();
    let sink_events = events.clone();
    let sink: SharedSink = Arc::new(move |e: IdeEvent| {
        if let IdeEvent::Debug { session, event } = e {
            sink_events.lock().push((session, event));
        }
    });
    let owner = SessionOwner::new("test", sink);
    let manager = DebugManager::new(Arc::new(LanguageRegistry::from_configs(Vec::new())));
    let events = Events(events);

    // The Rust condition first: the session must not stop on it, and the breakpoint says why.
    manager.set_breakpoints("test", source.clone(), vec![bp("v.len() > 2")]).await.unwrap();
    let id = manager.start(launch(&dir), owner.clone()).await.expect("lldb-dap session starts");
    let deadline = Instant::now() + Duration::from_secs(120);
    let state = loop {
        let states = manager.breakpoint_states(&source);
        if let Some(message) = states.first().and_then(|s| s.message.clone()) {
            break message;
        }
        assert!(Instant::now() < deadline, "no state for the refused breakpoint: {states:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    println!("refused condition: {state}");
    assert!(state.contains("CodeLLDB") && state.contains("v.len() > 2"), "{state}");

    // A C condition stops where it holds: the fourth time round the loop.
    let seen = events.0.lock().len();
    manager.set_breakpoints("test", source.clone(), vec![bp("i > 2")]).await.unwrap();
    let (s, thread) = events.stopped_after(seen).await.expect("stops on `i > 2`");
    assert_eq!(s, id);
    let frame = manager.stack_trace(s, thread).await.unwrap().into_iter().next().unwrap();
    assert_eq!(frame.line, LOOP_LINE);
    let i = manager.evaluate_in(s, Some(frame.id), "i".into(), Some("watch".into())).await.unwrap();
    println!("stopped with i = {}", i.value);
    assert_eq!(i.value.trim(), "3");

    // A Rust watch gets the same explanation instead of lldb's C parse error.
    let error = manager.evaluate_in(s, Some(frame.id), "v.len()".into(), Some("watch".into())).await.unwrap_err();
    println!("refused watch: {}", error.message);
    assert!(error.message.contains("CodeLLDB") && error.message.contains("Rust syntax"), "{}", error.message);

    manager.stop(s).await.unwrap();
    std::fs::remove_dir_all(&dir).ok();
}

const COLLECTIONS: &str = r#"use std::collections::HashMap;

fn main() {
    let v: Vec<String> = vec!["a".to_owned(), "b".to_owned()];
    let mut m: HashMap<String, i32> = HashMap::new();
    m.insert("one".to_owned(), 1);
    let o: Option<i32> = Some(5);
    let r: Result<i32, String> = Err("bad".to_owned());
    println!("{} {} {:?} {:?}", v.len(), m.len(), o, r);
}
"#;

async fn locals(manager: &DebugManager, s: DebugSessionId, thread: i64) -> Vec<Variable> {
    let frame = manager.stack_trace(s, thread).await.unwrap().into_iter().next().unwrap();
    let scopes = manager.scopes(s, frame.id).await.unwrap();
    let local = scopes.iter().find(|sc| sc.name.to_lowercase().contains("local")).unwrap_or(&scopes[0]);
    manager.variables(s, local.variables_reference).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs cargo and lldb-dap"]
async fn the_toolchains_formatters_show_rust_collections_and_raw_view_turns_them_off() {
    let _serial = SERIAL.lock().await;
    let dir = project("collections");
    std::fs::write(dir.join("src/main.rs"), COLLECTIONS).unwrap();
    let source = dir.join("src/main.rs");
    let at = |line: u32| Breakpoint { line, condition: None, hit_condition: None, log_message: None, enabled: true };

    let (manager, owner, events) = manager();
    manager.set_breakpoints("test", source.clone(), vec![at(8)]).await.unwrap();
    manager.start(launch(&dir), owner).await.expect("lldb-dap session starts");
    let (s, thread) = events.stopped_after(0).await.expect("stops before println!");
    let vars = locals(&manager, s, thread).await;
    let get = |name: &str| vars.iter().find(|v| v.name == name).unwrap_or_else(|| panic!("{name} in {vars:?}")).clone();
    for v in &vars {
        println!("{} = {} : {:?}", v.name, v.value, v.type_name);
    }
    let v = get("v");
    assert!(v.value.contains("size=2"), "{}", v.value);
    assert!(v.type_name.as_deref().is_some_and(|t| t.starts_with("alloc::vec::Vec<alloc::string::String")), "{v:?}");
    let items = manager.variables(s, v.variables_reference).await.unwrap();
    let items: Vec<_> = items.iter().map(|i| (i.name.as_str(), i.value.as_str())).collect();
    println!("v: {items:?}");
    assert_eq!(&items[..2], [("[0]", "\"a\""), ("[1]", "\"b\"")]);
    let m = get("m");
    assert!(m.value.contains("size=1"), "{}", m.value);
    let entries = manager.variables(s, m.variables_reference).await.unwrap();
    println!("m: {:?}", entries.iter().map(|e| (&e.name, &e.value, &e.type_name)).collect::<Vec<_>>());
    assert_eq!(entries[0].value, "(\"one\", 1)");
    let pair = manager.variables(s, entries[0].variables_reference).await.unwrap();
    assert_eq!(pair.iter().map(|p| p.value.as_str()).collect::<Vec<_>>(), ["\"one\"", "1"]);
    assert_eq!(get("o").value, "Some(5)");
    assert_eq!(get("r").value, "Err(\"bad\")");
    manager.stop(s).await.unwrap();

    // Raw view: the IDE disables the formatters' category after the launch.
    let (manager, owner, events) = self::manager();
    manager.set_breakpoints("test", source.clone(), vec![at(8)]).await.unwrap();
    let mut raw = launch(&dir);
    let mut extra: serde_json::Value = serde_json::from_str(raw.extra_json.as_deref().unwrap()).unwrap();
    extra["postRunCommands"] = serde_json::json!(["type category disable Rust"]);
    raw.extra_json = Some(extra.to_string());
    manager.start(raw, owner).await.expect("lldb-dap session starts");
    let (s, thread) = events.stopped_after(0).await.expect("stops before println!");
    let vars = locals(&manager, s, thread).await;
    let v = vars.iter().find(|v| v.name == "v").unwrap();
    let fields = manager.variables(s, v.variables_reference).await.unwrap();
    println!("raw v = {} {:?}", v.value, fields.iter().map(|f| &f.name).collect::<Vec<_>>());
    assert!(!v.value.contains("size="), "{}", v.value);
    assert!(fields.iter().any(|f| f.name == "buf") && fields.iter().any(|f| f.name == "len"), "{fields:?}");
    manager.stop(s).await.unwrap();
    std::fs::remove_dir_all(&dir).ok();
}

const WATCH: &str = r#"struct Point {
    x: i32,
    y: i32,
}

fn bump(p: &mut Point) {
    p.y += 1;
    p.x += 10;
}

fn main() {
    let mut p = Point { x: 1, y: 2 };
    bump(&mut p);
    bump(&mut p);
    println!("{} {}", p.x, p.y);
}
"#;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs cargo and lldb-dap"]
async fn a_function_breakpoint_on_main_and_a_field_watchpoint_stop_where_they_should() {
    let _serial = SERIAL.lock().await;
    let dir = project("watch");
    std::fs::write(dir.join("src/main.rs"), WATCH).unwrap();
    let source = dir.join("src/main.rs");
    let main =
        FunctionBreakpoint { name: "main".into(), path: None, condition: None, hit_condition: None, enabled: true };
    let (manager, owner, events) = manager();
    manager.set_function_breakpoints("test", vec![main]).await.unwrap();
    // The line of the first `bump(&mut p)`, for the watchpoint.
    let line = Breakpoint { line: 12, condition: None, hit_condition: None, log_message: None, enabled: true };
    manager.set_breakpoints("test", source.clone(), vec![line]).await.unwrap();
    manager.start(launch(&dir), owner).await.expect("lldb-dap session starts");

    // `main` is the crate's: the first stop is in `demo::main`, at its first line, not in the C `main` around it.
    let (s, thread) = events.stopped_after(0).await.expect("stops at main");
    let top = manager.stack_trace(s, thread).await.unwrap().remove(0);
    println!("function breakpoint stop: {} line {}", top.name, top.line);
    assert_eq!((top.name.as_str(), top.line), ("demo::main", 11));

    let seen = events.0.lock().len();
    manager.resume(s, thread).await.unwrap();
    let (s, thread) = events.stopped_after(seen).await.expect("stops at the line");
    let frame = manager.stack_trace(s, thread).await.unwrap().remove(0);
    assert_eq!(frame.line, 12);
    let p = locals(&manager, s, thread).await.into_iter().find(|v| v.name == "p").expect("p");
    let info = manager.data_breakpoint_info(s, p.variables_reference, "x".into(), Some(frame.id)).await.unwrap();
    println!("watch info: {info:?}");
    let id = info.data_id.expect("p.x can be watched");
    let watch = DataBreakpoint {
        data_id: id,
        path: None,
        access_type: Some("write".into()),
        condition: None,
        hit_condition: None,
        enabled: true,
        adapter: None,
    };
    let states = manager.set_data_breakpoints("test", vec![watch]).await.unwrap();
    assert!(states[0].verified, "{states:?}");
    manager.set_breakpoints("test", source.clone(), Vec::new()).await.unwrap();

    // `bump` changes y first, then x: the stop is right after `p.x += 10`.
    let seen = events.0.lock().len();
    manager.resume(s, thread).await.unwrap();
    let (s, thread) = events.stopped_after(seen).await.expect("stops when x changes");
    let top = manager.stack_trace(s, thread).await.unwrap().remove(0);
    println!("watchpoint stop: {} line {}", top.name, top.line);
    assert_eq!(top.name, "demo::bump");
    assert!(matches!(top.line, 7 | 8), "after `p.x += 10`: {}", top.line);

    // Removed, it no longer stops: the program runs to its end.
    manager.set_data_breakpoints("test", Vec::new()).await.unwrap();
    let seen = events.0.lock().len();
    manager.resume(s, thread).await.unwrap();
    assert!(events.stopped_after(seen).await.is_none(), "no stop once the watchpoint is gone");
    std::fs::remove_dir_all(&dir).ok();
}

const MEMORY: &str = r#"fn main() {
    let bytes: &[u8] = b"hello memory";
    let n: u32 = 0x11223344;
    let p: *const u32 = &n;
    let boxed = Box::new(0x55u64);
    println!("{} {} {:?} {}", bytes.len(), n, p, boxed);
}
"#;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs cargo and lldb-dap"]
async fn memory_of_a_slice_and_a_pointer_and_the_disassembly_follows_an_instruction_step() {
    let _serial = SERIAL.lock().await;
    let dir = project("memory");
    std::fs::write(dir.join("src/main.rs"), MEMORY).unwrap();
    let source = dir.join("src/main.rs");
    let at = Breakpoint { line: 5, condition: None, hit_condition: None, log_message: None, enabled: true };
    let (manager, owner, events) = manager();
    manager.set_breakpoints("test", source, vec![at]).await.unwrap();
    manager.start(launch(&dir), owner).await.expect("lldb-dap session starts");
    let (s, thread) = events.stopped_after(0).await.expect("stops before println!");
    let caps = manager.capabilities(s).unwrap();
    assert!(caps.read_memory && caps.disassemble && caps.instruction_stepping, "{caps:?}");
    let vars = locals(&manager, s, thread).await;
    let get = |name: &str| vars.iter().find(|v| v.name == name).unwrap_or_else(|| panic!("{name} in {vars:?}")).clone();

    // A slice's own address holds its pointer and length; its first item's is where the bytes are.
    let bytes = get("bytes");
    let items = manager.variables(s, bytes.variables_reference).await.unwrap();
    let start = items[0].memory_reference.clone().expect("the first item's address");
    let block = manager.read_memory(s, start.clone(), 0, 12).await.unwrap();
    println!("bytes at {start}: {:?}", String::from_utf8_lossy(&block.data));
    assert_eq!(block.data, b"hello memory");
    // A raw pointer's value is where it points.
    let p = get("p");
    println!("p = {} : {:?}", p.value, p.type_name);
    let pointee = u64::from_str_radix(p.value.trim_start_matches("0x"), 16).unwrap();
    let block = manager.read_memory(s, format!("0x{pointee:X}"), 0, 4).await.unwrap();
    assert_eq!(block.data, 0x11223344u32.to_le_bytes());
    let frame = manager.stack_trace(s, thread).await.unwrap().remove(0).id;
    let n = manager.evaluate_in(s, Some(frame), "&n".into(), Some("watch".into())).await.unwrap();
    println!("&n = {} : {:?} mem={:?}", n.value, n.type_name, n.memory_reference);

    let top = manager.stack_trace(s, thread).await.unwrap().remove(0);
    let pc = top.instruction_pointer_reference.clone().expect("a pc");
    let lines = manager.disassemble(s, pc.clone(), 8, 48).await.unwrap();
    for i in lines.iter().take(4) {
        println!("{}{} {}", if i.address == pc { "> " } else { "  " }, i.address, i.instruction);
    }
    let at = lines.iter().position(|i| i.address == pc).expect("the pc among the instructions");
    let seen = events.0.lock().len();
    manager.step_instruction(s, thread, ide_dap::StepKind::Over).await.unwrap();
    let (s, thread) = events.stopped_after(seen).await.expect("stops after the instruction");
    let next = manager.stack_trace(s, thread).await.unwrap().remove(0).instruction_pointer_reference;
    println!("pc {pc} -> {next:?}");
    assert_eq!(next.as_deref(), Some(lines[at + 1].address.as_str()), "the next instruction");
    manager.stop(s).await.unwrap();
    std::fs::remove_dir_all(&dir).ok();
}

const TESTS: &str = r#"#[cfg(test)]
mod tests {
    #[test]
    fn other() {
        println!("other ran");
    }

    #[test]
    fn parse_a() {
        println!("parse_a ran");
    }

    #[test]
    #[ignore]
    fn slow() {
        println!("slow ran");
    }
}
"#;

/// The filter language of nextest (`-E`) means nothing to the test binary the debugger starts: a breakpoint in a test
/// it leaves out is not reached, one in a selected test is.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs cargo, cargo-nextest and lldb-dap"]
async fn a_nextest_filterset_selects_the_tests_that_are_debugged() {
    // nextest sets `NEXTEST_PROFILE` for the tests it runs, and the nextest started here would look for that profile in
    // the sample: the test runs again in a process without it.
    const PROFILE: &str = "NEXTEST_PROFILE";
    if std::env::var_os(PROFILE).is_some() {
        let name = "a_nextest_filterset_selects_the_tests_that_are_debugged";
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--ignored", "--nocapture"])
            .env_remove(PROFILE)
            .stderr(std::process::Stdio::inherit())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        // A name that matches no test also exits with 0.
        assert!(out.status.success() && said.contains("1 passed"), "{}\n{said}", out.status);
        return;
    }
    let _serial = SERIAL.lock().await;
    let dir = project("nextest");
    std::fs::write(dir.join("src/lib.rs"), TESTS).unwrap();
    let list = |filter: &str| ["nextest", "list", "--message-format", "json", "-E", filter].map(str::to_owned);
    let config = |filter: &str| LaunchConfig {
        extra_json: Some(
            serde_json::json!({ "cargo": { "args": ["test", "--no-run"], "nextestList": list(filter) }, "env": [] })
                .to_string(),
        ),
        ..launch(&dir)
    };
    let (manager, owner, events) = manager();
    let at = |line| Breakpoint { line, condition: None, ..bp("") };
    manager.set_breakpoints("test", dir.join("src/lib.rs"), vec![at(4), at(9)]).await.unwrap();
    let id = manager.start(config("test(parse)"), owner.clone()).await.expect("lldb-dap session starts");
    let (s, thread) = events.stopped_after(0).await.expect("stops in the selected test");
    assert_eq!(s, id);
    let frames = manager.stack_trace(s, thread).await.unwrap();
    assert_eq!(frames[0].line, 9, "{frames:?}");
    let seen = events.0.lock().len();
    manager.resume(s, thread).await.unwrap();
    assert_eq!(events.stopped_after(seen).await, None, "the other test does not run");

    // All ignored tests, and with them not the ordinary ones.
    let only: Vec<String> = list("all()").into_iter().chain(["--run-ignored", "only"].map(str::to_owned)).collect();
    let cargo = serde_json::json!({ "cargo": { "args": ["test", "--no-run"], "nextestList": only }, "env": [] });
    let config_only = LaunchConfig { extra_json: Some(cargo.to_string()), ..launch(&dir) };
    manager.set_breakpoints("test", dir.join("src/lib.rs"), vec![at(4), at(9), at(15)]).await.unwrap();
    let seen = events.0.lock().len();
    let id = manager.start(config_only, owner.clone()).await.expect("lldb-dap session starts");
    let (s, thread) = events.stopped_after(seen).await.expect("stops in the ignored test");
    assert_eq!(s, id);
    let frames = manager.stack_trace(s, thread).await.unwrap();
    assert_eq!(frames[0].line, 15, "{frames:?}");
    let seen = events.0.lock().len();
    manager.resume(s, thread).await.unwrap();
    assert_eq!(events.stopped_after(seen).await, None, "the ordinary tests do not run");

    // The default filter of the profile that the configuration's environment names.
    std::fs::create_dir(dir.join(".config")).unwrap();
    std::fs::write(dir.join(".config/nextest.toml"), "[profile.ci]\ndefault-filter = \"test(other)\"\n").unwrap();
    let env = BTreeMap::from([("NEXTEST_PROFILE".to_owned(), "ci".to_owned())]);
    let seen = events.0.lock().len();
    manager.start(LaunchConfig { env, ..config("all()") }, owner.clone()).await.expect("lldb-dap session starts");
    let (s, thread) = events.stopped_after(seen).await.expect("stops in the test of the profile");
    let frames = manager.stack_trace(s, thread).await.unwrap();
    assert_eq!(frames[0].line, 4, "{frames:?}");
    let seen = events.0.lock().len();
    manager.resume(s, thread).await.unwrap();
    assert_eq!(events.stopped_after(seen).await, None, "the tests outside the profile do not run");

    let error = manager.start(config("test(nope)"), owner.clone()).await.unwrap_err();
    assert!(error.message.contains("No test matches"), "{}", error.message);
    let error = manager.start(config("test(nope"), owner).await.unwrap_err();
    assert!(error.message.contains("expected close parenthesis"), "{}", error.message);
    std::fs::remove_dir_all(&dir).ok();
}

/// The configuration of a test's icon under CodeLLDB: that test alone runs, its collections show their items, and
/// what CodeLLDB cannot evaluate is said.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs cargo and codelldb"]
async fn one_test_is_debugged_with_codelldb() {
    let _serial = SERIAL.lock().await;
    let dir = project("codelldb");
    let tests = "#[cfg(test)]\nmod tests {\n    #[test]\n    fn other() {\n        println!(\"other ran\");\n    }\n\n    #[test]\n    fn sums() {\n        let mut all: Vec<String> = Vec::new();\n        for n in 0..4 {\n            let next = n + 1;\n            all.push(format!(\"item {}\", next - 1));\n        }\n        assert_eq!(all.len(), 4);\n    }\n}\n";
    std::fs::write(dir.join("src/lib.rs"), tests).unwrap();
    let source = dir.join("src/lib.rs");
    let (manager, owner, events) = manager();
    let at = |line, condition: Option<&str>| Breakpoint { line, condition: condition.map(str::to_owned), ..bp("") };
    let breakpoints = vec![at(4, None), at(11, Some("/py len($all) == 2")), at(14, None)];
    manager.set_breakpoints("test", source.clone(), breakpoints).await.unwrap();
    let extra = serde_json::json!({ "cargo": { "args": ["test", "--no-run", "--lib"] } });
    let config = LaunchConfig {
        adapter: "codelldb".into(),
        args: ["tests::sums", "--exact"].map(str::to_owned).to_vec(),
        extra_json: Some(extra.to_string()),
        ..launch(&dir)
    };
    let id = manager.start(config, owner).await.expect("the codelldb session starts");
    let (s, thread) = events.stopped_after(0).await.expect("stops where the condition holds");
    assert_eq!(s, id);
    let frames = manager.stack_trace(s, thread).await.unwrap();
    assert_eq!(frames[0].line, 11, "{frames:?}");
    let vars = locals(&manager, s, thread).await;
    let all = vars.iter().find(|v| v.name == "all").unwrap_or_else(|| panic!("{vars:?}"));
    let items = manager.variables(s, all.variables_reference).await.unwrap();
    let items: Vec<_> = items.iter().take(2).map(|i| i.value.as_str()).collect();
    assert_eq!(items, ["\"item 0\"", "\"item 1\""], "{}", all.value);
    for (expression, value) in [("n", "2"), ("/py len($all)", "2"), ("all[1]", "\"item 1\"")] {
        let found = manager.evaluate(s, Some(frames[0].id), expression.into()).await.unwrap();
        assert_eq!(found.value, value, "{expression}");
    }
    let error = manager.evaluate(s, Some(frames[0].id), "all.len()".into()).await.unwrap_err();
    assert!(error.message.contains("/py len($v)"), "{}", error.message);
    // LLDB stops at a line once for each place in the code it has. None of them is in the other test.
    let (mut at, mut lines) = (Some((s, thread)), Vec::new());
    while let Some((s, thread)) = at {
        let seen = events.0.lock().len();
        manager.resume(s, thread).await.unwrap();
        at = events.stopped_after(seen).await;
        if let Some((s, thread)) = at {
            lines.push(manager.stack_trace(s, thread).await.unwrap()[0].line);
        }
    }
    assert!(!lines.is_empty() && lines.iter().all(|line| *line == 14), "{lines:?}");
    std::fs::remove_dir_all(&dir).ok();
}
