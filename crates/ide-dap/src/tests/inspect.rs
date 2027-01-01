use super::{FakeDisassembler, Script, bp, config, harness};
use crate::adapter;
use crate::model::{LaunchConfig, StepInTarget, StepKind};
use crate::protocol::{frame_from, variable_from};
use crate::session::disassembly::MAX_INSTRUCTIONS;
use crate::session::memory::{MAX_READ, MemoryBlock};
use crate::tests::breakpoints::requests;
use crate::tests::jvm::attach::java_config;
use ide_core::event::DebugEvent;
use ide_language::LanguageRegistry;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[tokio::test]
async fn memory_view_reads_memory_from_a_reference() {
    let h = harness(Script { read_memory: true, ..Script::default() });
    let id = h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    assert_eq!(
        h.request("initialize")["arguments"]["supportsMemoryReferences"],
        true,
        "adapters only send references when asked"
    );
    assert!(h.manager.capabilities(id).unwrap().read_memory);

    let pointer = h.manager.evaluate_in(id, Some(10), "&msg[0]".into(), Some("watch".into())).await.unwrap();
    assert_eq!(pointer.memory_reference.as_deref(), Some("0x1000"));
    let plain = h.manager.evaluate(id, Some(10), "n".into()).await.unwrap();
    assert_eq!(plain.memory_reference, None);

    let block = h.manager.read_memory(id, "0x1000".into(), 0, 8).await.unwrap();
    assert_eq!(block, MemoryBlock { address: "0x1000".into(), data: (0..8).collect(), unreadable_bytes: 0 });
    assert_eq!(h.request("readMemory")["arguments"], json!({"memoryReference": "0x1000", "offset": 0, "count": 8}));

    // Paging back and forth goes through `offset` on the same reference; the end of the mapping
    // comes back as unreadable bytes.
    let block = h.manager.read_memory(id, "0x1000".into(), 8, 16).await.unwrap();
    assert_eq!((block.address.as_str(), block.data.len(), block.unreadable_bytes), ("0x1008", 8, 8));
    assert_eq!(block.data[0], 0x08);

    // Unmapped memory is the adapter's error, and the session goes on.
    let err = h.manager.read_memory(id, "0x1000".into(), 0x20, 16).await.unwrap_err();
    assert!(err.to_string().contains("Cannot access memory at address 0x1020"), "{err}");
    assert!(!h.manager.threads(id).await.unwrap().is_empty());

    let _ = h.manager.read_memory(id, "0x1000".into(), 0, u32::MAX).await;
    let last = h.log.lock().iter().rev().find(|m| m["command"] == "readMemory").cloned().unwrap();
    assert_eq!(last["arguments"]["count"], MAX_READ, "one read never asks for more than a few pages");
    h.manager.stop(id).await.unwrap();
}

