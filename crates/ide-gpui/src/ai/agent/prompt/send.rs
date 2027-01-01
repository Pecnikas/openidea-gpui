//! Sending the message: to the shown task or as a new one, and the draft that comes back when that fails.

use crate::ai::agent::*;

/// The calls creating new tasks, the tasks there were before them, and what the new ones asked for so far.
#[derive(Default)]
pub(in crate::ai::agent) struct Creating {
    pub(in crate::ai::agent) calls: usize,
    pub(in crate::ai::agent) known: HashSet<String>,
    pub(in crate::ai::agent) early: Vec<(String, ide_agent::AgentAttentionReason)>,
}

/// The composer's content kept for a task while another one is shown.
#[derive(Default)]
pub(in crate::ai::agent) struct ComposerDraft {
    pub(in crate::ai::agent) text: String,
    pub(in crate::ai::agent) files: Vec<PathBuf>,
    pub(in crate::ai::agent) images: Vec<AgentImage>,
}

impl ComposerDraft {
    fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.files.is_empty() && self.images.is_empty()
    }
}

pub(in crate::ai::agent) fn composer_text(composer: &Entity<TextareaState>, cx: &App) -> String {
    composer.read(cx).value().to_string()
}

impl AgentPanel {
    /// Keeps what the composer holds for the task left, and puts back what it held for `next`: a draft, its file
    /// references and images never go to another task.
    pub(in crate::ai::agent) fn switch_composer(&mut self, next: &Option<String>, cx: &mut Context<Self>) {
        let leaving = ComposerDraft {
            text: composer_text(&self.composer, cx),
            files: std::mem::take(&mut self.files),
            images: std::mem::take(&mut self.images),
        };
        if leaving.is_empty() {
            self.composers.remove(&self.selected);
        } else {
            self.composers.insert(self.selected.clone(), leaving);
        }
        let back = self.composers.remove(next).unwrap_or_default();
        self.files = back.files;
        self.images = back.images;
        self.completion = None;
        let composer = self.composer.clone();
        if back.text != composer_text(&composer, cx) {
            let (handle, text) = (self.window_handle, back.text);
            cx.defer(move |cx| {
                handle.update(cx, |_, window, cx| composer.update(cx, |c, cx| c.set_value(text, window, cx))).ok();
            });
        }
    }

