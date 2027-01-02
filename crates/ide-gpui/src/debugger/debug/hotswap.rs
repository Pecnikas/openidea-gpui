//! Reloading changed classes into a running JVM.

use super::*;

impl Debugger {
    /// After a successful build: reloads the changed classes into the Java sessions that can take them, or offers
    /// to, as Debugger › HotSwap says. Returns what it did.
    pub fn after_compile(&mut self, cx: &mut Context<Self>) -> Option<HotSwapAfter> {
        let capable = self
            .sessions
            .iter()
            .any(|s| ops::debug::debug_capabilities(&self.backend.host, s.id).is_ok_and(|c| c.hot_code_replace));
        let action = hot_swap_after(self.backend.effective().debugger.hot_swap_after_compile, capable)?;
        match action {
            HotSwapAfter::Reload => self.reload_changed_classes(cx),
            HotSwapAfter::Ask => {
                let Some(workspace) = self.workspace.clone() else { return Some(action) };
                let debugger = cx.entity().downgrade();
                cx.spawn(async move |_, cx| {
                    workspace
                        .update(cx, |w, cx| {
                            let reload = std::rc::Rc::new(move |_: &mut Window, cx: &mut App| {
                                debugger.update(cx, |d, cx| d.reload_changed_classes(cx)).ok();
                            });
                            let text = "Classes changed. Reload them into the debug session?";
                            let actions = vec![("Reload", reload as _)];
                            w.overlay().update(cx, |o, cx| o.notify_with(Level::Info, text, actions, cx));
                        })
                        .ok();
                })
                .detach();
            }
        }
        Some(action)
    }

    /// HotSwap (`reloadChangedClasses`): compiles the modules of the sessions that can reload classes, then reloads them.
    pub fn reload_changed_classes(&mut self, cx: &mut Context<Self>) {
        let sessions: Vec<(DebugSessionId, Module)> = self
            .sessions
            .iter()
            .filter(|s| ops::debug::debug_capabilities(&self.backend.host, s.id).is_ok_and(|c| c.hot_code_replace))
            .map(|s| (s.id, s.module.clone().unwrap_or_default()))
            .collect();
        if sessions.is_empty() {
            return self.tell(Level::Info, "No debug session can reload classes".into(), cx);
        }
        if let Some(workspace) = self.workspace.clone() {
            workspace.update(cx, |w, cx| w.editors().update(cx, |a, cx| a.save_all(cx))).ok();
        }
        self.tell(Level::Info, "Compiling changed classes\u{2026}".into(), cx);
        let configs: std::collections::HashMap<DebugSessionId, String> =
            self.sessions.iter().filter_map(|s| Some((s.id, s.config.as_ref()?.id.clone()))).collect();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            // One build per module: the way its launch built it, or the jdtls workspace java-debug follows.
            let mut built = std::collections::BTreeMap::new();
            for (_, module) in &sessions {
                if built.contains_key(module) {
                    continue;
                }
                let (status, outputs) = if module.own_build {
                    let info = ops::java::java_resolve_launch(
                        &host,
                        &w,
                        PathBuf::from(&module.dir),
                        module.test,
                        ide_run::BuildPolicy::Make,
                        ide_core::RequestId::next(),
                        false,
                        ops::Channel::new(|_: ide_build::compile::BuildEvent| {}),
                    )
                    .await?;
                    let files = (!info.written_classes.is_empty()).then_some(info.written_classes);
                    (info.build.unwrap_or(JavaBuildStatus::Failed), (Some(info.output_dirs), files))
                } else {
                    let dir = PathBuf::from(&module.dir);
                    (ops::java::java_build_workspace(&host, &w, dir, None).await?, (None, None))
                };
                built.insert(module.clone(), outputs);
                match status {
                    JavaBuildStatus::Succeeded => {}
                    JavaBuildStatus::Cancelled => {
                        return Ok((Level::Info, "Hot Swap cancelled".to_owned(), Vec::new()));
                    }
                    _ => {
                        return Ok((
                            Level::Error,
                            "Hot Swap failed: compilation failed, fix the errors and reload again.".into(),
                            Vec::new(),
                        ));
                    }
                }
            }
            let (mut changed, mut errors) = (std::collections::BTreeSet::new(), Vec::new());
            let mut events = Vec::new();
            for (id, module) in sessions {
                let (dirs, files) = built.get(&module).cloned().unwrap_or_default();
                let result = ops::debug::debug_redefine_classes(&host, id, dirs, files).await;
                events.extend(redefined(id, configs.get(&id), &result));
                match result {
                    Ok(r) => {
                        changed.extend(r.changed_classes);
                        errors.extend(r.error_message);
                    }
                    Err(e) => errors.push(e.message),
                }
            }
            let (level, text) = hot_swap_message(changed.len(), &errors);
            Ok((level, text, events))
        });
        cx.spawn(async move |this, cx| {
            let (level, text, events) = match task.await {
                Ok(m) => m,
                Err(e) => (Level::Error, format!("Hot Swap failed: {}", e.message), Vec::new()),
            };
            this.update(cx, |this, cx| {
                this.tell(level, text, cx);
                if let Some(workspace) = this.workspace.clone() {
                    crate::plugins::events::classes_redefined(&workspace, events, cx);
                }
            })
            .ok();
        })
        .detach();
    }
}

/// The notification of a reload (`hotSwapMessage`, IDEA's wording).
/// What a successful build does to the running Java debug sessions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotSwapAfter {
    Reload,
    Ask,
}

/// `capable`: a running session can reload classes.
pub fn hot_swap_after(policy: ide_core::workflow_settings::HotSwapPolicy, capable: bool) -> Option<HotSwapAfter> {
    use ide_core::workflow_settings::HotSwapPolicy as P;
    match policy {
        _ if !capable => None,
        P::Always => Some(HotSwapAfter::Reload),
        P::Ask => Some(HotSwapAfter::Ask),
        P::Never => None,
    }
}

/// What plugins hear of the reload in one session; nothing when it had nothing to reload.
pub(super) fn redefined(
    session: DebugSessionId,
    config: Option<&String>,
    result: &IdeResult<ide_dap::HotSwapResult>,
) -> Option<ide_plugin::JavaClassesRedefined> {
    let (classes, error) = match result {
        Ok(r) => (r.changed_classes.clone(), r.error_message.clone()),
        Err(e) => (Vec::new(), Some(e.message.clone())),
    };
    let session = session.0.to_string();
    (!classes.is_empty() || error.is_some()).then(|| ide_plugin::JavaClassesRedefined {
        session,
        config: config.cloned(),
        classes,
        error,
    })
}

pub(super) fn hot_swap_message(changed: usize, errors: &[String]) -> (Level, String) {
    // java-debug reports this after redefineClasses succeeded.
    let obsolete = |e: &String| e.trim() == "JVM contains obsolete methods";
    if errors.iter().any(|e| !obsolete(e)) {
        return (Level::Error, format!("Hot Swap failed: {}", errors.join("\n")));
    }
    if !errors.is_empty() {
        return (
            Level::Warning,
            "Classes reloaded. Active frames keep running the old code until they return. New calls use the reloaded code."
                .into(),
        );
    }
    match changed {
        0 => (Level::Info, "Loaded classes are up to date. Nothing to reload.".into()),
        1 => (Level::Info, "1 class reloaded".into()),
        n => (Level::Info, format!("{n} classes reloaded")),
    }
}