#[tokio::test]
async fn java_repl_executes_assignment_statements_through_set_variable() {
    let h = harness(Script { java_assignment_values: true, ..Script::default() });
    let id = h.start(LaunchConfig { adapter: adapter::JAVA_ANALYZER.into(), ..config() }).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    h.manager.stack_trace(id, 1).await.unwrap();

    let array = h.manager.evaluate_in(id, Some(10), r#"args[1] = "sadas";"#.into(), Some("repl".into())).await.unwrap();
    assert_eq!(array.name, r#"args[1] = "sadas";"#);
    {
        let log = h.log.lock();
        let evaluate =
            log.iter().find(|m| m["command"] == "evaluate" && m["arguments"]["expression"] == "args").unwrap();
        assert_eq!(evaluate["arguments"], json!({"expression": "args", "context": "repl", "frameId": 10}));
        let set = log.iter().find(|m| m["command"] == "setVariable").unwrap();
        assert_eq!(set["arguments"], json!({"variablesReference": 300, "name": "1", "value": r#""sadas""#}));
    }

    h.manager
        .evaluate_in(id, Some(10), "{ x = 4; service.refresh(); x = x + 1; }".into(), Some("repl".into()))
        .await
        .unwrap();
    let sets: Vec<Value> = requests(&h, "setVariable");
    assert_eq!(sets[1], json!({"variablesReference": 100, "name": "x", "value": "4"}));
    assert_eq!(sets[2], json!({"variablesReference": 100, "name": "x", "value": "x + 1"}));

    {
        let log = h.log.lock();
        let commands: Vec<&str> = log
            .iter()
            .filter_map(|m| match m["command"].as_str()? {
                "setVariable" => m["arguments"]["value"].as_str(),
                "evaluate" => m["arguments"]["expression"].as_str(),
                _ => None,
            })
            .collect();
        assert_eq!(commands, ["args", r#""sadas""#, "4", "service.refresh()", "x + 1"]);
    }

    let evaluations = requests(&h, "evaluate").len();
    assert!(h.manager.evaluate_in(id, Some(11), "lookup().field = x".into(), Some("repl".into())).await.is_err());
    assert!(h.manager.evaluate_in(id, Some(11), "args[1] = x".into(), Some("repl".into())).await.is_err());
    assert_eq!(requests(&h, "evaluate").len(), evaluations, "an unsupported frame must not invoke receiver methods");
    for (input, context) in [("x = 3; if (true) x = 5;", "repl"), ("x = 3", "watch")] {
        let _ = h.manager.evaluate_in(id, Some(10), input.into(), Some(context.into())).await;
        assert_eq!(requests(&h, "evaluate").last().unwrap()["expression"], input);
    }
    assert_eq!(requests(&h, "setVariable").len(), 3);
    let result =
        h.manager.evaluate_in(id, Some(10), "{ service.refresh(); }".into(), Some("repl".into())).await.unwrap();
    assert_eq!(result.evaluate_name, None);
    h.manager.stop(id).await.unwrap();
}

#[tokio::test]
async fn java_repl_aborts_before_index_evaluation_when_the_receiver_outlives_the_stop() {
    let release = Arc::new(tokio::sync::Notify::new());
    let h = harness(Script {
        java_assignment_values: true,
        java_resume_during_request: Some(("evaluate", release.clone())),
        ..Script::default()
    });
    let id = h.start(LaunchConfig { adapter: adapter::JAVA_ANALYZER.into(), ..config() }).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { thread_id: 1, .. })).await;
    h.manager.stack_trace(id, 1).await.unwrap();

    let mgr = h.manager.clone();
    let pending =
        tokio::spawn(async move { mgr.evaluate(id, Some(10), "args[nextIndex()] = replacement()".into()).await });
    h.wait_event(|e| matches!(e, DebugEvent::Continued { thread_id: 1, .. })).await;
    release.notify_one();
    let result = pending.await.unwrap();
    assert!(result.unwrap_err().message.contains("evaluation frame"));
    let evals = requests(&h, "evaluate");
    assert_eq!(evals.len(), 1);
    assert_eq!(evals[0]["expression"], "args");
    assert!(requests(&h, "setVariable").is_empty());
    h.manager.stop(id).await.unwrap();
}

#[tokio::test]
async fn java_repl_does_not_write_a_resumed_locals_frame_while_another_thread_is_paused() {
    let release = Arc::new(tokio::sync::Notify::new());
    let h = harness(Script { java_resume_during_request: Some(("variables", release.clone())), ..Script::default() });
    let id = h.start(LaunchConfig { adapter: adapter::JAVA_ANALYZER.into(), ..config() }).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { thread_id: 2, .. })).await;
    h.manager.stack_trace(id, 1).await.unwrap();

    let mgr = h.manager.clone();
    let pending = tokio::spawn(async move { mgr.evaluate(id, Some(10), "x = 4;".into()).await });
    h.wait_event(|e| matches!(e, DebugEvent::Continued { thread_id: 1, .. })).await;
    assert_eq!(h.manager.session(id).unwrap().suspended.stopped_thread(), Some(2));
    release.notify_one();
    assert!(pending.await.unwrap().unwrap_err().message.contains("evaluation frame"));
    assert!(requests(&h, "setVariable").is_empty());
    h.manager.stop(id).await.unwrap();
}

#[tokio::test]
async fn memory_view_says_when_the_adapter_cannot_read_memory() {
    let h = harness(Script::default());
    let id = h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    assert!(!h.manager.capabilities(id).unwrap().read_memory);
    let err = h.manager.read_memory(id, "0x1000".into(), 0, 16).await.unwrap_err();
    assert_eq!(err.kind, ide_core::error::ErrorKind::Unavailable);
    assert!(err.to_string().contains("debug adapter `debugpy` cannot read memory"), "{err}");
    assert!(!h.commands().iter().any(|c| c == "readMemory"), "nothing is sent to an adapter without support");
    h.manager.stop(id).await.unwrap();
}

#[test]
fn variables_keep_their_memory_reference() {
    let v = variable_from(
        &json!({"name": "words", "value": "0x4010", "variablesReference": 3, "memoryReference": "0x4010"}),
    );
    assert_eq!(v.memory_reference.as_deref(), Some("0x4010"));
    assert_eq!(variable_from(&json!({"name": "n", "value": "1", "memoryReference": ""})).memory_reference, None);
    let json = serde_json::to_value(variable_from(&json!({"name": "n", "value": "1"}))).unwrap();
    assert!(json.get("memoryReference").is_none(), "absent, not null, for the UI's optional field");
}

#[tokio::test]
async fn disassembly_reads_instructions_around_the_instruction_pointer() {
    let h = harness(Script { disassemble: Some(FakeDisassembler::Lldb), ..Script::default() });
    let id = h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    let caps = h.manager.capabilities(id).unwrap();
    assert!(caps.disassemble && caps.instruction_stepping);

    let list = h.manager.disassemble(id, "0x1010".into(), 2, 5).await.unwrap();
    let addresses: Vec<&str> = list.iter().map(|i| i.address.as_str()).collect();
    assert_eq!(addresses, ["0x1008", "0x100c", "0x1010", "0x1014", "0x1018"]);
    assert_eq!((list[2].instruction.as_str(), list[2].bytes.as_deref()), ("insn 4", Some("90909090")));
    assert_eq!(
        requests(&h, "disassemble")[0],
        json!({"memoryReference": "0x1010", "offset": 0, "instructionOffset": -2, "instructionCount": 5, "resolveSymbols": true})
    );

    // Before the first mapped instruction the adapter pads; the padding is not shown.
    let list = h.manager.disassemble(id, "0x1004".into(), 4, 6).await.unwrap();
    let addresses: Vec<&str> = list.iter().map(|i| i.address.as_str()).collect();
    assert_eq!(addresses, ["0x1000", "0x1004", "0x1008"]);

    let _ = h.manager.disassemble(id, "0x1000".into(), 0, u32::MAX).await;
    assert_eq!(requests(&h, "disassemble").last().unwrap()["instructionCount"], MAX_INSTRUCTIONS);
    h.manager.stop(id).await.unwrap();
}

#[tokio::test]
async fn disassembly_starts_at_the_instruction_pointer_when_the_adapter_cannot_go_back() {
    let h = harness(Script { disassemble: Some(FakeDisassembler::Gdb), ..Script::default() });
    let id = h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    // GDB's answer to "4 before" leaves out the instruction pointer; the view asks again from it.
    let list = h.manager.disassemble(id, "0x1010".into(), 4, 10).await.unwrap();
    assert_eq!(list.first().map(|i| i.address.as_str()), Some("0x1010"));
    assert_eq!(list.len(), 6);
    let offsets: Vec<Value> = requests(&h, "disassemble").iter().map(|r| r["instructionOffset"].clone()).collect();
    assert_eq!(offsets, [json!(-4), json!(0)]);
    h.manager.stop(id).await.unwrap();
}

#[tokio::test]
async fn instruction_steps_send_the_granularity_and_line_steps_do_not() {
    let h = harness(Script { disassemble: Some(FakeDisassembler::Lldb), ..Script::default() });
    let id = h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    h.manager.step_instruction(id, 1, StepKind::Into).await.unwrap();
    assert_eq!(requests(&h, "stepIn").last().unwrap(), &json!({"threadId": 1, "granularity": "instruction"}));
    h.manager.step(id, 1, StepKind::Over).await.unwrap();
    assert_eq!(requests(&h, "next").last().unwrap(), &json!({"threadId": 1}));
    h.manager.stop(id).await.unwrap();
}

#[tokio::test]
async fn disassembly_and_instruction_steps_say_when_the_adapter_cannot() {
    let h = harness(Script::default());
    let id = h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    let caps = h.manager.capabilities(id).unwrap();
    assert!(!caps.disassemble && !caps.instruction_stepping);
    let err = h.manager.disassemble(id, "0x1000".into(), 0, 16).await.unwrap_err();
    assert_eq!(err.kind, ide_core::error::ErrorKind::Unavailable);
    assert!(err.to_string().contains("debug adapter `debugpy` cannot disassemble"), "{err}");
    let err = h.manager.step_instruction(id, 1, StepKind::Over).await.unwrap_err();
    assert_eq!(err.kind, ide_core::error::ErrorKind::Unavailable);
    let sent = h.commands();
    assert!(!sent.iter().any(|c| c == "disassemble" || c == "next"), "nothing is sent to an adapter without support");
    h.manager.stop(id).await.unwrap();
}

#[test]
fn frames_keep_their_instruction_pointer() {
    let f = frame_from(&json!({"id": 1, "name": "atoi", "line": 0, "instructionPointerReference": "0x7ffff7c4a2e0"}));
    assert_eq!(f.instruction_pointer_reference.as_deref(), Some("0x7ffff7c4a2e0"));
    let json = serde_json::to_value(frame_from(&json!({"id": 1, "name": "main"}))).unwrap();
    assert!(json.get("instructionPointerReference").is_none());
}

#[test]
fn frames_drop_pseudo_paths_of_referenced_sources() {
    let frame = |path: &str, reference: i64| {
        frame_from(&json!({"id": 1, "name": "f", "line": 1,
            "source": {"path": path, "sourceReference": reference}}))
        .path
    };
    let lldb = "/usr/lib/swift/libswiftCore.dylib`swift_willThrow";
    assert_eq!(frame(lldb, 1), None, "lldb-dap disassembly");
    assert_eq!(frame(lldb, 0).as_deref(), Some(Path::new(lldb)), "no reference: kept as sent");
    let here = env!("CARGO_MANIFEST_DIR");
    assert_eq!(frame(here, 3).as_deref(), Some(Path::new(here)), "an existing file");
    assert!(frame("jdt://contents/rt.jar/java.lang/String.class", 2).is_some(), "not a file path");
}

#[tokio::test]
async fn smart_step_into_and_reset_frame() {
    let h = harness(Script::default());
    let id = h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    let targets = h.manager.step_in_targets(id, 10).await.unwrap();
    assert_eq!(targets.len(), 2);
    assert_eq!(
        targets[0],
        StepInTarget { id: 1, label: "parse()".into(), line: Some(4), column: Some(8), end_column: Some(15) }
    );
    assert_eq!(targets[1].line, None);
    h.manager.step_in_target(id, 1, 2).await.unwrap();
    assert_eq!(requests(&h, "stepIn").last().unwrap(), &json!({"threadId": 1, "targetId": 2}));

    h.manager.restart_frame(id, 11).await.unwrap();
    assert_eq!(h.request("restartFrame")["arguments"], json!({"frameId": 11}));
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { reason, .. } if reason == "restart")).await;
    h.manager.stop(id).await.unwrap();
}

#[tokio::test]
async fn set_next_statement_moves_the_execution_point() {
    let h = harness(Script::default());
    let path = PathBuf::from("/p/a.py");
    let id = h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    assert!(h.manager.capabilities(id).unwrap().goto_targets);

    h.manager.set_next_statement(id, 1, path.clone(), 9).await.unwrap();
    assert_eq!(
        h.request("gotoTargets")["arguments"],
        json!({"source": {"path": "/p/a.py", "name": "a.py"}, "line": 10})
    );
    assert_eq!(requests(&h, "goto"), [json!({"threadId": 1, "targetId": 10})]);
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { reason, .. } if reason == "goto")).await;
    assert!(!h.commands().contains(&"continue".to_owned()));

    let none = h.manager.set_next_statement(id, 1, path.clone(), 98).await.unwrap_err();
    assert!(none.message.contains("line 99"), "{}", none.message);
    assert_eq!(requests(&h, "goto").len(), 1, "no target, nothing to go to");

    let refused = h.manager.set_next_statement(id, 1, path, 97).await.unwrap_err();
    assert!(refused.message.contains("middle of a block"), "{}", refused.message);
    h.manager.stop(id).await.unwrap();
}

