//! Debug an Xcode scheme: on a simulator by attaching LLDB to the app suspended by simctl, on the Mac by
//! launching what the run built under LLDB. Tests are attached to as their process appears.
use super::*;
use crate::exec::run::Exit;
use futures::channel::oneshot;
use ide_core::RunId;
use serde_json::json;

fn attach(name: String, root: PathBuf, run: RunId, pid: u32) -> ide_dap::LaunchConfig {
    ide_dap::LaunchConfig {
        name,
        adapter: "lldb-dap".into(),
        request: "attach".into(),
        program: None,
        args: vec![],
        cwd: Some(root.into()),
        env: BTreeMap::new(),
        extra_json: Some(
            json!({
                "pid": pid,
                (ide_dap::RUN_LINK): run,
                "sourceMap": ops::debug::SOURCE_MAP.map(|(from, to)| [from, to])
            })
            .to_string(),
        ),
    }
}

/// No test was selected, or its process was not the one the project names.
const NO_TESTS: &str = "The tests ended before the debugger could attach. The Run window shows their results.";

const FAILED: &str = "The run ended before the app started. The Run window shows why.";

/// The pid the run announces, or how it ended without one. A closed tab ends it as Stop does.
async fn announced(mut pid: oneshot::Receiver<u32>, mut ended: oneshot::Receiver<Option<Exit>>) -> Result<u32, Exit> {
    use futures::future::Either;
    let exit = match futures::future::select(&mut pid, &mut ended).await {
        Either::Left((Ok(pid), _)) => return Ok(pid),
        Either::Left((Err(_), ended)) => ended.try_recv().ok().flatten(),
        Either::Right((exit, pid)) => match pid.try_recv() {
            Ok(Some(pid)) => return Ok(pid),
            _ => Some(exit.unwrap_or_default()),
        },
    };
    Err(exit.map_or(Exit { code: None, stopped: true }, |e| e.unwrap_or(Exit { code: None, stopped: false })))
}

/// `message` of the host in the interface's language, when it is one of [`ide_run::xcode_mac::TEXTS`].
pub(crate) fn translated(message: &str) -> String {
    let (why, said) =
        message.split_once(ide_run::xcode_mac::DEBUGGER_SAID).map_or((message, None), |(w, s)| (w, Some(s)));
    let why = ide_run::xcode_mac::TEXTS.iter().copied().chain([FAILED, NO_TESTS]).find_map(|text| {
        let values = values_of(text, why)?;
        Some(crate::app::locale::messages(text, &values))
    });
    match (why, said) {
        (None, _) => message.to_owned(),
        (Some(why), None) => why,
        (Some(why), Some(said)) => {
            format!("{why}\n{}", crate::app::locale::message("The debugger said: {text}", "text", said))
        }
    }
}

/// The values of the placeholders of `template` that make it `message`.
fn values_of<'a>(template: &'a str, message: &'a str) -> Option<Vec<(&'a str, &'a str)>> {
    let mut parts = template.split('{');
    let mut rest = message.strip_prefix(parts.next()?)?;
    let mut values = Vec::new();
    for part in parts {
        let (name, literal) = part.split_once('}')?;
        let at = if literal.is_empty() { rest.len() } else { rest.find(literal)? };
        values.push((name, &rest[..at]));
        rest = &rest[at + literal.len()..];
    }
    rest.is_empty().then_some(values)
}

