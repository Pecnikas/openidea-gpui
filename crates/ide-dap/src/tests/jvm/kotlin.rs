use crate::jvm::{kotlin, kotlin_frames, kotlin_lsp};
use crate::manager::{DebugManager, REQUEST_TIMEOUT};
use crate::model::{LaunchConfig, StepKind};
use crate::tests::breakpoints::requests;
use crate::tests::jvm::attach::{java_config, kotlin_attach};
use crate::tests::{Harness, Script, bp, config, harness, recording_owner};
use ide_core::IdeEvent;
use ide_core::event::DebugEvent;
use ide_language::LanguageRegistry;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

#[tokio::test]
async fn kotlin_configures_without_configuration_done_response() {
    let h = harness(Script { ignore_configuration_done: true, ..Default::default() });
    let project = tempfile::tempdir().unwrap();
    let path = project.path().join("Main.kt");
    std::fs::write(&path, "package org.example\nfun main() {}\n").unwrap();
    h.manager.set_breakpoints(&h.owner.key, path.clone(), vec![bp(1)]).await.unwrap();
    let mut config = config();
    config.adapter = kotlin::ADAPTER.into();
    config.request = "attach".into();
    config.cwd = Some(project.path().to_owned().into());
    config.extra_json = Some(json!({"projectRoot": project.path(), "hostName": "127.0.0.1", "port": 5005}).to_string());
    let id = tokio::time::timeout(Duration::from_secs(2), h.start(config)).await.unwrap().unwrap();
    let root = PathBuf::from(h.request("attach")["arguments"]["projectRoot"].as_str().unwrap());
    assert!(!root.starts_with(project.path()));
    let request = h.request("setBreakpoints");
    assert_eq!(request["arguments"]["source"]["name"], "Main.kt");
    let mapped = PathBuf::from(request["arguments"]["source"]["path"].as_str().unwrap());
    assert!(mapped.starts_with(&root));
    assert!(mapped.is_file());
    assert_eq!(h.manager.session(id).unwrap().client_path(mapped.to_str().unwrap()), Some(path));
    h.manager.stop(id).await.unwrap();
}

/// Requires a compiled no-delay reporter fixture (Main.kt, package org.example,
/// loop at line 5, println(i) at line 6), and the unmodified official adapter.
/// KOTLIN_PROBE_CONFIG is a LaunchConfig JSON file; KOTLIN_PROBE_ADAPTER is its executable.
#[tokio::test]
#[ignore = "requires official Kotlin adapter and compiled reporter fixture"]
async fn kotlin_official_release_ten_no_delay_runs() {
    let config: LaunchConfig = serde_json::from_slice(
        &std::fs::read(std::env::var("KOTLIN_PROBE_CONFIG").expect("KOTLIN_PROBE_CONFIG")).unwrap(),
    )
    .unwrap();
    let adapter = std::env::var("KOTLIN_PROBE_ADAPTER").expect("KOTLIN_PROBE_ADAPTER");
    let source = PathBuf::from(config.cwd.clone().unwrap()).join("src/main/kotlin/Main.kt");
    for run in 1..=10 {
        let (owner, events) = recording_owner("kotlin-probe");
        let manager = DebugManager::new(Arc::new(LanguageRegistry::from_configs(Vec::new())));
        let h = Harness { manager, owner, events, log: Arc::default() };
        h.manager.set_breakpoints(&h.owner.key, source.clone(), vec![bp(5)]).await.unwrap();
        let id = h.manager.start_with(config.clone(), h.owner.clone(), |_| Some(adapter.clone())).await.unwrap();
        let stopped = h.wait_event(|e| matches!(e, DebugEvent::Stopped { reason, .. } if reason == "breakpoint")).await;
        let DebugEvent::Stopped { thread_id, .. } = stopped else { unreachable!() };
        let frames = h.manager.stack_trace(id, thread_id).await.unwrap();
        assert_eq!(frames[0].line, 5);
        assert_eq!(frames[0].path.as_deref(), Some(source.as_path()));
        let scopes = h.manager.scopes(id, frames[0].id).await.unwrap();
        let mut variables = Vec::new();
        for scope in scopes {
            variables.extend(h.manager.variables(id, scope.variables_reference).await.unwrap());
        }
        assert!(variables.iter().any(|v| v.name == "i" && v.value == "0"));
        h.manager.step(id, thread_id, StepKind::Over).await.unwrap();
        h.wait_event(|e| matches!(e, DebugEvent::Stopped { reason, .. } if reason == "step")).await;
        let frames = h.manager.stack_trace(id, thread_id).await.unwrap();
        assert_eq!(frames[0].line, 4);
        h.manager.stop(id).await.unwrap();
        println!("Run {run}/10: breakpoint Main.kt:6, i=0, step Main.kt:5; stopped");
    }
}