#[tokio::test]
async fn set_next_statement_is_not_offered_for_codelldb() {
    let h = harness(Script::default());
    let id = h.start(LaunchConfig { adapter: "codelldb".into(), ..config() }).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    assert!(!h.manager.capabilities(id).unwrap().goto_targets);
    h.manager.set_next_statement(id, 1, PathBuf::from("/p/a.rs"), 9).await.unwrap_err();
    assert!(!h.commands().contains(&"gotoTargets".to_owned()));
    h.manager.stop(id).await.unwrap();
}

#[tokio::test]
async fn a_stack_trace_with_levels_asks_the_adapter_for_that_many_frames() {
    let h = harness(Script::default());
    let id = h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    h.manager.stack_trace_levels(id, 1, Some(8)).await.unwrap();
    h.manager.stack_trace(id, 1).await.unwrap();
    let levels: Vec<Option<u64>> = h
        .log
        .lock()
        .iter()
        .filter(|m| m["command"] == "stackTrace")
        .map(|m| m["arguments"]["levels"].as_u64())
        .collect();
    assert_eq!(levels, [Some(8), Some(400)]);
    h.manager.stop(id).await.unwrap();
}

#[tokio::test]
async fn stack_trace_leaves_out_a_frame_the_adapter_cannot_describe() {
    let h = harness(Script { failing_frame: Some(1), ..Script::default() });
    let id = h.start(config()).await.unwrap();
    let frames = h.manager.stack_trace(id, 1).await.unwrap();
    assert_eq!(frames.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["f0", "f2"]);
    h.manager.stop(id).await.unwrap();

    let h = harness(Script { failing_frame: Some(0), ..Script::default() });
    let id = h.start(config()).await.unwrap();
    let error = h.manager.stack_trace(id, 1).await.unwrap_err();
    assert!(error.message.contains("<generated>"), "{error:?}");
    h.manager.stop(id).await.unwrap();
}