impl Debugger {
    pub(super) fn start_xcode(
        &mut self,
        config: ide_run::RunConfig,
        root: PathBuf,
        run: Entity<Run>,
        cx: &mut Context<Self>,
    ) {
        if !ide_run::xcode::host_supported() {
            return self.fail(crate::app::locale::text("Xcode schemes are debugged on macOS only.").to_string(), cx);
        }
        self.starting = true;
        let stale: Vec<_> = self
            .sessions
            .iter()
            .filter(|s| s.config.as_ref().is_some_and(|c| c.id == config.id))
            .map(|s| s.id)
            .collect();
        let task = self.backend.call_trusted(cx, move |host, w| async move { stop_and_wait(&host, &w, &stale).await });
        cx.spawn(async move |this, cx| {
            let mut owned = None;
            let result = async {
                task.await?;
                let pending = this
                    .update(cx, |_, cx| run.update(cx, |r, cx| r.start_xcode_debug(config.clone(), cx)))
                    .map_err(|_| IdeError::cancelled())?;
                // Nothing comes when the question about a run that is still going was cancelled.
                let started = pending.id.await.map_err(|_| IdeError::cancelled())?;
                let id = started.map_err(IdeError::unavailable)?;
                owned = Some(id);
                let pid = match announced(pending.pid, pending.ended).await {
                    Ok(pid) => pid,
                    Err(exit) => {
                        owned = None;
                        if exit.stopped {
                            return Err(IdeError::cancelled());
                        }
                        if exit.code != Some(0) {
                            return Err(IdeError::unavailable(FAILED));
                        }
                        if config.kind == "xcode-test" {
                            return Err(IdeError::unavailable(NO_TESTS));
                        }
                        // On the Mac the run is only the build: the debugger launches what it left.
                        let config = pending.config;
                        return this
                            .update(cx, |d, cx| {
                                let files = d.breakpoints.read(cx).for_host();
                                d.show(cx);
                                d.backend.call_trusted(cx, move |host, w| async move {
                                    ops::debug::debug_replace_breakpoints(&host, &w, files).await?;
                                    let started = ops::debug::debug_start_xcode_mac(&host, &w, config).await?;
                                    let id = started.ok_or_else(|| IdeError::unavailable(FAILED))?;
                                    Ok(Started::Session(id, None, None))
                                })
                            })
                            .map_err(|_| IdeError::cancelled())?
                            .await;
                    }
                };
                let launch = attach(config.name.clone(), root, id, pid);
                this.update(cx, |d, cx| {
                    if !run.update(cx, |r, _| r.link_xcode(id, None)) {
                        return Err(IdeError::cancelled());
                    }
                    let files = d.breakpoints.read(cx).for_host();
                    d.show(cx);
                    Ok(d.backend.call_trusted(cx, move |host, w| async move {
                        ops::debug::debug_replace_breakpoints(&host, &w, files).await?;
                        Ok(Started::Session(ops::debug::debug_start(&host, &w, launch).await?, None, None))
                    }))
                })
                .map_err(|_| IdeError::cancelled())??
                .await
            }
            .await;
            this.update(cx, |d, cx| {
                if let Some(id) = owned {
                    match &result {
                        Ok(Started::Session(session, ..)) if !d.ended.contains(session) => {
                            if run.update(cx, |r, _| r.link_xcode(id, Some(*session))) {
                                let weak = run.downgrade();
                                d.session_mut(*session).stop_run = Some(Box::new(move |cx| {
                                    weak.update(cx, |r, cx| r.finish_xcode(id, cx)).ok();
                                }));
                            } else {
                                // Stop or close while LLDB was attaching.
                                d.stop_session(*session, cx);
                            }
                        }
                        _ => run.update(cx, |r, cx| r.finish_xcode(id, cx)),
                    }
                }
                match result {
                    // Stop during the build or the launch: there is nothing to report.
                    Err(e) if e.kind == ide_core::error::ErrorKind::Cancelled => {
                        d.starting = false;
                        if let Some(report) = d.report.take() {
                            report(Err(e.message), cx);
                        }
                        d.prune(cx);
                        cx.notify();
                    }
                    result => {
                        let result = result.map_err(|e| IdeError::new(e.kind, translated(&e.message)));
                        d.started(result, Some(config), cx)
                    }
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn xcode_attach_links_only_the_suspended_simulator_run() {
        let launch = attach("Counter".into(), "/tmp/Counter".into(), RunId(21), 80422);
        assert_eq!(launch.adapter, "lldb-dap");
        assert_eq!(launch.request, "attach");
        assert_eq!(launch.program, None);
        let args = ide_dap::launch_arguments(&launch).unwrap();
        assert_eq!(args["pid"], 80422);
        assert_eq!(args[ide_dap::RUN_LINK], json!(RunId(21)));
        assert_eq!(
            args["sourceMap"],
            json!([["/tmp", "/private/tmp"], ["/var", "/private/var"], ["/etc", "/private/etc"]])
        );
    }

    #[test]
    fn the_hosts_reasons_are_shown_in_russian() {
        crate::app::locale::set("ru");
        let shown = ide_run::xcode_mac::TEXTS.map(|t| (t, translated(&t.replace('{', "<").replace('}', ">"))));
        let failed = translated(FAILED);
        let refused = format!("{}{}no", ide_run::xcode_mac::NO_LLDB_DAP, ide_run::xcode_mac::DEBUGGER_SAID);
        let refused = translated(&refused);
        let other = translated("something else");
        crate::app::locale::set("en");
        for (english, russian) in shown {
            let names = english.split('{').skip(1).map(|rest| rest.split_once('}').unwrap().0);
            for name in names {
                assert!(russian.contains(&format!("<{name}>")), "{russian}");
            }
            assert!(russian.chars().any(|c| ('а'..='я').contains(&c)), "add this to data/ru.json: {english}");
        }
        assert_ne!(failed, FAILED);
        assert!(refused.contains("Отладчик сообщил: no"), "{refused}");
        assert_eq!(other, "something else");
    }

    #[test]
    fn a_run_ends_as_a_build_a_failure_or_a_stop() {
        let run = |exit: Option<Option<Exit>>, pid: Option<u32>| {
            let ((tx, rx), (exit_tx, exit_rx)) = (oneshot::channel(), oneshot::channel());
            let _kept = match pid {
                Some(pid) => tx.send(pid).map(|()| None).unwrap(),
                // The tab holds the sender as long as it is open.
                None => exit.is_some().then_some(tx),
            };
            exit.map(|e| exit_tx.send(e));
            futures::executor::block_on(announced(rx, exit_rx))
        };
        let (built, stopped) = (Exit { code: Some(0), stopped: false }, Exit { code: Some(130), stopped: true });
        assert_eq!(run(Some(Some(built)), None), Err(built));
        assert_eq!(run(Some(Some(stopped)), None), Err(stopped));
        assert_eq!(run(Some(None), None), Err(Exit { code: None, stopped: false }));
        assert_eq!(run(None, Some(7)), Ok(7));
        assert!(run(None, None).unwrap_err().stopped, "a closed tab");
    }
}