/// The JVM behind a Kotlin session, as the link would read it: the stops a step goes through, in
/// order, and the frame's Kotlin values.
#[derive(Default)]
struct KotlinStandIn {
    hidden: Mutex<Vec<Option<ide_jdwp::HiddenStep>>>,
    asked: Mutex<Vec<(u64, u32)>>,
}

impl kotlin_frames::KotlinFrames for KotlinStandIn {
    fn hidden_step(&self, _thread: u64) -> futures::future::BoxFuture<'_, Option<ide_jdwp::HiddenStep>> {
        let mut hidden = self.hidden.lock();
        let next = if hidden.is_empty() { None } else { hidden.remove(0) };
        Box::pin(async move { next })
    }

    fn evaluate(
        &self,
        thread: u64,
        depth: u32,
        text: String,
    ) -> futures::future::BoxFuture<'_, Result<ide_jdwp::Evaluated, String>> {
        self.asked.lock().push((thread, depth));
        Box::pin(async move {
            match text.as_str() {
                "prices.sum()" => Ok(ide_jdwp::Evaluated { value: "12".into(), type_name: "Int".into() }),
                _ => Err("`basket.total`: getters are not called".into()),
            }
        })
    }

    fn locals(&self, thread: u64, depth: u32) -> futures::future::BoxFuture<'_, Vec<(String, ide_jdwp::Evaluated)>> {
        self.asked.lock().push((thread, depth));
        let lazy = ide_jdwp::Evaluated { value: "Lazy value not initialized yet.".into(), type_name: "Lazy".into() };
        Box::pin(async move { vec![("x".to_owned(), lazy)] })
    }
}