    /// Sends the composer's message: to the selected task, or as a new task.
    pub fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pinned.is_some() && self.selected_task().is_none() {
            return;
        }
        // The message waits for its pictures.
        if self.preparing > 0 {
            return;
        }
        let raw = self.composer.read(cx).value().to_string();
        let text = raw.trim().to_owned();
        if text.is_empty() && self.files.is_empty() && self.images.is_empty() {
            return;
        }
        self.completion = None;
        self.recall = None;
        if !text.is_empty() && self.sent.last() != Some(&text) {
            self.sent.push(text.clone());
        }
        if self.files.is_empty() && self.images.is_empty() && self.run_schedule_command(&text, window, cx) {
            self.error = None;
            cx.notify();
            return;
        }
        if self.files.is_empty()
            && self.images.is_empty()
            && let Some(command) = composer::shell_command(&raw)
        {
            self.error = None;
            self.run_shell(command.to_owned(), cx);
            self.composer.update(cx, |c, cx| c.set_value("", window, cx));
            cx.notify();
            return;
        }
        let prompt = AgentPrompt {
            text,
            files: self.files.iter().map(|p| IpcPath(p.clone())).collect(),
            images: self.images.clone(),
            editor: self.open_file_context(cx),
        };
        self.open_file_sent();
        self.error = None;
        match self.selected.clone() {
            Some(task) => {
                let draft = ComposerDraft { text: raw, files: self.files.clone(), images: self.images.clone() };
                let id = task.clone();
                let send = self.backend.call_trusted(cx, move |host, w| async move {
                    ops::agent::agent_prompt(&host, &w, id, prompt, false).await
                });
                self.after_sent(send, task, draft, |_, _: (), _| {}, window, cx);
            }
            None => {
                let Some(provider) = self.provider.clone() else {
                    self.error = Some("No agent is installed. Set one up in Agent Settings \u{203a} Agents.".into());
                    cx.notify();
                    return;
                };
                let project = match OpenProject::of(&self.backend.host, &self.backend.window) {
                    Ok(project) => project,
                    Err(e) => {
                        self.error = Some(e.message);
                        cx.notify();
                        return;
                    }
                };
                let expected = project.clone();
                let draft = ComposerDraft { text: raw, files: self.files.clone(), images: self.images.clone() };
                let request = self.new_task_request(prompt, provider.clone(), false);
                let create = self
                    .backend
                    .call_trusted(cx, move |host, w| async move { ops::agent::agent_create(&host, &w, request).await });
                #[cfg(feature = "test-support")]
                let create = match self.create_gate.take() {
                    Some(release) => cx.spawn(async move |_, _| {
                        let result = create.await;
                        release.await.ok();
                        result
                    }),
                    None => create,
                };
                if self.creating.calls == 0 {
                    self.creating.known = self.tasks.iter().map(|t| t.id.clone()).collect();
                }
                self.creating.calls += 1;
                self.after_or(
                    create,
                    move |this, task: AgentTask, _, cx| {
                        if !this.same_project(&expected) {
                            return this.created(cx);
                        }
                        this.new_task_created();
                        let id = task.id.clone();
                        if this.task(&id).is_none() {
                            this.tasks.insert(0, task);
                        }
                        this.select(Some(id.clone()), cx);
                        this.created(cx);
                    },
                    move |this, window, cx| {
                        this.created(cx);
                        if !this.same_project(&project) {
                            return;
                        }
                        this.restore_draft(None, draft, window, cx);
                    },
                    window,
                    cx,
                );
            }
        }
        self.composer.update(cx, |c, cx| c.set_value("", window, cx));
        self.files.clear();
        self.images.clear();
        cx.notify();
    }

    /// Puts a message that could not be sent back in the composer of its task (`None`: the new task's). Never merges its
    /// attachments into another task or a new message typed in the meantime.
    fn restore_draft(&mut self, of: Option<String>, draft: ComposerDraft, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected != of {
            self.composers.entry(of).or_insert(draft);
            return;
        }
        // A scheduled text left its attachments here.
        let only_text = draft.files.is_empty() && draft.images.is_empty();
        let free = only_text || self.files.is_empty() && self.images.is_empty();
        if free && self.composer.read(cx).value().is_empty() {
            self.composer.update(cx, |c, cx| c.set_value(draft.text, window, cx));
            if !only_text {
                (self.files, self.images) = (draft.files, draft.images);
            }
        }
    }

    /// Runs `then` once `call` took `task`'s message; when it fails the message goes back to its composer.
    pub(in crate::ai::agent) fn after_sent<T: 'static>(
        &mut self,
        call: Task<ide_core::IdeResult<T>>,
        task: String,
        draft: ComposerDraft,
        then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project = OpenProject::of(&self.backend.host, &self.backend.window);
        self.after_or(
            call,
            move |this, value, _, cx| then(this, value, cx),
            move |this, window, cx| {
                // A deleted task has no composer to go back to.
                if project.is_ok_and(|p| this.same_project(&p)) && this.task(&task).is_some() {
                    this.restore_draft(Some(task), draft, window, cx);
                }
            },
            window,
            cx,
        );
    }

    /// A new task was created, or could not be: what the new tasks asked for meanwhile is told now.
    fn created(&mut self, cx: &mut Context<Self>) {
        self.creating.calls -= 1;
        if self.creating.calls == 0 {
            for (task, reason) in std::mem::take(&mut self.creating).early {
                self.ask_attention(task, reason, cx);
            }
        }
    }

    pub(in crate::ai::agent) fn pick_attachments(&mut self, folder: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.backend.is_remote() {
            let why = "The agent runs on the project's machine and cannot read files of this computer.";
            self.error = Some(crate::app::locale::text(why).to_string());
            return cx.notify();
        }
        let Ok(expected) = OpenProject::of(&self.backend.host, &self.backend.window) else { return };
        let task = self.selected.clone();
        let provider = self.provider.clone();
        // Where a chooser picks files or folders but not both (Linux portals, Windows), Folder… asks for folders.
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: !folder,
            directories: folder || cx.can_select_mixed_files_and_dirs(),
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await {
                this.update(cx, |this, cx| {
                    if this.selected == task
                        && (task.is_some() || this.provider == provider)
                        && this.same_project(&expected)
                        && this.backend.host.require_trust(&this.backend.window).is_ok()
                    {
                        this.attach_paths(paths, cx);
                    }
                })
                .ok();
            }
        })
        .detach();
    }
}
