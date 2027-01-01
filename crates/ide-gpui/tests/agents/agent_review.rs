//! Review of an agent's edits in the editor (`agents.reviewEdits`), against a scripted agent that edits files.

use crate::common;
#[allow(dead_code)]
#[path = "../common/agent.rs"]
mod rig;

use gpui_kit::{Entity, Modifiers, TestAppContext, px};
use ide_gpui::ai::agent::changes::review::{self, Answer, button_bounds};
use ide_gpui::edit::editor::DocView;
use rig::{AgentRig, agent_rig, click, shown, until};
use std::path::PathBuf;

const BASE: &str = "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\n";
/// Two edits of `BASE`: line 2 changed, line 7 gone.
const EDITED: &str = "one\\nTWO words\\nthree\\nfour\\nfive\\nsix\\neight";

fn set(a: &mut AgentRig, key: &str, value: &str) {
    use ide_workspace::SettingsScope::Global;
    let backend = a.rig.ws.read_with(&a.rig.cx, |w, _| w.backend().clone());
    ide_host::ops::project::settings_set(&backend.host, &backend.window, Global, key.into(), value.into()).unwrap();
}

/// The Agent window with an agent in a mode that edits files without asking, the setting being `on`.
fn review_rig(cx: &mut TestAppContext, files: &[(&str, &[u8])], on: bool) -> AgentRig {
    let mut a = agent_rig(cx, files, true);
    set(&mut a, "agents.reviewEdits", if on { "true" } else { "false" });
    let backend = a.rig.ws.read_with(&a.rig.cx, |w, _| w.backend().clone());
    let agents = backend.host.project(&backend.window).unwrap().agents.clone();
    agents
        .save_custom_agent(ide_agent::CustomAgentInput {
            id: "editing".into(),
            base: Some("gemini".into()),
            name: "Editing".into(),
            command: "python3".into(),
            args: vec![rig::script("fake_acp.py"), a.log.display().to_string(), "auto_edit".into()],
            env: Default::default(),
        })
        .unwrap();
    a.update(|p, _, cx| p.load_providers(cx));
    a.wait("the editing agent", |p| p.providers.iter().any(|p| p.id == "editing" && p.installed));
    a.update(|p, _, cx| {
        p.provider = Some("editing".into());
        cx.notify()
    });
    a
}

fn waiting(a: &AgentRig) -> Vec<(String, u32)> {
    a.rig.ws.read_with(&a.rig.cx, |w, cx| {
        let files = w.reviews().read(cx).files();
        files.iter().map(|f| (f.path.file_name().unwrap().to_string_lossy().into_owned(), f.hunks)).collect()
    })
}

fn queued(a: &mut AgentRig, want: &[(&str, u32)]) {
    let ws = a.rig.ws.clone();
    let want: Vec<_> = want.iter().map(|(f, n)| (f.to_string(), *n)).collect();
    until(a.cx(), &format!("the queue {want:?}"), |cx| {
        ws.read_with(cx, |w, cx| {
            let files = w.reviews().read(cx).files();
            files
                .iter()
                .map(|f| (f.path.file_name().unwrap().to_string_lossy().into_owned(), f.hunks))
                .collect::<Vec<_>>()
        }) == want
    });
}

fn open(a: &mut AgentRig, name: &str) -> Entity<DocView> {
    let file = a.rig.project().join(name);
    let ws = a.rig.ws.clone();
    let path = file.clone();
    a.cx().update(|window, cx| ws.update(cx, |w, cx| w.open_file(path, None, window, cx)));
    front(a, &file)
}

fn front(a: &mut AgentRig, file: &PathBuf) -> Entity<DocView> {
    let ws = a.rig.ws.clone();
    let mut found = None;
    until(a.cx(), "the editor", |cx| {
        found = ws.read_with(cx, |w, cx| w.active_editor(cx).filter(|v| v.read(cx).path == *file));
        found.is_some()
    });
    found.unwrap()
}

/// Waits until `view` shows `n` edits, laid out.
fn edits(a: &mut AgentRig, view: &Entity<DocView>, n: usize) {
    let view = view.clone();
    let executor = a.cx().executor();
    until(a.cx(), &format!("{n} edits"), |cx| {
        executor.advance_clock(std::time::Duration::from_millis(100));
        cx.update(|window, _| window.refresh());
        view.read_with(cx, |v, _| v.review.count()) == n
    });
    rig::refresh(a.cx());
}

