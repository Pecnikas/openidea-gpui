//! The Agent window against a scripted ACP agent (`common/fake_acp.py`, a real child process speaking the protocol):
//! starting a task streams the reply and the tool call waits for approval; a denied request is reported by the agent;
//! the task and its conversation are back after the window closes and the project opens again.
//!
//! `a_real_agent_cli_replies` runs a real agent CLI instead when `OPENIDEA_TEST_AGENT` names its provider id (`claude`,
//! `codex`, `gemini`…); it is skipped otherwise.

mod common;
#[path = "common/agent.rs"]
mod rig;

use gpui_kit::{AppContext as _, TestAppContext, VisualTestContext, WindowOptions};
use ide_agent::{AgentEntry, AgentStatus, AgentToolStatus};
use ide_gpui::agent::AgentPanel;
use ide_gpui::workspace::{ToolId, Workspace};
use rig::{AgentRig, agent_rig, click, pending_permission, replies, until};

fn asking(p: &AgentPanel) -> bool {
    p.selected.as_ref().and_then(|id| p.entries.get(id)).is_some_and(|e| pending_permission(e))
}

#[gpui_kit::test]
fn a_task_streams_asks_for_approval_reports_a_denial_and_survives_a_reopened_window(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);

    // Starting a task streams the reply; the tool call waits for an answer, and Allow runs it.
    a.send("Say hi");
    a.wait("the permission request", asking);
    assert_eq!(a.status(), Some(AgentStatus::NeedsInput));
    let shown = a.entries();
    assert!(matches!(&shown[0], AgentEntry::User { text, .. } if text == "Say hi"), "{shown:?}");
    assert_eq!(replies(&shown), ["Hello from the scripted agent."], "both chunks of the reply streamed in");
    assert!(rig::shown(a.cx(), "agent-permission-reject"), "Deny is offered");
    click(a.cx(), "agent-permission-allow");
    a.settled("the approved turn");
    let shown = a.entries();
    assert!(
        shown.iter().any(|e| matches!(e, AgentEntry::Tool { status: AgentToolStatus::Completed, output: Some(o), .. }
            if o.contains("hi"))),
        "{shown:?}"
    );
    assert!(shown.iter().any(|e| matches!(e, AgentEntry::Permission { chosen: Some(c), .. } if c == "Allow")));
    assert!(a.replies().last().unwrap().ends_with("Done."), "{shown:?}");

    // A denied request: the tool call fails and the agent says so.
    a.send("Try again");
    a.wait("the second permission request", asking);
    click(a.cx(), "agent-permission-reject");
    a.settled("the denied turn");
    let shown = a.entries();
    assert!(shown.iter().any(|e| matches!(e, AgentEntry::Tool { status: AgentToolStatus::Failed, .. })), "{shown:?}");
    assert!(shown.iter().any(|e| matches!(e, AgentEntry::Permission { chosen: Some(c), .. } if c == "Deny")));
    assert!(a.replies().last().unwrap().contains("denied"), "{shown:?}");
    let task = a.task().unwrap().id;
    let before = shown.len();

    // Close the window, then open the project again: the task and its conversation are back.
    let project = a.rig.project();
    a.cx().update(|window, _| window.remove_window());
    a.cx().run_until_parked();
    let AgentRig { rig, panel, .. } = a;
    let common::Rig { dir: _dir, ws: closed, cx: _closed } = rig;
    drop((closed, panel));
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
    click(&mut cx2, &format!("agent-task-{task}"));
    let entries = |cx: &VisualTestContext| {
        panel.read_with(cx, |p, _| p.selected.as_ref().and_then(|id| p.entries.get(id)).cloned().unwrap_or_default())
    };
    until(&mut cx2, "the conversation", |cx| entries(cx).len() == before);
    assert_eq!(panel.read_with(&cx2, |p, _| p.task(&task).map(|t| t.status)), Some(AgentStatus::Ready));
    assert!(replies(&entries(&cx2)).last().unwrap().contains("denied"));
}