#[cfg(windows)]
#[tokio::test]
async fn netcoredbg_windows_source_paths_round_trip() {
    let client = "D:/work/LoginController.cs";
    let native = r"D:\work\LoginController.cs";
    let h = harness(Script { source_path: Some(native.into()), ..Script::default() });
    let path = PathBuf::from(client);
    h.manager.set_breakpoints(&h.owner.key, path.clone(), vec![bp(25)]).await.unwrap();
    let mut cfg = config();
    cfg.adapter = "netcoredbg".into();
    let id = h.start(cfg).await.unwrap();
    assert_eq!(h.request("setBreakpoints")["arguments"]["source"]["path"], native);
    let frames = h.manager.stack_trace(id, 1).await.unwrap();
    assert_eq!(frames[0].path.as_deref(), Some(path.as_path()));
    h.manager.stop(id).await.unwrap();
}

#[tokio::test]
async fn java_windows_source_paths_for_launch_and_attach() {
    for request in ["launch", "attach"] {
        for (client, native, returned) in [
            ("C:/work/Main.java", r"C:\work\Main.java", r"C:\work\Main.java"),
            ("C:/work/Main.java", r"C:\work\Main.java", "C:/work/Main.java"),
            (r"c:\work\Main.java", r"c:\work\Main.java", "c:/work/Main.java"),
            (r"D:/my project\Main.java", r"D:\my project\Main.java", r"D:\my project\Main.java"),
            ("//server/share/Main.java", r"\\server\share\Main.java", "//server/share/Main.java"),
            (r"\\server\share/Main.java", r"\\server\share\Main.java", "//server/share/Main.java"),
            ("/work/Main.java", "/work/Main.java", "/work/Main.java"),
        ] {
            let h = harness(Script { source_path: Some(returned.into()), ..Script::default() });
            let path = PathBuf::from(client);
            h.manager.set_breakpoints(&h.owner.key, path.clone(), vec![bp(4)]).await.unwrap();
            let mut cfg = config();
            cfg.adapter = "java-debug".into();
            cfg.request = request.into();
            let id = h.start(cfg).await.unwrap();
            assert_eq!(h.request("initialize")["arguments"]["pathFormat"], "path");
            assert_eq!(h.request("setBreakpoints")["arguments"]["source"]["path"], native);
            let commands = h.commands();
            assert!(
                commands.iter().position(|c| c == "setBreakpoints").unwrap()
                    < commands.iter().position(|c| c == "configurationDone").unwrap()
            );
            let frames = h.manager.stack_trace(id, 1).await.unwrap();
            assert_eq!(frames[0].path.as_deref(), Some(path.as_path()));
            h.wait_event(|e| {
                matches!(e, DebugEvent::BreakpointsChanged { path: p } if p.as_ref() == path.as_path())
                    && h.manager.breakpoint_states(&path)[0].message.as_deref() == Some("moved")
            })
            .await;
            assert_eq!(h.manager.breakpoint_states(&path)[0].message.as_deref(), Some("moved"));
            h.manager.stop(id).await.unwrap();
        }
    }
}

