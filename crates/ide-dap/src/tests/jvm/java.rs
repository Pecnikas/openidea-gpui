use crate::model::{HotSwapResult, LaunchConfig, StepKind};
use crate::protocol::hot_swap_result;
use crate::tests::breakpoints::requests;
use crate::tests::{Script, bp, config, harness};
use ide_core::event::DebugEvent;
use serde_json::json;
use std::path::PathBuf;

#[tokio::test]
async fn hot_swap_only_for_java_debug() {
    let h = harness(Script::default());
    let id = h.start(config()).await.unwrap();
    assert!(!h.manager.capabilities(id).unwrap().hot_code_replace);
    let err = h.manager.redefine_classes(id, None, None).await.unwrap_err();
    assert_eq!(err.kind, ide_core::error::ErrorKind::Unavailable);

    let java = LaunchConfig { adapter: "java-debug".into(), extra_json: None, ..config() };
    let id = h.start(java).await.unwrap();
    assert!(h.manager.capabilities(id).unwrap().hot_code_replace);
    let result = h.manager.redefine_classes(id, None, None).await.unwrap();
    assert_eq!(result, HotSwapResult { changed_classes: vec!["com.x.App".into()], error_message: None });
    match h
        .wait_event(|e| matches!(e, DebugEvent::HotCodeReplace { change_type, .. } if change_type == "BUILD_COMPLETE"))
        .await
    {
        DebugEvent::HotCodeReplace { message, .. } => assert_eq!(message, "Build completed"),
        other => panic!("{other:?}"),
    }
    let failed = hot_swap_result(&json!({"changedClasses": [], "errorMessage": "boom"}));
    assert_eq!(failed.error_message.as_deref(), Some("boom"));
}

#[tokio::test]
async fn library_frame_follows_the_hit_breakpoint_and_steps_on_its_own_thread() {
    let frame = json!({"id": 10, "name": "OrderBook.place", "line": 14, "presentationHint": "subtle"});
    let h = harness(Script { library_frame: Some(frame), ..Script::default() });
    let file = PathBuf::from("/cache/java-analyzer/sources/src/1234567890abcdef/demo/OrderBook.java");
    h.manager.set_breakpoints(&h.owner.key, file.clone(), vec![bp(13)]).await.unwrap();
    let id = h.start(LaunchConfig { adapter: "java-analyzer".into(), ..config() }).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    let frames = h.manager.stack_trace(id, 1).await.unwrap();
    assert_eq!(frames[0].path.as_deref(), Some(file.as_path()));
    assert_eq!(frames[0].line, 13);
    assert!(frames[1].path.as_deref().unwrap().ends_with("App.java"));
    assert!(h.manager.stack_trace(id, 2).await.unwrap()[0].path.is_none());
    h.manager.step(id, 1, StepKind::Over).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { reason, .. } if reason == "step")).await;
    assert_eq!(h.manager.stack_trace(id, 1).await.unwrap()[0].path.as_deref(), Some(file.as_path()));
    h.manager.stop(id).await.unwrap();
}

#[tokio::test]
async fn library_frame_without_a_breakpoint_reads_the_referenced_source_once() {
    let frame = json!({"id": 10, "name": "OrderBook.place", "line": 14,
        "source": {"name": "OrderBook.java", "sourceReference": 7, "origin": "orders-sources.jar"}});
    let h = harness(Script { library_frame: Some(frame), ..Script::default() });
    let id = h.start(LaunchConfig { adapter: "java-analyzer".into(), ..config() }).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    let frames = h.manager.stack_trace(id, 1).await.unwrap();
    let path = frames[0].path.as_deref().unwrap();
    assert!(path.ends_with("OrderBook.java"));
    assert_eq!(std::fs::read_to_string(path).unwrap(), "package demo; public class OrderBook {}");
    assert_eq!(h.manager.stack_trace(id, 1).await.unwrap()[0].path, frames[0].path);
    assert_eq!(requests(&h, "source").len(), 1);
    assert_eq!(h.request("source")["arguments"]["sourceReference"], 7);
    h.manager.stop(id).await.unwrap();
}

#[tokio::test]
async fn java_stack_frames_without_breakpoints_normalize_windows_paths() {
    for (returned, expected) in [
        (r"C:\work\Other.java", "C:/work/Other.java"),
        (r"\\server\share\Other.java", "//server/share/Other.java"),
        ("C:/work/Other.java", "C:/work/Other.java"),
        ("/work/Other.java", "/work/Other.java"),
    ] {
        let h = harness(Script { source_path: Some(returned.into()), ..Script::default() });
        let mut cfg = config();
        cfg.adapter = "java-debug".into();
        let id = h.start(cfg).await.unwrap();
        let frames = h.manager.stack_trace(id, 1).await.unwrap();
        assert_eq!(frames[0].path.as_deref(), Some(PathBuf::from(expected).as_path()));
        h.manager.stop(id).await.unwrap();
    }
}
