//! Resuming, stepping, stopping and moving the program to another line.

use super::*;

impl Debugger {
    // --- control ----------------------------------------------------------------------------

    /// Lets the program go on with `call` once the debugger has every change of the breakpoints: one that was just
    /// removed must not stop it again.
    pub(super) fn go_on<Fut>(
        &self,
        call: impl FnOnce(Arc<ide_host::Host>, Arc<str>) -> Fut + Send + 'static,
        cx: &mut Context<Self>,
    ) where
        Fut: Future<Output = IdeResult<()>> + Send + 'static,
    {
        let (sent, all_sent) = futures::channel::oneshot::channel();
        self.breakpoints.update(cx, |b, cx| b.when_flushed(move |_, _| _ = sent.send(()), cx));
        cx.spawn(async move |this, cx| {
            all_sent.await.ok();
            this.update(cx, |this, cx| this.report(this.backend.call_trusted(cx, call), cx)).ok();
        })
        .detach();
    }

    pub(super) fn stopped(&self) -> Option<(DebugSessionId, i64)> {
        let s = self.current().filter(|s| !s.running && !self.streams.running(s.id))?;
        Some((s.id, s.thread?))
    }

    /// Whether the program is stopped and can go on: that of a core dump cannot.
    pub fn can_move(&self) -> bool {
        self.is_stopped() && !self.caps().core_dump
    }

    pub fn step(&mut self, kind: StepKind, cx: &mut Context<Self>) {
        if let Some((id, thread)) = self.stopped().filter(|_| self.can_move()) {
            self.go_on(move |host, _| async move { ops::debug::debug_step(&host, id, thread, kind).await }, cx);
        }
    }

    pub fn resume(&mut self, cx: &mut Context<Self>) {
        if let Some((id, thread)) = self.stopped().filter(|_| self.can_move()) {
            self.go_on(move |host, _| async move { ops::debug::debug_resume(&host, id, thread).await }, cx);
        }
    }

    pub fn pause(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.current().filter(|s| s.running) else { return };
        let (id, thread) = (s.id, s.thread);
        let task = self.backend.call_trusted(cx, move |host, _| async move {
            let thread = match thread {
                Some(t) => t,
                None => ops::debug::debug_threads(&host, id).await?.first().map_or(1, |t| t.id),
            };
            ops::debug::debug_pause(&host, id, thread).await
        });
        self.report(task, cx);
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.go_target.cancel();
        // The debugger is gone and only the process it stopped is left: this Stop is for that.
        if !self.is_live()
            && let Some(launch) = self.stopping_process(cx).cloned()
        {
            return launch.stop_again(cx);
        }
        let ids: Vec<DebugSessionId> = self.sessions.iter().map(|s| s.id).collect();
        for id in ids {
            self.stop_session(id, cx);
        }
    }