fn press(a: &mut AgentRig, view: &Entity<DocView>, edit: usize, answer: Answer) {
    let v = view.clone();
    let mut at = None;
    until(a.cx(), "the button", |cx| {
        cx.update(|window, _| window.refresh());
        at = v.read_with(cx, |v, _| button_bounds(&v.review.shown().borrow(), edit, answer));
        at.is_some()
    });
    a.cx().simulate_click(at.unwrap().center(), Modifiers::default());
    a.cx().run_until_parked();
}

fn on_disk(a: &AgentRig, name: &str) -> Option<String> {
    std::fs::read_to_string(a.rig.project().join(name)).ok()
}

fn text(a: &AgentRig, view: &Entity<DocView>) -> String {
    view.read_with(&a.rig.cx, |v, cx| v.state.read(cx).text().to_string())
}

fn caret(a: &AgentRig, view: &Entity<DocView>) -> usize {
    view.read_with(&a.rig.cx, |v, cx| {
        let s = v.state.read(cx);
        s.text().to_string()[..s.cursor()].matches('\n').count()
    })
}

#[gpui_kit::test]
fn an_agents_edits_are_marked_and_kept_or_undone_one_by_one(cx: &mut TestAppContext) {
    let mut a = review_rig(cx, &[("a.txt", BASE.as_bytes())], true);
    let view = open(&mut a, "a.txt");
    a.new_task(&format!("edit a.txt {EDITED}"));
    queued(&mut a, &[("a.txt", 2)]);
    edits(&mut a, &view, 2);
    assert!(shown(a.cx(), "agent-review-bar"));

    // The removed line stands in a row of its own above the changed one, the buttons under it.
    let rows = |a: &AgentRig, rows: std::ops::Range<usize>| {
        view.read_with(&a.rig.cx, |v, cx| {
            let v = v.review.shown();
            v.borrow().spacers(&rows, cx).iter().map(|s| (s.line(), s.rows())).collect::<Vec<_>>()
        })
    };
    assert_eq!(rows(&a, 0..8), [(1, 1), (1, 1), (6, 1), (6, 1)]);

    press(&mut a, &view, 0, Answer::Keep);
    queued(&mut a, &[("a.txt", 1)]);
    edits(&mut a, &view, 1);
    assert_eq!(on_disk(&a, "a.txt").unwrap(), EDITED.replace("\\n", "\n") + "\n", "Keep writes nothing");
    assert_eq!(caret(&a, &view), 6, "Keep goes to the next edit");

    press(&mut a, &view, 0, Answer::Undo);
    queued(&mut a, &[]);
    edits(&mut a, &view, 0);
    let undone = BASE.replace("two", "TWO words");
    assert_eq!(text(&a, &view), undone);
    let file = a.rig.project().join("a.txt");
    until(a.cx(), "the save", |_| std::fs::read_to_string(&file).unwrap() == undone);
    assert!(!shown(a.cx(), "agent-review-bar"));
}

#[gpui_kit::test]
fn nothing_is_marked_while_the_setting_is_off(cx: &mut TestAppContext) {
    let mut a = review_rig(cx, &[("a.txt", BASE.as_bytes())], false);
    let view = open(&mut a, "a.txt");
    a.new_task(&format!("edit a.txt {EDITED}"));
    let v = view.clone();
    until(a.cx(), "the new text", |cx| v.read_with(cx, |v, cx| v.state.read(cx).text().to_string().contains("TWO")));
    assert_eq!(waiting(&a), []);
    assert_eq!(view.read_with(&a.rig.cx, |v, _| v.review.count()), 0);
    assert!(!shown(a.cx(), "agent-review-bar"));
}

#[gpui_kit::test]
fn the_edits_follow_the_users_typing(cx: &mut TestAppContext) {
    let mut a = review_rig(cx, &[("a.txt", BASE.as_bytes())], true);
    let view = open(&mut a, "a.txt");
    a.new_task(&format!("edit a.txt {EDITED}"));
    edits(&mut a, &view, 2);
    // A line of the user's above the edits: they move down with their text, also before the backend answers.
    view.clone().update_in(a.cx(), |v, window, cx| {
        v.state.update(cx, |s, cx| {
            s.set_selected_range(0..0, cx);
            s.insert("mine\n", window, cx);
        })
    });
    let lines = view.read_with(&a.rig.cx, |v, cx| {
        v.review.shown().borrow().spacers(&(0..9), cx).iter().map(|s| s.line()).collect::<Vec<_>>()
    });
    assert_eq!(lines, [2, 2, 7, 7]);
    edits(&mut a, &view, 2);
    // Undo takes only the agent's text back; the user's line stays, and the editor's Undo brings the edit back.
    press(&mut a, &view, 0, Answer::Undo);
    let v = view.clone();
    until(a.cx(), "the undo", |cx| v.read_with(cx, |v, cx| !v.state.read(cx).text().to_string().contains("TWO")));
    assert_eq!(text(&a, &view), "mine\n".to_owned() + &BASE.replace("seven\n", ""));
    a.cx().dispatch_action(gpui_kit::component::input::Undo);
    a.cx().run_until_parked();
    assert!(text(&a, &view).contains("TWO words"));
}

