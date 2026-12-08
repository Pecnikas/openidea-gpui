//! The Agent window against a scripted ACP agent (`common/fake_acp.py`, a real child process speaking the protocol):
//! starting a task streams the reply and the tool call waits for approval; a denied request is reported by the agent;
//! the task and its conversation are back after the window closes and the project opens again.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext, WindowOptions};
use ide_agent::{AgentEntry, AgentStatus, AgentToolStatus, CustomAgentInput};
use ide_gpui::agent::AgentPanel;
use ide_gpui::workspace::{ToolId, Workspace};
use std::time::{Duration, Instant};

const AGENT: &str = "Scripted Agent";

fn until(cx: &mut VisualTestContext, what: &str, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !done(cx) {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is on screen")).center();
    cx.simulate_click(at, Modifiers::default());
    cx.run_until_parked();
}

fn entries(panel: &Entity<AgentPanel>, cx: &VisualTestContext) -> Vec<AgentEntry> {
    panel.read_with(cx, |p, _| p.selected.as_ref().and_then(|id| p.entries.get(id)).cloned().unwrap_or_default())
}

fn status(panel: &Entity<AgentPanel>, cx: &VisualTestContext) -> Option<AgentStatus> {
    panel.read_with(cx, |p, _| p.selected.as_deref().and_then(|id| p.task(id)).map(|t| t.status))
}

fn pending_permission(entries: &[AgentEntry]) -> bool {
    entries.iter().any(|e| matches!(e, AgentEntry::Permission { chosen: None, .. }))
}

fn replies(entries: &[AgentEntry]) -> Vec<String> {
    entries.iter().filter_map(|e| if let AgentEntry::Agent { text } = e { Some(text.clone()) } else { None }).collect()
}

fn send(rig: &mut Rig, panel: &Entity<AgentPanel>, text: &str) {
    let composer = panel.read_with(&rig.cx, |p, _| p.composer().clone());
    rig.cx.update(|window, cx| composer.update(cx, |c, cx| c.set_value(text, window, cx)));
    click(&mut rig.cx, "agent-send");
}

/// Waits for the turn to end and the task to say it is ready.
fn settled(cx: &mut VisualTestContext, panel: &Entity<AgentPanel>, what: &str) {
    let probe = panel.clone();
    until(cx, what, |cx| status(&probe, cx) == Some(AgentStatus::Ready) && !pending_permission(&entries(&probe, cx)));
}

#[gpui_kit::test]
fn a_task_streams_asks_for_approval_reports_a_denial_and_survives_a_reopened_window(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("README.md", b"# demo\n")]);
    rig.trust();
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/common/fake_acp.py");
    ide_host::ops::agent::save_custom_agent(
        &backend.host,
        &backend.window,
        CustomAgentInput {
            id: "scripted".into(),
            name: AGENT.into(),
            command: "python3".into(),
            args: vec![script.into()],
            env: Default::default(),
        },
    )
    .unwrap();

    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Agent, window, cx)));
    let panel = ws.read_with(&rig.cx, |w, _| w.agent_panel());
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.load_providers(cx)));
    let probe = panel.clone();
    rig.until("the scripted agent", |cx| probe.read_with(cx, |p, _| p.providers.iter().any(|a| a.name == AGENT)));
    let id = panel.read_with(&rig.cx, |p, _| p.providers.iter().find(|a| a.name == AGENT).unwrap().id.clone());
    rig.cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.provider = Some(id);
            cx.notify()
        })
    });

    // Starting a task streams the reply; the tool call waits for an answer, and Allow runs it.
    send(&mut rig, &panel, "Say hi");
    let probe = panel.clone();
    rig.until("the permission request", |cx| pending_permission(&entries(&probe, cx)));
    assert_eq!(status(&panel, &rig.cx), Some(AgentStatus::NeedsInput));
    let shown = entries(&panel, &rig.cx);
    assert!(matches!(&shown[0], AgentEntry::User { text, .. } if text == "Say hi"), "{shown:?}");
    assert_eq!(replies(&shown), ["Hello from the scripted agent."], "both chunks of the reply streamed in");
    assert!(rig.cx.debug_bounds("agent-permission-reject").is_some(), "Deny is offered");
    click(&mut rig.cx, "agent-permission-allow");
    settled(&mut rig.cx, &panel, "the approved turn");
    let shown = entries(&panel, &rig.cx);
    assert!(
        shown.iter().any(|e| matches!(e, AgentEntry::Tool { status: AgentToolStatus::Completed, output: Some(o), .. }
            if o.contains("hi"))),
        "{shown:?}"
    );
    assert!(shown.iter().any(|e| matches!(e, AgentEntry::Permission { chosen: Some(c), .. } if c == "Allow")));
    assert!(replies(&shown).last().unwrap().ends_with("Done."), "{shown:?}");

    // A denied request: the tool call fails and the agent says so.
    send(&mut rig, &panel, "Try again");
    let probe = panel.clone();
    rig.until("the second permission request", |cx| pending_permission(&entries(&probe, cx)));
    click(&mut rig.cx, "agent-permission-reject");
    settled(&mut rig.cx, &panel, "the denied turn");
    let shown = entries(&panel, &rig.cx);
    assert!(shown.iter().any(|e| matches!(e, AgentEntry::Tool { status: AgentToolStatus::Failed, .. })), "{shown:?}");
    assert!(shown.iter().any(|e| matches!(e, AgentEntry::Permission { chosen: Some(c), .. } if c == "Deny")));
    assert!(replies(&shown).last().unwrap().contains("denied"), "{shown:?}");
    let task = panel.read_with(&rig.cx, |p, _| p.selected.clone()).unwrap();
    let before = shown.len();

    // Close the window, then open the project again: the task and its conversation are back.
    let project = rig.project();
    rig.cx.update(|window, _| window.remove_window());
    rig.cx.run_until_parked();
    let Rig { dir: _dir, ws: closed, cx: _closed } = rig;
    drop((closed, ws, panel));
    let (handle, ws) = cx.update(|cx| {
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| Workspace::new(Some(project), window, cx))
        })
        .unwrap()
    });
    let mut cx2 = VisualTestContext::from_window(handle, cx);
    let panel = ws.read_with(&cx2, |w, _| w.agent_panel());
    let probe = panel.clone();
    let t = task.clone();
    until(&mut cx2, "the task after reopening", |cx| probe.read_with(cx, |p, _| p.task(&t).is_some()));
    cx2.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Agent, window, cx)));
    let row: &'static str = Box::leak(format!("agent-task-{task}").into_boxed_str());
    click(&mut cx2, row);
    let probe = panel.clone();
    until(&mut cx2, "the conversation", |cx| entries(&probe, cx).len() == before);
    assert_eq!(status(&panel, &cx2), Some(AgentStatus::Ready));
    assert!(replies(&entries(&panel, &cx2)).last().unwrap().contains("denied"));
}
