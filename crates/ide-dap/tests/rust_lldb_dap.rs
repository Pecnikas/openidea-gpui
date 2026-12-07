//! A Rust program built by cargo and debugged with the real lldb-dap: a breakpoint condition and a
//! watch in Rust syntax, which lldb-dap would parse as C, are refused with a message that names
//! CodeLLDB; a C condition on a number (`i > 2`) still stops where it holds. (lldb's C evaluator
//! misreads fields of Rust structs, such as a `Vec`'s `len`, so the message does not suggest them.)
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

fn project() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rust-lldb-dap-{}", std::process::id()));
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

struct Events(Arc<Mutex<Vec<(DebugSessionId, DebugEvent)>>>);

impl Events {
    async fn stopped_after(&self, seen: usize) -> Option<(DebugSessionId, i64)> {
        let deadline = Instant::now() + Duration::from_secs(120);
        while Instant::now() < deadline {
            let list = self.0.lock();
            if let Some(found) = list.iter().skip(seen).find_map(|(s, e)| match e {
                DebugEvent::Stopped { thread_id, .. } => Some((*s, *thread_id)),
                _ => None,
            }) {
                return Some(found);
            }
            if list.iter().skip(seen).any(|(_, e)| matches!(e, DebugEvent::Terminated)) {
                return None;
            }
            drop(list);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        None
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs cargo and lldb-dap"]
async fn rust_syntax_is_refused_under_lldb_dap() {
    let dir = project();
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