#[tokio::test]
async fn lazy_variables_are_resolved_when_the_adapter_declares_them_safe() {
    let h = harness(Script::default());
    let id = h.start(java_config("launch")).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    let vars = h.manager.variables(id, 200).await.unwrap();
    let order = &vars[0];
    assert_eq!(
        (order.name.as_str(), order.value.as_str(), order.type_name.as_deref()),
        ("order", "Order@7 \"Order(1)\"", Some("Order"))
    );
    assert_eq!((order.variables_reference, order.lazy), (202, false));
    assert_eq!(order.evaluate_name.as_deref(), Some("order"));
    assert_eq!((vars[1].name.as_str(), vars[1].lazy), ("n", false));
}

#[tokio::test]
async fn lazy_variables_stay_lazy_for_other_adapters() {
    let h = harness(Script::default());
    let id = h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    let vars = h.manager.variables(id, 200).await.unwrap();
    assert_eq!((vars[0].value.as_str(), vars[0].variables_reference, vars[0].lazy), ("Order@7", 201, true));
    assert_eq!(requests(&h, "variables").len(), 1, "nothing is computed until asked for");

    let order = h.manager.resolve_variable(id, vars[0].clone()).await.unwrap();
    assert_eq!((order.name.as_str(), order.value.as_str()), ("order", "Order@7 \"Order(1)\""));
    assert_eq!((order.variables_reference, order.lazy), (202, false));
    let n = h.manager.resolve_variable(id, vars[1].clone()).await.unwrap();
    assert_eq!((n.value.as_str(), requests(&h, "variables").len()), ("2", 2), "only lazy values are computed");
}

#[test]
fn java_debug_declares_its_lazy_variables_safe_to_resolve() {
    let languages = LanguageRegistry::load(None).unwrap();
    for registry in [&languages, &LanguageRegistry::from_configs(Vec::new())] {
        assert!(adapter::find_config(registry, "java-debug").unwrap().resolve_lazy_variables);
        assert!(!adapter::find_config(registry, "js-debug").unwrap().resolve_lazy_variables);
    }
}