/// Holds the host at the next edit of a document, for as long as the sender of the channel lives.
#[derive(Clone, Default)]
struct SlowHost(std::sync::Arc<std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>>);

impl ide_workspace::documents::DocumentObserver for SlowHost {
    fn changed(
        &self,
        _: ide_core::DocId,
        _: &std::path::Path,
        _: u32,
        _: &[ide_text::AppliedChange],
        _: &dyn Fn() -> String,
    ) {
        let hold = self.0.lock().unwrap().take();
        if let Some(hold) = hold {
            hold.recv().ok();
        }
    }
}

#[gpui_kit::test]
fn the_edits_are_asked_for_again_however_long_the_host_takes_the_typed_text(cx: &mut TestAppContext) {
    let mut a = review_rig(cx, &[("a.txt", BASE.as_bytes())], true);
    let slow = SlowHost::default();
    let backend = a.rig.ws.read_with(&a.rig.cx, |w, _| w.backend().clone());
    backend.host.project(&backend.window).unwrap().documents.add_observer(std::sync::Arc::new(slow.clone()));
    let view = open(&mut a, "a.txt");
    a.new_task(&format!("edit a.txt {EDITED}"));
    edits(&mut a, &view, 2);
    // The user takes the first edit back by typing.
    let (release, hold) = std::sync::mpsc::channel();
    *slow.0.lock().unwrap() = Some(hold);
    view.clone().update_in(a.cx(), |v, window, cx| {
        let from = v.text(cx).find("TWO words").unwrap();
        v.replace_text(from..from + "TWO words".len(), "two".into(), window, cx);
    });
    for _ in 0..500 {
        a.cx().executor().advance_clock(std::time::Duration::from_millis(10));
        a.cx().run_until_parked();
    }
    drop(release);
    edits(&mut a, &view, 1);
}

#[gpui_kit::test]
fn a_created_file_is_deleted_only_after_a_confirmation(cx: &mut TestAppContext) {
    let mut a = review_rig(cx, &[("a.txt", BASE.as_bytes())], true);
    a.new_task("edit made.txt hello");
    queued(&mut a, &[("made.txt", 1)]);
    let view = open(&mut a, "made.txt");
    edits(&mut a, &view, 1);
    press(&mut a, &view, 0, Answer::Undo);
    let overlay = a.rig.ws.read_with(&a.rig.cx, |w, _| w.overlay().clone());
    let body = overlay.read_with(&a.rig.cx, |o, _| o.body().map(str::to_owned)).expect("a confirmation");
    assert!(body.contains("made.txt"), "{body}");
    a.answer(None, "Cancel");
    assert_eq!(on_disk(&a, "made.txt").as_deref(), Some("hello\n"));

    press(&mut a, &view, 0, Answer::Undo);
    a.answer(None, "Delete File");
    let file = a.rig.project().join("made.txt");
    until(a.cx(), "the deletion", |_| !file.exists());
    queued(&mut a, &[]);
    // The notice takes it back.
    let o = overlay.clone();
    until(a.cx(), "the notice", |cx| {
        o.read_with(cx, |o, _| o.balloons().iter().any(|b| b.text.contains("Agent changes undone")))
    });
    let action = overlay.read_with(&a.rig.cx, |o, _| {
        o.balloons().iter().find(|b| b.text.contains("Agent changes undone")).unwrap().actions[0].1.clone()
    });
    a.cx().update(|window, cx| action(window, cx));
    until(a.cx(), "the file back", |_| file.exists());
}

