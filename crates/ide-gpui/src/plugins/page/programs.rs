//! Questions about a plugin's approved executable that another file replaced since: what changed, and the approval of
//! exactly the file that was shown.

use crate::app::locale::{message, messages, text as tr};
use crate::shell::workspace::Workspace;
use crate::ui::prompt::{Choice, Level, NoticeAction, Prompt};
use gpui_kit::*;
use ide_host::plugins::{PluginProgram, commands};
use ide_plugin::ProgramChange;
use ide_workspace::SettingsScope;
use std::rc::Rc;

/// What the user is told before a replaced executable is approved.
pub(super) fn change_text(plugin: &str, change: &ProgramChange, remote: bool) -> String {
    let date = |ms: Option<u64>| ms.map_or(tr("Unknown").to_string(), |ms| crate::vcs::difftab::stamp(ms as f64));
    let file = |size: Option<u64>, modified: Option<u64>| match size {
        Some(size) => {
            messages("{size} bytes \u{b7} modified {time}", &[("size", &size.to_string()), ("time", &date(modified))])
        }
        None => tr("Unknown").to_string(),
    };
    let scope = tr(if change.project { "Project" } else { "Global" });
    let risk = if remote {
        "Allowing this version is equivalent to running arbitrary code on the remote host."
    } else {
        "Allowing this version is equivalent to running arbitrary code on this machine."
    };
    [
        format!("{plugin} \u{b7} {} ({scope})", change.capability),
        message("{path} changed since you approved it.", "path", &change.path),
        String::new(),
        message("Approved on {approved}", "approved", &date(change.approved_ms)),
        message(
            "Previous file \u{b7} {previous}",
            "previous",
            &file(change.previous_size, change.previous_modified_ms),
        ),
        message("New file \u{b7} {current}", "current", &file(Some(change.size), change.modified_ms)),
        String::new(),
        tr(risk).to_string(),
    ]
    .join("\n")
}

impl Workspace {
    /// Asks whether the replaced executable may run; Escape denies it, and the keyboard reaches Deny first.
    pub(in crate::plugins) fn ask_program_change(
        &mut self,
        plugin: &str,
        change: &ProgramChange,
        allow: Choice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let plugin = crate::plugins::ui::plugin_name(plugin, cx);
        let question = Prompt {
            title: tr("Approve plugin executable").to_string(),
            body: change_text(&plugin, change, self.backend.is_remote()),
            input: None,
            choices: vec![Choice::new("Deny", |_, _, _| {}).refusal(), allow.danger().grant()],
        };
        self.overlay.update(cx, |o, cx| o.ask_with_level(question, Level::Warning, window, cx));
    }

    /// A plugin's language server did not start: offers a review when that is because its executable was replaced.
    pub(crate) fn plugin_server_failed(&mut self, plugin: &str, program: &str, cx: &mut Context<Self>) {
        let Some(plugins) = self.backend.plugins() else { return };
        let key = (plugin.to_owned(), program.to_owned());
        let (id, name) = key.clone();
        let task = self.backend.call(cx, move |host, w| async move {
            commands::plugin_program(&host, &plugins, &w, id, name, SettingsScope::Global).await
        });
        cx.spawn(async move |this, cx| {
            let Ok(Some(PluginProgram::Changed { change, revision, .. })) = task.await else { return };
            this.update(cx, |this, cx| {
                if this.reviewed_programs.insert(key.clone(), revision.clone()).as_ref() == Some(&revision) {
                    return;
                }
                let text = message("{path} changed since you approved it.", "path", &key.1);
                let text = format!("{}: {text}", crate::plugins::ui::plugin_name(&key.0, cx));
                let me = cx.weak_entity();
                let review = move |window: &mut Window, cx: &mut App| {
                    let (key, change, revision) = (key.clone(), change.clone(), revision.clone());
                    me.update(cx, |this, cx| this.review_server_program(key, change, revision, window, cx)).ok();
                };
                let actions: Vec<(&'static str, NoticeAction)> = vec![("Review", Rc::new(review))];
                this.overlay.update(cx, |o, cx| o.offer(Level::Warning, text, actions, cx));
            })
            .ok();
        })
        .detach();
    }

    fn review_server_program(
        &mut self,
        key: (String, String),
        change: ProgramChange,
        revision: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (me, owner, (plugin, program)) = (cx.weak_entity(), key.0.clone(), key.clone());
        let allow = Choice::new("Allow new version", move |_, _, cx| {
            me.update(cx, |this, cx| {
                let Some(plugins) = this.backend.plugins() else { return };
                let task = this.backend.call(cx, move |host, w| async move {
                    let scope = SettingsScope::Global;
                    commands::plugin_reapprove_program(&host, &plugins, &w, plugin, program, scope, revision).await
                });
                cx.spawn(async move |this, cx| {
                    if let Err(e) = task.await {
                        this.update(cx, |this, cx| {
                            this.reviewed_programs.remove(&key);
                            this.notify(Level::Error, e.message, cx);
                        })
                        .ok();
                    }
                })
                .detach();
            })
            .ok();
        });
        self.ask_program_change(&owner, &change, allow, window, cx);
    }
}