    pub(super) fn stop_session(&mut self, id: DebugSessionId, cx: &mut Context<Self>) {
        if let Some(s) = self.sessions.iter_mut().find(|s| s.id == id) {
            s.stop_asked = true;
        }
        let tests = self.sessions.iter_mut().find(|s| s.id == id).and_then(|s| s.stop_tests.take());
        if let Some(stop) = tests.and_then(|t| t.take()) {
            stop(cx);
        }
        if let Some(launch) = self.sessions.iter().find(|s| s.id == id).and_then(|s| s.launch.clone()) {
            launch.stop(cx);
        }
        // An adapter may never report `terminated` (kotlin-lsp's): a session the host no longer lists is over.
        let gone = self.backend.call(cx, move |host, w| async move {
            let stopped = ops::debug::debug_stop(&host, id).await;
            let listed = ops::debug::debug_sessions(&host, &w)?.iter().any(|s| s.id == id);
            match stopped {
                Err(e) if listed => Err(e),
                _ => Ok(!listed),
            }
        });
        // An adapter that never answers must not leave the window stuck: after a while the session is dropped here.
        let wait = self.backend.call(cx, |_, _| async {
            tokio::time::sleep(STOP_GRACE).await;
            Ok(())
        });
        cx.spawn(async move |this, cx| {
            match gone.await {
                Ok(true) => {
                    this.update(cx, |this, cx| {
                        this.end(id, cx);
                        cx.notify();
                    })
                    .ok();
                    return;
                }
                Ok(false) => {}
                Err(e) => {
                    this.update(cx, |this, cx| this.fail(e.message, cx)).ok();
                }
            }
            if wait.await.is_ok() {
                this.update(cx, |this, cx| {
                    if this.sessions.iter().any(|s| s.id == id) {
                        this.session_mut(id).say(
                            Kind::Err,
                            "The adapter did not confirm the stop; the program may still be running.\n",
                        );
                        this.end(id, cx);
                        cx.notify();
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    pub fn run_to_cursor(&mut self, cx: &mut Context<Self>) {
        self.run_to(false, cx)
    }

    pub(super) fn run_to(&mut self, force: bool, cx: &mut Context<Self>) {
        let (Some((id, thread)), Some((path, line))) =
            (self.stopped().filter(|_| self.can_move()), self.cursor_line(cx))
        else {
            return;
        };
        self.go_on(
            move |host, _| async move { ops::debug::debug_run_to(&host, id, thread, path, line, force).await },
            cx,
        );
    }

    /// Set Next Statement: the program continues from the caret's line, without running the code in between.
    pub fn set_next_statement(&mut self, cx: &mut Context<Self>) {
        let (Some((id, thread)), Some((path, line))) = (self.stopped(), self.cursor_line(cx)) else { return };
        if !self.caps().goto_targets {
            let text = crate::app::locale::text("The debugger of this program cannot set the next statement.");
            return self.tell(Level::Info, text.to_string(), cx);
        }
        // The adapter moves the thread's top frame and doesn't compare its file with the caret's. A thread that didn't
        // report the stop may be blocked in native code: it would take the jump later.
        let here = self.current().is_some_and(|s| {
            let reported = s.stopped.as_ref().is_some_and(|(t, ..)| *t == thread);
            let top = s.frames.first().and_then(|f| f.path.as_ref());
            reported && s.frame == 0 && top.is_some_and(|p| p.0 == path)
        });
        if !here {
            let text = crate::app::locale::text(
                "Select the thread that stopped and its top frame, and put the caret in the function shown there.",
            );
            return self.tell(Level::Info, text.to_string(), cx);
        }
        let task = self.backend.call_trusted(cx, move |host, _| async move {
            ops::debug::debug_set_next_statement(&host, id, thread, path, line).await
        });
        self.report(task, cx);
    }

    pub(super) fn reset_frame(&mut self, cx: &mut Context<Self>) {
        let Some(frame) = self.current().and_then(|s| s.frames.get(s.frame)).map(|f| f.id) else { return };
        let Some(id) = self.active.filter(|_| self.caps().restart_frame) else { return };
        let task = self
            .backend
            .call_trusted(cx, move |host, _| async move { ops::debug::debug_restart_frame(&host, id, frame).await });
        self.report(task, cx);
    }

    /// Smart Step Into: one call (or none) on the line steps straight in, several are picked from a menu.
    pub(super) fn smart_step_into(&mut self, cx: &mut Context<Self>) {
        let Some((id, thread)) = self.stopped() else { return };
        let frame = self.current().and_then(|s| s.frames.get(s.frame)).map(|f| f.id);
        let Some(frame) = frame.filter(|_| self.caps().step_in_targets) else { return self.step(StepKind::Into, cx) };
        let task = self
            .backend
            .call_trusted(cx, move |host, _| async move { ops::debug::debug_step_in_targets(&host, id, frame).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(list) if list.len() <= 1 => match list.first() {
                    Some(t) => this.step_in_target(id, thread, t.id, cx),
                    None => this.step(StepKind::Into, cx),
                },
                Ok(list) => {
                    let at = this.menu.as_ref().map_or_else(Point::default, |m| m.0);
                    this.menu = Some((at, DbgMenu::Targets(list)));
                    cx.notify();
                }
                Err(e) => this.fail(e.message, cx),
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn step_in_target(&mut self, id: DebugSessionId, thread: i64, target: i64, cx: &mut Context<Self>) {
        self.go_on(move |host, _| async move { ops::debug::debug_step_in_target(&host, id, thread, target).await }, cx);
    }
}
