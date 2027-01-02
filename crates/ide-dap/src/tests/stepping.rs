use super::{Harness, Script, config, harness};
use crate::model::StepKind;
use crate::session::Session;
use crate::tests::jvm::kotlin::kotlin_lsp_attach;
use ide_core::event::DebugEvent;
use ide_core::{DebugSessionId, IdeEvent};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

fn is_suspended(h: &Harness, id: DebugSessionId) -> bool {
    h.manager.session(id).unwrap().suspended.get()
}

#[tokio::test]
async fn stopped_event_marks_session_suspended() {
    let h = harness(Script::default());
    let id = h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    assert!(is_suspended(&h, id));
}

#[tokio::test]
async fn resume_clears_suspended_without_continued_event() {
    let h = harness(Script::default());
    let id = h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    // The fake adapter ends the session after `continue`, so keep the session alive here.
    let session = h.manager.session(id).unwrap();
    assert!(session.suspended.get());
    h.manager.resume(id, 1).await.unwrap();
    assert!(!session.suspended.get());
}

/// After the fake adapter's stop of every thread ends, threads 7 then 8 stop alone, as a
/// breakpoint does on fwcd and java-debug (`SUSPEND_EVENT_THREAD`).
async fn threads_stopped(script: Script) -> (Harness, Arc<Session>, DebugSessionId) {
    let h = harness(script);
    let id = h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    let session = h.manager.session(id).unwrap();
    session.suspended.continued(Some(1), true);
    session.suspended.stopped(Some(7), false);
    session.suspended.stopped(Some(8), false);
    (h, session, id)
}

#[tokio::test]
async fn resume_of_one_thread_keeps_the_others_suspended() {
    let only_it = Script { continue_reply: Some(json!({"allThreadsContinued": false})), ..Script::default() };
    let (h, session, id) = threads_stopped(only_it).await;
    h.manager.resume(id, 7).await.unwrap();
    assert!(session.suspended.get());
    h.manager.resume(id, 8).await.unwrap();
    assert!(!session.suspended.get());
}

#[tokio::test]
async fn resume_reply_without_the_flag_continues_every_thread() {
    let (h, session, id) = threads_stopped(Script { continue_reply: Some(json!({})), ..Script::default() }).await;
    h.manager.resume(id, 7).await.unwrap();
    assert!(!session.suspended.get());
}

#[tokio::test]
async fn step_of_one_thread_keeps_the_others_suspended() {
    let (h, session, id) = threads_stopped(Script::default()).await;
    let ticket = session.suspended.ticket();
    h.manager.step(id, 8, StepKind::Into).await.unwrap();
    assert!(session.suspended.get());
    // Thread 8 was the latest stop: what was read on it is stale.
    assert_eq!(session.suspended.ticket(), ticket + 1);
    h.manager.step_in_target(id, 7, 1).await.unwrap();
    assert!(!session.suspended.get());
    // The UI stays on a thread that is still stopped only when told the step ran one thread.
    for thread in [7, 8] {
        let continued =
            h.wait_event(|e| matches!(e, DebugEvent::Continued { thread_id, .. } if *thread_id == thread)).await;
        assert!(matches!(continued, DebugEvent::Continued { all_threads_continued: false, .. }), "{continued:?}");
    }
}