#[gpui_kit::test]
fn the_bar_and_the_keys_walk_the_edits_and_answer_whole_files(cx: &mut TestAppContext) {
    let mut a = review_rig(cx, &[("a.txt", BASE.as_bytes()), ("b.txt", BASE.as_bytes())], true);
    a.cx().update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let first = open(&mut a, "a.txt");
    a.new_task(&format!("edit a.txt {EDITED}"));
    a.turn(&format!("edit b.txt {EDITED}"));
    queued(&mut a, &[("a.txt", 2), ("b.txt", 2)]);
    edits(&mut a, &first, 2);

    a.cx().dispatch_action(review::NextAgentChange);
    a.cx().run_until_parked();
    assert_eq!(caret(&a, &first), 1);
    a.cx().simulate_keystrokes("alt-shift-pagedown");
    a.cx().run_until_parked();
    assert_eq!(caret(&a, &first), 6);
    // Past the last edit of the file the next one with edits opens.
    a.cx().dispatch_action(review::NextAgentChange);
    let second = a.rig.project().join("b.txt");
    let second = front(&mut a, &second);
    edits(&mut a, &second, 2);
    let v = second.clone();
    until(a.cx(), "the first edit of b.txt", |cx| v.read_with(cx, |v, cx| v.state.read(cx).cursor()) == "one\n".len());

    click(a.cx(), "review-keep-file");
    queued(&mut a, &[("a.txt", 2)]);
    assert!(on_disk(&a, "b.txt").unwrap().contains("TWO"));

    a.cx().dispatch_action(review::UndoAllAgentChanges);
    a.cx().run_until_parked();
    a.answer(None, "Undo Changes");
    let file = a.rig.project().join("a.txt");
    until(a.cx(), "the old text", |_| std::fs::read_to_string(&file).unwrap() == BASE);
    queued(&mut a, &[]);
}

#[gpui_kit::test]
fn undo_waits_while_an_agent_works(cx: &mut TestAppContext) {
    let mut a = review_rig(cx, &[("a.txt", BASE.as_bytes())], true);
    let view = open(&mut a, "a.txt");
    a.new_task(&format!("edit a.txt {EDITED}"));
    edits(&mut a, &view, 2);
    a.type_text("slow 30");
    a.update(|p, window, cx| p.send(window, cx));
    let ws = a.rig.ws.clone();
    until(a.cx(), "the agent at work", |cx| ws.read_with(cx, |w, cx| w.reviews().read(cx).working()));
    press(&mut a, &view, 0, Answer::Undo);
    let overlay = a.rig.ws.read_with(&a.rig.cx, |w, _| w.overlay().clone());
    assert!(overlay.read_with(&a.rig.cx, |o, _| o.balloons().iter().any(|b| b.text.contains("stop it to undo"))));
    assert!(text(&a, &view).contains("TWO"));
    // Keep writes no file: it stays available.
    press(&mut a, &view, 0, Answer::Keep);
    queued(&mut a, &[("a.txt", 1)]);
}

#[gpui_kit::test]
fn a_narrow_bar_moves_its_answers_to_a_menu(cx: &mut TestAppContext) {
    let mut a = review_rig(cx, &[("a.txt", BASE.as_bytes())], true);
    let view = open(&mut a, "a.txt");
    a.new_task(&format!("edit a.txt {EDITED}"));
    edits(&mut a, &view, 2);
    a.cx().simulate_resize(gpui_kit::size(px(1800.), px(900.)));
    rig::refresh(a.cx());
    rig::refresh(a.cx());
    assert!(shown(a.cx(), "review-keep-all") && !shown(a.cx(), "review-more"));
    a.cx().simulate_resize(gpui_kit::size(px(980.), px(700.)));
    rig::refresh(a.cx());
    rig::refresh(a.cx());
    assert!(!shown(a.cx(), "review-keep-all") && shown(a.cx(), "review-keep-file"));
    click(a.cx(), "review-more");
    click(a.cx(), "agent-review-menu-2");
    queued(&mut a, &[]);
}

#[gpui_kit::test]
fn the_changed_words_follow_the_theme(cx: &mut TestAppContext) {
    use ide_gpui::ui::theme::Palette;
    let mut a = review_rig(cx, &[("a.txt", BASE.as_bytes())], true);
    let view = open(&mut a, "a.txt");
    a.new_task(&format!("edit a.txt {EDITED}"));
    edits(&mut a, &view, 2);
    let hue = |a: &AgentRig| view.read_with(&a.rig.cx, |v, _| v.review.word_colour()).unwrap().opacity(1.);
    let stripe = |dark| Palette::of(dark).diff_inserted_stripe.opacity(1.);
    let base = |c: gpui_kit::Hsla| (c.h, c.s, c.l);
    assert_eq!(base(hue(&a)), base(stripe(false)));
    // Stored as well: the app reads the settings again once the file that `review_rig` wrote is seen.
    let ws = a.rig.ws.clone();
    a.cx().update(|window, cx| ws.update(cx, |w, cx| w.choose_theme("dark", window, cx)));
    a.cx().run_until_parked();
    assert_eq!(base(hue(&a)), base(stripe(true)));
}