/// The scripted agent's scenarios the other tests rely on: a plain reply that names the files sent, a file edit, and a
/// failed prompt.
#[gpui_kit::test]
fn the_scripted_agent_echoes_edits_and_fails(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    a.turn("echo hello there");
    assert_eq!(a.replies(), ["You said: hello there"]);
    a.turn("edit notes.txt first line");
    let notes = a.rig.project().join("notes.txt");
    assert_eq!(std::fs::read_to_string(&notes).unwrap(), "first line\n");
    assert!(
        a.entries()
            .iter()
            .any(|e| matches!(e, AgentEntry::Tool { kind, diffs, .. } if kind == "edit" && diffs.len() == 1)),
        "{:?}",
        a.entries()
    );
    assert_eq!(a.received("session/prompt").len(), 2);
}

/// A real agent CLI, when `OPENIDEA_TEST_AGENT` names its provider (it must be installed and signed in).
#[gpui_kit::test]
fn a_real_agent_cli_replies(cx: &mut TestAppContext) {
    let Ok(provider) = std::env::var("OPENIDEA_TEST_AGENT") else {
        eprintln!("skipped: set OPENIDEA_TEST_AGENT to a provider id (claude, codex, gemini…) to run a real agent CLI");
        return;
    };
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    a.wait("the providers", |p| p.providers.iter().any(|q| q.id == provider));
    let installed = a.read(|p, _| p.providers.iter().any(|q| q.id == provider && q.installed));
    assert!(installed, "{provider} is not installed");
    let chosen = provider.clone();
    a.update(|p, _, cx| {
        p.provider = Some(chosen);
        cx.notify()
    });
    a.send("Reply with the single word pong and nothing else. Do not use any tools.");
    let end = std::time::Instant::now() + std::time::Duration::from_secs(300);
    loop {
        a.cx().run_until_parked();
        let (status, replies) = (a.status(), a.replies());
        if status == Some(AgentStatus::Ready) && !replies.is_empty() {
            assert!(replies.join(" ").to_lowercase().contains("pong"), "{replies:?}");
            break;
        }
        assert!(status != Some(AgentStatus::Failed), "the task failed: {:?}", a.task().and_then(|t| t.error));
        assert!(std::time::Instant::now() < end, "no reply from {provider}: {:?}", a.entries());
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// The scripted MCP server (`common/fake_mcp.py`) answers the host's probe with its two tools.
#[gpui_kit::test]
fn the_scripted_mcp_server_lists_its_tools(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[], false);
    let backend = a.rig.ws.read_with(&a.rig.cx, |w, _| w.backend().clone());
    let input = ide_agent::McpServerInput {
        id: None,
        name: "fake".into(),
        scope: ide_agent::McpScope::User,
        transport: ide_agent::McpTransport::Stdio,
        enabled: true,
        command: Some("python3".into()),
        args: vec![rig::script("fake_mcp.py")],
        env: Vec::new(),
        url: None,
        headers: Vec::new(),
        agents: Vec::new(),
    };
    let servers = ide_host::ops::agent::agent_mcp_save(&backend.host, &backend.window, input).unwrap();
    let id = servers.iter().find(|s| s.name == "fake").unwrap().id.clone();
    let out = std::rc::Rc::new(std::cell::RefCell::new(None));
    let put = out.clone();
    a.rig.cx.update(|_, cx| {
        let test =
            backend.call(cx, move |host, w| async move { ide_host::ops::agent::agent_mcp_test(&host, &w, id).await });
        cx.spawn(async move |_| *put.borrow_mut() = Some(test.await)).detach();
    });
    until(a.cx(), "the MCP probe", |_| out.borrow().is_some());
    let probe = out.borrow_mut().take().unwrap().unwrap();
    assert!(probe.ok, "{probe:?}");
    let tools: Vec<_> = probe.tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(tools, ["echo", "add"]);
}

fn index_of(a: &AgentRig, what: impl Fn(&AgentEntry) -> bool) -> usize {
    a.entries().iter().position(what).unwrap_or_else(|| panic!("no such entry in {:?}", a.entries()))
}

/// #244: replies render as Markdown with links to the project's files; tool output, thoughts and diffs fold and open;
/// the conversation follows streaming output and finds text.
#[gpui_kit::test]
fn the_conversation_renders_markdown_folds_tools_follows_and_finds(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\nsecond line\n"), ("src/main.rs", b"fn main() {}\n")], false);

    // Markdown, with `README.md:1` made a link that opens the file at that line.
    a.turn("markdown");
    let reply = index_of(&a, |e| matches!(e, AgentEntry::Agent { .. }));
    assert!(rig::shown(a.cx(), &format!("agent-entry-{reply}")));
    let markdown = a.update(|p, _, _| p.reply_markdown(reply)).unwrap();
    assert!(markdown.contains("[README.md:1](openidea-file:README.md:1)"), "{markdown}");
    assert!(markdown.contains("```rust\nfn main()"), "code fences stay as they are: {markdown}");
    a.update(|p, _, cx| p.open_link("openidea-file:README.md:2", cx));
    let ws = a.rig.ws.clone();
    let opened = move |cx: &mut VisualTestContext| {
        ws.read_with(cx, |w, cx| {
            w.editors().read(cx).active().map(|v| {
                let v = v.read(cx);
                (v.path.file_name().unwrap().to_string_lossy().into_owned(), v.cursor(cx).line)
            })
        })
    };
    let probe = opened.clone();
    until(a.cx(), "README.md at line 2", |cx| probe(cx) == Some(("README.md".into(), 1)));

    // A tool call's output is folded until clicked; the diff row of an edit opens the file.
    a.send("Say hi");
    a.wait("the permission request", asking);
    click(a.cx(), "agent-permission-allow");
    a.settled("the tool call");
    let tool = index_of(&a, |e| matches!(e, AgentEntry::Tool { output: Some(_), .. }));
    let output = format!("agent-tool-output-{tool}");
    assert!(rig::shown(a.cx(), &output));
    assert!(!a.read(|p, _| p.expanded.iter().any(|(_, i)| *i == tool)));
    click(a.cx(), &output);
    assert!(a.read(|p, _| p.expanded.iter().any(|(_, i)| *i == tool)));
    a.turn("edit src/notes.txt changed");
    let edit = index_of(&a, |e| matches!(e, AgentEntry::Tool { kind, .. } if kind == "edit"));
    click(a.cx(), &format!("agent-diff-{edit}-0"));
    let probe = opened.clone();
    until(a.cx(), "notes.txt open", |cx| probe(cx).is_some_and(|(name, _)| name == "notes.txt"));

    // A thought shows one line until opened.
    a.turn("plan");
    let thought = index_of(&a, |e| matches!(e, AgentEntry::Thought { .. }));
    click(a.cx(), &format!("agent-thought-{thought}"));
    assert!(a.read(|p, _| p.expanded.iter().any(|(_, i)| *i == thought)));
    assert!(a.entries().iter().any(|e| matches!(e, AgentEntry::Plan { items } if items.len() == 3)));

    // Streaming output keeps the newest line in view; scrolling up stops following.
    a.send("slow 30");
    a.wait("streaming", |p| {
        p.selected
            .as_ref()
            .and_then(|id| p.entries.get(id))
            .is_some_and(|e| e.iter().any(|e| matches!(e, AgentEntry::Agent { text } if text.contains("tick 10"))))
    });
    let scroller = a.read(|p, _| p.scroller().clone());
    rig::refresh(a.cx());
    assert!(scroller.read_with(&a.rig.cx, |s, _| s.is_following_tail()), "follows the stream");
    a.cx().update(|_, cx| {
        scroller.update(cx, |s, cx| {
            s.scroll_to_item(0, cx);
        })
    });
    rig::refresh(a.cx());
    assert!(scroller.read_with(&a.rig.cx, |s, _| s.is_scrolled_up()), "scrolled up stays up");
    a.settled("the slow turn");

    // Find in the conversation steps through the entries that hold the text.
    let panel = a.panel.clone();
    a.cx().update(|window, cx| panel.update(cx, |p, cx| p.open_find(window, cx)));
    let input = a.read(|p, _| p.find.as_ref().unwrap().input.clone());
    a.cx().simulate_input("scripted");
    let matches = a.read(|p, _| p.find.as_ref().unwrap().matches.clone());
    assert_eq!(matches.len(), 1, "the one reply of the scripted agent: {matches:?}");
    a.cx().update(|window, cx| input.update(cx, |i, cx| i.set_value("", window, cx)));
    a.cx().simulate_input("Say");
    assert!(rig::shown(a.cx(), "agent-find-count"));
    a.cx().update(|_, cx| panel.update(cx, |p, cx| p.step_find(true, cx)));
    assert_eq!(a.read(|p, _| p.find.as_ref().unwrap().at), 0, "one match wraps to itself");
    a.cx().update(|window, cx| panel.update(cx, |p, cx| p.close_find(window, cx)));
    assert!(a.read(|p, _| p.find.is_none()));
}