/// When an adapter emits the next `stopped` event before replying to `next` / `stepIn` / `stepOut`
/// / `continue` (as php-debug / Xdebug can on fast steps), no trailing synthetic `continued` may
/// overwrite the new stop.
#[tokio::test]
async fn stop_before_reply_does_not_emit_trailing_continued() {
    let h = harness(Script { stop_before_reply: true, ..Script::default() });
    let id = h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    let session = h.manager.session(id).unwrap();

    let run_events = |from: usize| {
        h.events
            .lock()
            .iter()
            .skip(from)
            .filter_map(|e| match e {
                IdeEvent::Debug { event: DebugEvent::Stopped { reason, .. }, .. } => Some(format!("stopped:{reason}")),
                IdeEvent::Debug { event: DebugEvent::Continued { .. }, .. } => Some("continued".into()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };

    for (label, expected) in [
        ("over", "stopped:step"),
        ("into", "stopped:step"),
        ("out", "stopped:step"),
        ("target", "stopped:step"),
        ("resume", "stopped:breakpoint"),
    ] {
        let before = h.events.lock().len();
        match label {
            "over" => h.manager.step(id, 1, StepKind::Over).await.unwrap(),
            "into" => h.manager.step(id, 1, StepKind::Into).await.unwrap(),
            "out" => h.manager.step(id, 1, StepKind::Out).await.unwrap(),
            "target" => h.manager.step_in_target(id, 1, 1).await.unwrap(),
            "resume" => h.manager.resume(id, 1).await.unwrap(),
            _ => unreachable!(),
        }
        assert!(session.suspended.get(), "{label}: session must remain suspended");
        assert_eq!(run_events(before), [expected], "{label}: must not emit continued after stopped");
    }
}

#[tokio::test]
async fn continued_event_before_reply_does_not_emit_duplicate_continued() {
    for is_resume in [false, true] {
        let h = harness(Script { continued_before_reply: true, ..Script::default() });
        let id = h.start(config()).await.unwrap();
        h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;

        let before = h.events.lock().len();
        if is_resume {
            h.manager.resume(id, 1).await.unwrap();
        } else {
            h.manager.step(id, 1, StepKind::Over).await.unwrap();
        }
        let continued = h
            .events
            .lock()
            .iter()
            .skip(before)
            .filter(|e| matches!(e, IdeEvent::Debug { event: DebugEvent::Continued { .. }, .. }))
            .count();
        assert_eq!(continued, 1, "is_resume={is_resume}: adapter continued event already reported it");
    }
}

#[tokio::test]
async fn continued_event_clears_suspended() {
    let h = harness(Script { continued_after_stop: true, ..Script::default() });
    let id = h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Continued { .. })).await;
    assert!(!is_suspended(&h, id));
}

/// The reasons of the first `count` stops, once that many arrived.
async fn stop_reasons(h: &Harness, count: usize) -> Vec<String> {
    for _ in 0..200 {
        let reasons: Vec<String> = h
            .events
            .lock()
            .iter()
            .filter_map(|e| match e {
                IdeEvent::Debug { event: DebugEvent::Stopped { reason, .. }, .. } => Some(reason.clone()),
                _ => None,
            })
            .collect();
        if reasons.len() >= count {
            return reasons;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{count} stops not received; got {:?}", h.events.lock());
}

#[tokio::test]
async fn a_step_stop_is_reported_as_a_step() {
    let project = tempfile::tempdir().unwrap();
    for (config, reason) in [(kotlin_lsp_attach(project.path()), "step"), (config(), "breakpoint")] {
        let h = harness(Script { step_reason: Some("breakpoint"), ..Script::default() });
        let id = h.start(config).await.unwrap();
        h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
        h.manager.step(id, 1, StepKind::Over).await.unwrap();
        assert_eq!(stop_reasons(&h, 2).await, ["breakpoint", reason]);
        h.manager.stop(id).await.unwrap();
    }
}

#[tokio::test]
async fn a_breakpoint_after_continue_stays_a_breakpoint() {
    let h = harness(Script { step_reason: Some("breakpoint"), stop_after_continue: true, ..Script::default() });
    let project = tempfile::tempdir().unwrap();
    let id = h.start(kotlin_lsp_attach(project.path())).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    h.manager.step(id, 1, StepKind::Over).await.unwrap();
    stop_reasons(&h, 2).await;
    // The fake ends `stepIn` with no stop: the `continue` after it decides the next one.
    h.manager.step(id, 1, StepKind::Into).await.unwrap();
    h.manager.resume(id, 1).await.unwrap();
    assert_eq!(stop_reasons(&h, 3).await, ["breakpoint", "step", "breakpoint"]);
    h.manager.stop(id).await.unwrap();
}

#[tokio::test]
async fn a_breakpoint_after_a_refused_step_stays_a_breakpoint() {
    let h = harness(Script { refuse_next: true, ..Script::default() });
    let project = tempfile::tempdir().unwrap();
    let id = h.start(kotlin_lsp_attach(project.path())).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    assert!(h.manager.step(id, 1, StepKind::Over).await.is_err());
    assert_eq!(stop_reasons(&h, 2).await, ["breakpoint", "breakpoint"]);
    h.manager.stop(id).await.unwrap();
}

#[tokio::test]
async fn a_thread_from_an_earlier_stop_is_refused() {
    let project = tempfile::tempdir().unwrap();
    for (config, kotlin_lsp) in [(kotlin_lsp_attach(project.path()), true), (config(), false)] {
        let h = harness(Script::default());
        let id = h.start(config).await.unwrap();
        h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
        assert_eq!(h.manager.threads(id).await.unwrap().len(), 1);
        let started = tokio::time::Instant::now();
        let stale = h.manager.stack_trace(id, 99).await;
        let asked =
            |command: &str| h.log.lock().iter().any(|m| m["command"] == command && m["arguments"]["threadId"] == 99);
        if kotlin_lsp {
            assert!(stale.is_err() && started.elapsed() < Duration::from_millis(100), "{stale:?}");
            assert!(h.manager.step(id, 99, StepKind::Over).await.is_err());
            assert!(h.manager.resume(id, 99).await.is_err());
            assert!(!asked("stackTrace") && !asked("next") && !asked("continue"));
        } else {
            assert!(stale.is_ok() && asked("stackTrace"), "{stale:?}");
        }
        assert!(h.manager.stack_trace(id, 1).await.is_ok());
        h.manager.stop(id).await.unwrap();
    }
}

#[tokio::test]
async fn a_threads_reply_from_before_a_stop_does_not_vouch_for_its_ids() {
    let h = harness(Script { stop_during_threads: true, ..Script::default() });
    let project = tempfile::tempdir().unwrap();
    let id = h.start(kotlin_lsp_attach(project.path())).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    let threads = h.manager.threads(id).await.unwrap();
    // M3 maps kotlin-lsp's threads by these names.
    assert_eq!((threads[0].id, threads[0].name.as_str()), (1, "\"main\"@1"));
    stop_reasons(&h, 2).await;
    assert!(h.manager.stack_trace(id, 1).await.is_err());
    assert!(h.manager.stack_trace(id, 2).await.is_ok());
    h.manager.stop(id).await.unwrap();
}

#[tokio::test]
async fn invalidated_events_reach_the_client() {
    let h = harness(Script { invalidated_after_stop: true, ..Script::default() });
    let project = tempfile::tempdir().unwrap();
    let id = h.start(kotlin_lsp_attach(project.path())).await.unwrap();
    match h.wait_event(|e| matches!(e, DebugEvent::Invalidated { .. })).await {
        DebugEvent::Invalidated { areas } => assert_eq!(areas, ["variables"]),
        other => panic!("{other:?}"),
    }
    h.manager.stop(id).await.unwrap();
}