#[tokio::test]
async fn a_kotlin_step_goes_on_through_hidden_code_and_stops_once() {
    use ide_jdwp::HiddenStep;
    let h = harness(Script { steps_stop: true, ..Script::default() });
    let project = tempfile::tempdir().unwrap();
    let id = h.start(kotlin_attach(project.path(), "127.0.0.1", 5005)).await.unwrap();
    let session = h.manager.session(id).unwrap();
    let jvm = Arc::new(KotlinStandIn::default());
    session.kotlin.install(jvm.clone());
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    let stops = || {
        h.events
            .lock()
            .iter()
            .filter(|e| matches!(e, IdeEvent::Debug { event: DebugEvent::Stopped { .. }, .. }))
            .count()
    };
    assert_eq!(stops(), 1);

    // Step Into `lazy { }`: into the JDK's lambda frames, out, on into `kotlin.LazyKt`, out, and
    // on to the next line.
    *jvm.hidden.lock() = vec![
        Some(HiddenStep::Runtime("java.lang.invoke.DirectMethodHandle".into())),
        None,
        Some(HiddenStep::Runtime("kotlin.LazyKt".into())),
        None,
        None,
    ];
    h.manager.step(id, 1, StepKind::Into).await.unwrap();
    for _ in 0..200 {
        if stops() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let steps: Vec<String> =
        h.commands().into_iter().filter(|c| ["stepIn", "stepOut", "next"].contains(&c.as_str())).collect();
    assert_eq!(steps, ["stepIn", "stepOut", "stepIn", "stepOut", "stepIn"]);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(stops(), 2, "only where the step ends is shown");

    // Step Over through an inlined `map`: the adapter steps over again.
    *jvm.hidden.lock() = vec![Some(HiddenStep::Inlined("kotlin/collections/CollectionsKt".into())), None];
    h.manager.step(id, 1, StepKind::Over).await.unwrap();
    for _ in 0..200 {
        if stops() == 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(requests(&h, "next").len(), 2);
    h.manager.stop(id).await.unwrap();
}

#[tokio::test]
async fn only_fwcds_untyped_unknown_uses_the_frame_without_reissuing_evaluate() {
    let project = tempfile::tempdir().unwrap();
    let unknown = json!({"result": "unknown", "variablesReference": 0});
    for (fwcd, reply, expression, expected, reads) in [
        (true, unknown.clone(), "prices.sum()", "12", 1),
        (true, unknown.clone(), "basket.total", "unknown", 1),
        (false, unknown.clone(), "prices.sum()", "unknown", 0),
        (true, json!({"type":"String","result":"unknown","variablesReference":0}), "prices.sum()", "unknown", 0),
        (true, json!({"result":"unknown","variablesReference":5}), "prices.sum()", "unknown", 0),
    ] {
        let h = harness(Script { evaluate_reply: Some(reply), ..Script::default() });
        let config =
            if fwcd { kotlin_attach(project.path(), "127.0.0.1", 5005) } else { kotlin_lsp_attach(project.path()) };
        let id = h.start(config).await.unwrap();
        let jvm = Arc::new(KotlinStandIn::default());
        h.manager.session(id).unwrap().kotlin.install(jvm.clone());
        h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
        let frames = h.manager.stack_trace(id, 1).await.unwrap();
        let value = h.manager.evaluate(id, Some(frames[1].id), expression.into()).await.unwrap();
        assert_eq!(value.value, expected);
        assert_eq!(jvm.asked.lock().len(), reads);
        assert_eq!(requests(&h, "evaluate").len(), 1);
        h.manager.stop(id).await.unwrap();
    }
}

#[tokio::test]
async fn kotlin_expressions_the_adapter_refuses_are_read_from_the_frame() {
    let h = harness(Script { refuse_evaluate: true, ..Script::default() });
    let project = tempfile::tempdir().unwrap();
    let id = h.start(kotlin_attach(project.path(), "127.0.0.1", 5005)).await.unwrap();
    let session = h.manager.session(id).unwrap();
    let jvm = Arc::new(KotlinStandIn::default());
    session.kotlin.install(jvm.clone());
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    let frames = h.manager.stack_trace(id, 1).await.unwrap();
    let scopes = h.manager.scopes(id, frames[1].id).await.unwrap();

    let sum = h.manager.evaluate(id, Some(frames[1].id), "prices.sum()".into()).await.unwrap();
    assert_eq!((sum.value.as_str(), sum.type_name.as_deref()), ("12", Some("Int")));
    let err = h.manager.evaluate(id, Some(frames[1].id), "basket.total".into()).await.unwrap_err();
    assert!(err.to_string().contains("getters are not called"), "{err}");
    let err = h.manager.evaluate(id, Some(999), "prices.sum()".into()).await.unwrap_err();
    assert!(err.to_string().contains("unsupported expression"), "a frame never listed: {err}");

    // The second frame's locals: `x` reads as the lazy value it is.
    let vars = h.manager.variables(id, scopes[0].variables_reference).await.unwrap();
    assert_eq!(*jvm.asked.lock(), [(1, 1), (1, 1), (1, 1)]);
    let x = vars.iter().find(|v| v.name == "x").unwrap();
    assert_eq!(x.value, "Lazy value not initialized yet.");
    h.manager.stop(id).await.unwrap();
}

/// kotlin-lsp's debugger, reached through the language server's `debugServer` port (the fake ignores it).
pub(in crate::tests) fn kotlin_lsp_attach(project: &std::path::Path) -> LaunchConfig {
    LaunchConfig {
        adapter: kotlin_lsp::ADAPTER.into(),
        request: "attach".into(),
        cwd: Some(project.to_owned().into()),
        extra_json: Some(
            json!({"debugServer": 4711, "hostName": "127.0.0.1", "port": 5005, "projectRoot": project}).to_string(),
        ),
        ..config()
    }
}

#[tokio::test]
async fn kotlin_lsp_initializes_as_intellij_jvm() {
    let project = tempfile::tempdir().unwrap();
    for (config, adapter_id, invalidated) in [
        (kotlin_lsp_attach(project.path()), "intellij_jvm", true),
        (kotlin_attach(project.path(), "127.0.0.1", 5005), "kotlin-debug-adapter", false),
    ] {
        let h = harness(Script::default());
        let id = h.start(config).await.unwrap();
        let init = &h.request("initialize")["arguments"];
        assert_eq!(init["adapterID"], adapter_id);
        assert_eq!(init["supportsInvalidatedEvent"], invalidated, "{adapter_id}");
        h.manager.stop(id).await.unwrap();
    }
}

#[tokio::test]
async fn kotlin_lsp_gets_real_paths_and_its_link_holds_nothing() {
    let h = harness(Script::default());
    let project = tempfile::tempdir().unwrap();
    let path = project.path().join("Main.kt");
    std::fs::write(&path, "package org.example\nfun main() {}\n").unwrap();
    h.manager.set_breakpoints(&h.owner.key, path.clone(), vec![bp(1)]).await.unwrap();
    let id = h.start(kotlin_lsp_attach(project.path())).await.unwrap();
    assert_eq!(h.request("setBreakpoints")["arguments"]["source"]["path"], json!(path));
    let sent = &h.request("attach")["arguments"];
    assert_eq!(sent["projectRoot"], json!(project.path()));
    assert!(sent.get("debugServer").is_none());
    assert_eq!(sent["hostName"], "127.0.0.1");
    let link_port = sent["port"].as_u64().unwrap();
    assert!(link_port != 0 && link_port != 5005);
    let session = h.manager.session(id).unwrap();
    assert!(session.kotlin_mirror.lock().is_none());
    assert!(session.jdwp_link.lock().is_some() && session.jvm_inspector.lock().is_some());
    assert_eq!(session.attach_target.get(), Some(&("127.0.0.1".to_owned(), 5005)));
    assert!(!kotlin::link_options(&session.adapter).hold_resumes);
    h.manager.stop(id).await.unwrap();
}

#[tokio::test]
async fn kotlin_lsp_waits_for_the_configuration_done_reply() {
    let project = tempfile::tempdir().unwrap();
    // fwcd never answers it (`kotlin_configures_without_configuration_done_response`).
    let h = harness(Script { ignore_configuration_done: true, ..Default::default() });
    let fwcd = h.start(kotlin_attach(project.path(), "127.0.0.1", 5005));
    let id = tokio::time::timeout(Duration::from_secs(2), fwcd).await.unwrap().unwrap();
    h.manager.stop(id).await.unwrap();

    tokio::time::pause();
    let h = harness(Script { ignore_configuration_done: true, ..Default::default() });
    let started = tokio::time::Instant::now();
    let err = h.start(kotlin_lsp_attach(project.path())).await.unwrap_err();
    assert!(started.elapsed() >= REQUEST_TIMEOUT, "{:?}", started.elapsed());
    assert!(err.message.contains("configurationDone"), "{err:?}");
    assert!(h.manager.sessions(None).is_empty());
}

#[tokio::test]
async fn kotlin_lsp_sessions_have_the_memory_tab() {
    let h = harness(Script::default());
    let project = tempfile::tempdir().unwrap();
    let id = h.start(kotlin_lsp_attach(project.path())).await.unwrap();
    assert!(h.manager.capabilities(id).unwrap().jvm_memory);
    h.manager.stop(id).await.unwrap();
}

#[tokio::test]
async fn losing_the_kotlin_lsp_connection_ends_the_session() {
    let h = harness(Script { hang_up_after_stop: true, ..Script::default() });
    let project = tempfile::tempdir().unwrap();
    let id = h.start(kotlin_lsp_attach(project.path())).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    let session = h.manager.session(id).unwrap();
    assert!(session.jdwp_link.lock().is_some());
    let _ = session.conn.request_timeout("threads", Value::Null, Duration::from_secs(2)).await;
    h.wait_event(|e| matches!(e, DebugEvent::Terminated)).await;
    assert!(h.manager.sessions(None).is_empty());
    assert!(session.jdwp_link.lock().is_none());
    assert!(session.jvm_inspector.lock().is_none());
}

#[tokio::test]
async fn kotlin_lsp_frames_get_real_paths() {
    let project = tempfile::tempdir().unwrap();
    let at = "at com.x.AppKt.main(App.kt:13)";
    for (config, path, name) in [
        (kotlin_lsp_attach(project.path()), "/p/App.kt", "com.x.AppKt.main(App.kt:13)"),
        (java_config("launch"), "file:///p/App.kt", at),
    ] {
        let script = Script { source_path: Some("file:///p/App.kt".into()), frame_name: Some(at), ..Script::default() };
        let h = harness(script);
        let id = h.start(config).await.unwrap();
        h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
        let frames = h.manager.stack_trace(id, 1).await.unwrap();
        assert_eq!(frames[0].path.as_ref().map(|p| p.0.clone()), Some(PathBuf::from(path)));
        assert_eq!(frames[0].name, name);
        h.manager.stop(id).await.unwrap();
    }
}
