//! The process of a run: starting it, its output on the way to the console and the test tree, its end, and stopping it.

use super::*;

/// Rerun Failed derives fresh filters from the original command each time. The plain Rerun button
/// repeats the filtered command(s), including a separate rustdoc invocation when necessary.
pub(super) struct CargoRerun {
    pub(super) original: RunConfig,
    pub(super) doctests: Option<RunConfig>,
}

impl Run {
    pub(super) fn launch_on(&mut self, config: RunConfig, mut job: Job, cx: &mut Context<Self>) {
        if let Some(state) = &job.automatic
            && self.scheduled_tab(state).is_none_or(|i| self.tabs[i].exit.is_none())
        {
            return job.finish(self, false, cx);
        }
        if let Some(OutputWatch::Delve(w)) = &job.watch
            && w.cancelled()
        {
            return job.finish(self, false, cx);
        }
        let root = self.workspace.read_with(cx, |w, _| w.project().map(|p| p.root.clone())).ok().flatten();
        let config = testtree::with_report(config, root.as_deref());
        let config = sanitizers::with_defaults(testtree::with_reporting(config));
        let mut launch = config.clone();
        let xcresult = match xcresult::Bundle::prepare(&mut launch) {
            Ok(bundle) => bundle,
            Err(e) => {
                let message = format!("Cannot prepare the Xcode test results folder. {e}");
                self.tell(message.clone(), cx);
                return job.fail(self, message, cx);
            }
        };
        let pty = config.kind != "flutter" && config.extras.emulate_terminal;
        let id = Rc::new(Cell::new(None::<RunId>));
        let (sink, feed) = pipe();
        let cwd = config.cwd.clone().map(|p| p.0);
        let view = self.output_view(id.clone(), feed, pty, cwd, cx);
        self.serial += 1;
        let serial = self.serial;
        if let Some(owner) = job.android_serial {
            owner.set(Some(serial));
        }
        if let Some(done) = job.done {
            self.after.push((serial, done));
        }
        if let Some(started) = job.started.take() {
            self.reporting.push((serial, started));
        }
        let tests = testtree::recognised(&config).then(|| {
            // The paths of the results are relative to the folder the run works in.
            let cwd = testtree::run_dir(config.cwd.as_deref(), root.as_deref());
            let (feed, wake) = testtree::Shared::in_dir(&config, cwd.as_deref());
            let rerun_of = job.cargo_rerun.as_ref().map_or(&config, |r| &r.original).clone();
            let (of, data) = (rerun_of.clone(), self.backend.dirs.data.clone());
            let panel = cx.new(|cx| TestPanel::new(feed.clone(), wake, of, data, cx));
            let sub = cx.subscribe(&panel, move |this, panel, event: &TestEvt, cx| match event {
                TestEvt::Selected => cx.notify(),
                TestEvt::Jump { target, focus } => {
                    let link = Link::File { start: 0, end: 0, target: target.clone() };
                    open_link_with(link, *focus, &this.workspace, this.window.get(), &this.backend, cwd.clone(), cx);
                }
                TestEvt::JumpJvm { class, test, focus } => {
                    open_jvm_test(class, test.clone(), *focus, &this.workspace, this.window.get(), &this.backend, cx)
                }
                TestEvt::Launch(how, tests) => {
                    let runs = testtree::rerun_failed_runs(&rerun_of, tests, &panel.read(cx).kotest());
                    this.launch_tests(*how, runs, cx);
                }
                TestEvt::ShowDiff { name, comparison } => {
                    show_values(&this.workspace, this.window.get(), name, comparison.clone(), cx)
                }
                TestEvt::Failed(why) => this.tell(why.clone(), cx),
                TestEvt::UpdateSnapshots => match panel.read(cx).snapshot_runs(&rerun_of) {
                    Ok(runs) => this.start_in_turn(runs, 1, true, cx),
                    Err(why) => this.tell(why, cx),
                },
                TestEvt::RerunFailed => {
                    let (failed, kotest) = (panel.read(cx).failed(), panel.read(cx).kotest());
                    let runs = testtree::rerun_failed_runs(&rerun_of, &failed, &kotest);
                    if !runs.is_empty() {
                        let nextest = crate::exec::targets::nextest(&this.backend.host, &this.backend.window);
                        let mut runs =
                            runs.into_iter().map(|c| crate::exec::targets::with_rust_test_runner(c, nextest));
                        if testtree::framework_of(&rerun_of) == Some(testtree::Framework::Cargo) {
                            let Some(first) = runs.next() else { return };
                            let rerun = CargoRerun { original: rerun_of.clone(), doctests: runs.next() };
                            this.start_job(first, Job { cargo_rerun: Some(Rc::new(rerun)), ..Job::default() }, cx);
                        } else {
                            this.start_in_turn(runs.collect(), 1, false, cx);
                        }
                    }
                }
            });
            (feed, panel, sub)
        });
        let run_dir = config.cwd.clone().map(|p| match &root {
            Some(root) => ide_core::host_path::join(root, &p.0),
            None => p.0,
        });
        let (san_feed, wake, woken) = sanitizers::feed(root, run_dir.clone());
        let san_panel = cx.new(|cx| SanitizerPanel::new(san_feed.clone(), woken, cx));
        let san_sub = cx.subscribe(&san_panel, move |this, _, event: &SanitizerEvent, cx| match event {
            SanitizerEvent::Changed => cx.notify(),
            SanitizerEvent::Jump(target) => {
                let link = Link::File { start: 0, end: 0, target: target.clone() };
                open_link(link, &this.workspace, this.window.get(), &this.backend, run_dir.clone(), cx);
            }
        });
        let san = sanitizers::watches(&config).then(|| (san_feed.clone(), wake));
        let doctest_output = job.cargo_rerun.as_ref().and_then(|r| r.doctests.as_ref()).map(|_| sink.clone());
        let mut tab = RunTab {
            automatic: None,
            xcode_session: None,
            xcresult,
            flutter: (config.kind == "flutter").then(Default::default),
            device: self.device_of(&config),
            view,
            id,
            config,
            serial,
            exit: None,
            stopping: false,
            stops: 0,
            started: std::time::SystemTime::now(),
            tests,
            cargo_rerun: job.cargo_rerun,
            rundir: job.rundir,
            doctest_output,
            output: Default::default(),
            first_failure: None,
            sanitizers: (san_feed, san_panel, san_sub),
            show_sanitizers: false,
            console: Console::default(),
            unity: None,
        };
        // A finished run of the same configuration is replaced; a running one is left alone.
        let mut config = launch;
        let reuse = match &job.automatic {
            Some(state) => self.scheduled_tab(state),
            None => self.tabs.iter().position(|t| t.exit.is_some() && t.is_instance(&config, tab.device.as_deref())),
        };
        let keep_active = job.quiet && !self.tabs.is_empty();
        let index = match reuse {
            Some(i) => {
                if self.tabs[i].config.args == tab.config.args {
                    tab.automatic = self.tabs[i].automatic.take();
                }
                self.tabs[i] = tab;
                i
            }
            None => {
                self.tabs.push(tab);
                self.tabs.len() - 1
            }
        };
        if !keep_active {
            self.active = index;
        }
        if let Some(pending) = job.console.take() {
            let mut pending = pending.borrow_mut();
            let console = &mut self.tabs[index].console;
            (console.queue, console.paste) = (std::mem::take(&mut pending.queue), pending.paste);
            drop(pending);
            self.wait_for_console(index, cx);
        }
        if unity::is_unity(&config) {
            return self.start_unity(index, &config, sink, cx);
        }
        crate::lang::mobile::flutter::prepare(&mut config, self.flutter_device());
        self.ios.apply(&mut config);
        if let Some(device) = &job.device {
            devices::on_device(&mut config, device, false);
        }
        if job.update_snapshots {
            config.args.push("-u".into());
        }
        // Only what is launched is the debug run; the tab keeps the configuration as it is.
        if let Some(OutputWatch::Delve(w)) = &job.watch {
            config = testtree::with_reporting(w.launch().clone());
        }
        if matches!(job.watch, Some(OutputWatch::Dotnet(..))) {
            let root = self.key.as_ref().map(|k| k.0.clone()).unwrap_or_default();
            let dir = config.cwd.as_ref().map_or(root.clone(), |d| root.join(&d.0));
            config = crate::lang::dotnet::dotnettests::debug_launch(config, Some(&dir));
        }
        if matches!(job.watch, Some(OutputWatch::Xcode(_))) {
            config.extras.params.insert(ide_run::xcode::WAIT_FOR_DEBUGGER_PARAM.into(), "true".into());
        }
        self.start_process(index, config, sink, san, job.watch, cx);
    }

    /// The connection to the project's machine is back: its running processes write to their tabs again.
    /// None runs on a restarted server, where their ids may name others.
    pub fn reconnected(&mut self, restarted: bool, cx: &mut Context<Self>) {
        if restarted {
            let open: Vec<_> = self.tabs.iter().filter(|t| t.exit.is_none()).filter_map(|t| t.id.get()).collect();
            return open.into_iter().for_each(|run| self.exited(run, None, cx));
        }
        for tab in self.tabs.iter().filter(|t| t.exit.is_none()) {
            let (Some(run), Some(output)) = (tab.id.get(), tab.output.lock().clone()) else { continue };
            // Test results and reports were built from the output so far, which must not count twice.
            let replay = tab.tests.is_none();
            let (live, view) = (output.clone(), tab.view.clone());
            let task = self.backend.call(cx, move |host, w| async move {
                ops::run::run_attach(&host, &w, run, Channel::new(move |chunk| live(chunk))).await
            });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                this.update(cx, |this, cx| {
                    let running = match result {
                        Ok(attached) => {
                            if replay {
                                view.update(cx, |v, cx| v.reset(cx));
                                crate::terminal::term::replayed(attached.buffered)
                                    .into_iter()
                                    .for_each(|chunk| output(chunk));
                            }
                            attached.info.running
                        }
                        Err(_) => false,
                    };
                    if !running && this.tabs.iter().any(|t| t.id.get() == Some(run) && t.exit.is_none()) {
                        this.exited(run, None, cx);
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    fn start_process(
        &self,
        index: usize,
        config: RunConfig,
        sink: Sink,
        san: Option<(sanitizers::Feed, sanitizers::Wake)>,
        watch: Option<OutputWatch>,
        cx: &mut Context<Self>,
    ) {
        let tab = &self.tabs[index];
        let (serial, id, view) = (tab.serial, tab.id.clone(), tab.view.clone());
        let feed = tab.tests.as_ref().map(|t| t.0.clone());
        let pty = config.extras.emulate_terminal;
        let output = sink.clone();
        let slot = tab.output.clone();
        let flutter = tab.flutter.clone();
        let mut watch = watch;
        let xcode_start = match &mut watch {
            Some(OutputWatch::Xcode(w)) => w.started.take(),
            _ => None,
        };
        let watch = watch.map(parking_lot::Mutex::new);
        let py_records = crate::lang::py::python::reports_records(&config)
            .then(|| parking_lot::Mutex::new(crate::lang::py::python::RecordFilter::default()));
        // The records of the Ruby test reporter go to the test tree only.
        let records = (feed.is_some() && testtree::framework_of(&config) == Some(testtree::Framework::Ruby))
            .then(|| parking_lot::Mutex::new(testtree::RecordFilter::default()));
        // Swift Testing's event stream shares stdout with the readable output; the console shows only the latter.
        let swift = (testtree::framework_of(&config) == Some(testtree::Framework::Swift))
            .then(|| parking_lot::Mutex::new(crate::lang::native::swifttest::ConsoleFilter::default()));
        // The JSON of Dart's reporter as readable lines.
        let dart = crate::lang::mobile::flutter::darttests::reports(&config)
            .then(|| parking_lot::Mutex::new(crate::lang::mobile::flutter::darttests::Console::default()));
        // The records of the IDE's JS test reporter are the test tree's, not the console's.
        let js_records = testtree::records_runner(&config)
            .map(|_| JsRecordFilter::default())
            .or_else(|| testtree::js_report(&config).map(JsRecordFilter::with_mark))
            .or_else(|| {
                // Both print the messages of TeamCity.
                let messages = match testtree::framework_of(&config) {
                    Some(testtree::Framework::Php) => true,
                    Some(testtree::Framework::Cypress) => crate::lang::web::cypress::reports(&config),
                    _ => false,
                };
                messages.then(|| JsRecordFilter::with_mark(crate::lang::php::phptests::MARK))
            })
            .map(parking_lot::Mutex::new);
        let started = self.backend.call_trusted(cx, move |host, w| async move {
            #[cfg(windows)]
            let (config, stream) = {
                let mut config = config;
                let file = crate::lang::native::swifttest::EventFile::prepare(&mut config, || {
                    feed.is_some() && crate::lang::native::swifttest::stream_supported()
                })?;
                (config, file.map(|f| parking_lot::Mutex::new(Some(f))))
            };
            let take = std::sync::Arc::new(move |mut chunk: OutputChunk| {
                // The host sends its final system line after both streams drain and before RunExited.
                #[cfg(windows)]
                if let (Some(stream), Some(feed)) = (&stream, &feed) {
                    let done = matches!(&chunk, OutputChunk::System { text } if text.starts_with('\n'));
                    let mut current = stream.lock();
                    if let Some(file) = current.as_mut() {
                        let result = file.drain(|line| feed.lock().push_record(line));
                        if done {
                            if let Err(err) = result
                                && err.kind() != std::io::ErrorKind::NotFound
                            {
                                tracing::warn!("reading the Swift test stream: {err}");
                            }
                            current.take();
                        }
                    }
                }
                if let (Some(feed), OutputChunk::Stdout { text } | OutputChunk::Stderr { text }) = (&feed, &chunk) {
                    let stderr = matches!(chunk, OutputChunk::Stderr { .. });
                    feed.lock().push_from(stderr, text);
                }
                if let Some(machine) = &flutter {
                    match &mut chunk {
                        OutputChunk::Stdout { text } => {
                            *text = machine.lock().push(text);
                            if text.is_empty() {
                                return;
                            }
                        }
                        OutputChunk::System { .. } => {
                            let rest = machine.lock().finish();
                            if !rest.is_empty() {
                                output.send(render_chunk(OutputChunk::Stdout { text: rest }, pty));
                            }
                        }
                        _ => {}
                    }
                }
                // The sanitizers write to stderr; a terminal merges the streams.
                let report_text = match &chunk {
                    OutputChunk::Stderr { text } => Some(text),
                    OutputChunk::Stdout { text } if pty => Some(text),
                    _ => None,
                };
                if let (Some((reports, wake)), Some(text)) = (&san, report_text)
                    && reports.lock().unwrap_or_else(PoisonError::into_inner).push(text)
                {
                    wake.wake();
                }
                if let (Some(records), OutputChunk::Stdout { text }) = (&records, &mut chunk) {
                    *text = records.lock().filter(text);
                    if text.is_empty() {
                        return;
                    }
                }
                // The host sends the final system message after draining both streams.
                if let (Some(records), OutputChunk::System { .. }) = (&records, &chunk) {
                    let rest = records.lock().flush();
                    if !rest.is_empty() {
                        output.send(render_chunk(OutputChunk::Stdout { text: rest }, pty));
                    }
                }
                if let Some(console) = &dart {
                    match &mut chunk {
                        OutputChunk::Stdout { text } => {
                            *text = console.lock().filter(text);
                            if text.is_empty() {
                                return;
                            }
                        }
                        OutputChunk::System { .. } => {
                            let rest = console.lock().flush();
                            if !rest.is_empty() {
                                output.send(render_chunk(OutputChunk::Stdout { text: rest }, pty));
                            }
                        }
                        _ => {}
                    }
                }
                if let (Some(records), OutputChunk::Stdout { text }) = (&js_records, &mut chunk) {
                    *text = records.lock().filter(text);
                    if text.is_empty() {
                        return;
                    }
                }
                if let Some(watch) = &watch {
                    match &mut *watch.lock() {
                        OutputWatch::Jvm(tx, ports) => {
                            if let OutputChunk::Stdout { text } | OutputChunk::Stderr { text } = &chunk {
                                ports.push(text).into_iter().for_each(|p| tx.unbounded_send(p).unwrap_or_default());
                            }
                        }
                        OutputWatch::Dotnet(tx, hosts) => {
                            if let OutputChunk::Stdout { text } = &chunk {
                                hosts.push(text).into_iter().for_each(|p| tx.unbounded_send(p).unwrap_or_default());
                            }
                        }
                        OutputWatch::Xcode(w) => w.push(&chunk),
                        OutputWatch::Delve(w) => w.push(&chunk),
                    }
                }
                let chunk = match (&py_records, &swift, chunk) {
                    (Some(f), _, OutputChunk::Stdout { text }) => OutputChunk::Stdout { text: f.lock().filter(&text) },
                    (_, Some(filter), OutputChunk::Stdout { text }) => {
                        OutputChunk::Stdout { text: filter.lock().filter(&text) }
                    }
                    (_, Some(filter), OutputChunk::System { text }) => {
                        let rest = filter.lock().flush();
                        if !rest.is_empty() {
                            output.send(render_chunk(OutputChunk::Stdout { text: rest + "\n" }, pty));
                        }
                        OutputChunk::System { text }
                    }
                    (_, _, chunk) => chunk,
                };
                output.send(render_chunk(chunk, pty))
            });
            *slot.lock() = Some(take.clone());
            let channel = Channel::new(move |chunk| take(chunk));
            let config = crate::lang::py::python::with_project_interpreter(&host, &w, config).await;
            let config = crate::lang::jvm::jvmagent::with_run_token(&host, &w, config).await;
            ops::run::run_start(&host, &w, config, channel, None).await
        });
        cx.spawn(async move |this, cx| {
            let result = started.await;
            this.update(cx, |this, cx| match result {
                Ok(info) => {
                    id.set(Some(info.id));
                    if let Some(tx) = xcode_start {
                        tx.send(Ok(info.id)).ok();
                    }
                    if let Some(at) = this.reporting.iter().position(|(s, _)| *s == serial) {
                        let (_, started) = this.reporting.remove(at);
                        started(this, Ok(()), cx);
                    }
                    // Stop was asked while it started: as many stops as were asked (a second one kills), so the
                    // configured graceful shutdown gets its time. A closed tab shows nothing more: it is killed.
                    let stops = match this.tabs.iter().find(|t| t.serial == serial) {
                        None => 2,
                        Some(t) if t.stopping => t.stops.clamp(1, 2),
                        Some(_) => 0,
                    };
                    for _ in 0..stops {
                        this.send_stop(info.id, cx);
                    }
                    if let Some(i) = this.early.iter().position(|(run, _)| *run == info.id) {
                        let (run, code) = this.early.remove(i);
                        this.exited(run, code, cx);
                    }
                    if info.pty {
                        view.update(cx, |v, cx| v.tell_size(cx));
                    }
                    cx.notify();
                }
                Err(e) => {
                    let message = crate::debugger::debug::xcode_reason(&e.message);
                    if let Some(tx) = xcode_start {
                        tx.send(Err(e.message.clone())).ok();
                    }
                    sink.try_send(format!("\x1b[31m{message}\x1b[0m\r\n"));
                    let mut dropped = Console::default();
                    if let Some(tab) = this.tabs.iter_mut().find(|t| t.serial == serial) {
                        tab.exit = Some(None);
                        dropped = std::mem::take(&mut tab.console);
                        tab.rundir.take();
                        tab.xcresult.take();
                        if let Some((feed, ..)) = &tab.tests {
                            feed.lock().finish(None);
                        }
                    }
                    this.tell(format!("Cannot run: {message}"), cx);
                    Self::tell_dropped(&this.workspace, dropped, cx);
                    if let Some(at) = this.reporting.iter().position(|(s, _)| *s == serial) {
                        let (_, started) = this.reporting.remove(at);
                        started(this, Err(e.message.clone()), cx);
                    }
                    for at in (0..this.after.len()).rev() {
                        if this.after[at].0 == serial {
                            let (_, done) = this.after.remove(at);
                            done(this, false, cx);
                        }
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn output_view(
        &self,
        id: Rc<Cell<Option<RunId>>>,
        feed: Feed,
        pty: bool,
        cwd: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) -> Entity<TermView> {
        let backend = self.backend.clone();
        let (workspace, link_backend, handle) = (self.workspace.clone(), self.backend.clone(), self.window.clone());
        let resize_id = id.clone();
        cx.new(|cx| {
            // Apart from the input, which a program may not read: the last size has to arrive last.
            let sizes =
                Serial::latest(backend.clone(), cx, |host, w, (id, cols, rows): (RunId, u16, u16)| async move {
                    host.require_trust(&w)?;
                    ops::run::run_resize(&host, id, cols, rows)
                });
            let input = Serial::new(backend, cx, |host, w, (id, text): (RunId, String)| async move {
                host.require_trust(&w)?;
                ops::run::run_stdin(&host, id, text)
            });
            let mut view = TermView::new(
                Box::new(move |text, _| {
                    if let Some(id) = id.get() {
                        input.push((id, text));
                    }
                }),
                Box::new(move |cols, rows, _| {
                    if let Some(id) = resize_id.get().filter(|_| pty) {
                        sizes.push((id, cols, rows));
                    }
                }),
                !pty,
                cx,
            );
            view.attach(feed, cx);
            view.plugin_rules = Some(link_backend.window.clone());
            let classes = link_backend.clone();
            view.look_up_classes(Rc::new(move |found, cx| crate::exec::loggerlinks::known(found, &classes, cx)));
            view.on_link(Rc::new(move |link, cx| {
                open_link(link, &workspace, handle.get(), &link_backend, cwd.clone(), cx)
            }));
            view
        })
    }

    pub(super) fn exited(&mut self, run: RunId, code: Option<i32>, cx: &mut Context<Self>) {
        let Some(index) = self.tabs.iter().position(|t| t.id.get() == Some(run)) else {
            self.early.push((run, code));
            return;
        };
        let tab = &mut self.tabs[index];
        // Rustdoc cannot share --exact with libtest. Keep the tab live across the two processes,
        // including its input/resize callbacks, and never start the second after a stop.
        if let Some(sink) = tab.doctest_output.take()
            && !tab.stopping
            && let Some(exit) = code
            && let Some(docs) = tab.cargo_rerun.as_ref().and_then(|r| r.doctests.clone())
        {
            if let Some((feed, ..)) = &tab.tests {
                feed.lock().continue_cargo(exit);
            }
            tab.first_failure = (exit != 0).then_some(exit);
            tab.id.set(None);
            self.serial += 1;
            tab.serial = self.serial;
            let docs = crate::exec::targets::with_project_cargo_options(docs, &self.backend.host, &self.backend.window);
            return self.start_process(index, docs, sink, None, None, cx);
        }
        let combined = if code == Some(0) { tab.first_failure.or(code) } else { code };
        tab.exit = Some(combined);
        let dropped = std::mem::take(&mut tab.console);
        Self::tell_dropped(&self.workspace, dropped, cx);
        tab.rundir.take();
        if !cmake::configure_configs(std::slice::from_ref(&tab.config)).is_empty() {
            self.configure_ended = Some(std::time::Instant::now());
        }
        if tab.sanitizers.0.lock().unwrap_or_else(PoisonError::into_inner).finish() {
            cx.notify();
        }
        if let Some(xml) = crate::lang::native::valgrind::xml_of(&tab.config) {
            let root = self.key.as_ref().map(|k| k.0.clone());
            let found =
                std::fs::read_to_string(&xml).map(|x| crate::lang::native::valgrind::parse(&x, root.as_deref()));
            std::fs::remove_file(&xml).ok();
            if let Some(found) = found.ok().filter(|f| !f.is_empty()) {
                tab.sanitizers.0.lock().unwrap_or_else(PoisonError::into_inner).reports.extend(found);
                tab.show_sanitizers = true;
                tab.sanitizers.1.update(cx, |_, cx| {
                    cx.emit(SanitizerEvent::Changed);
                    cx.notify();
                });
            }
        }
        if let Some((feed, ..)) = &tab.tests {
            if let Some(bundle) = tab.xcresult.take() {
                let feed = feed.clone();
                let task = self.backend.call_trusted(cx, move |host, w| async move { bundle.read(&host, &w).await });
                cx.spawn(async move |this, cx| {
                    match task.await {
                        Ok(events) => feed.lock().results.apply(events),
                        Err(e) => {
                            this.update(cx, |r, cx| r.tell(e.message, cx)).ok();
                        }
                    }
                    feed.lock().finish(code);
                })
                .detach();
            } else {
                feed.lock().finish(code);
            }
            if crate::lang::dotnet::dotnettests::is_test_run(&tab.config) {
                cx.emit(TestsEnded { config: tab.config.clone(), feed: feed.clone() });
            }
            let cwd = tab.config.cwd.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            let modules = testtree::gradle_test_modules(&tab.config, &cwd);
            let since_ms =
                tab.started.duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64 - 2000.0);
            if !modules.is_empty() {
                let feed = feed.clone();
                let task = self.backend.call_trusted(cx, move |host, w| async move {
                    let mut cases = Vec::new();
                    for module in modules {
                        cases.extend(ops::run::run_test_reports(&host, &w, Some(module.into()), since_ms, None).await?);
                    }
                    Ok(cases)
                });
                cx.spawn(async move |_, _| {
                    if let Ok(cases) = task.await {
                        feed.lock().add_reports(cases);
                    }
                })
                .detach();
            }
        }
        let automatic = tab.automatic.clone();
        let (id, serial, stopped) = (tab.config.id.clone(), tab.serial, tab.stopping);
        // A configure (or a CMake build that configured) changes the targets.
        if tab.config.kind == "cmake" {
            self.schedule_reload(cx);
        }
        if let Some(at) = self.restarting.iter().position(|(c, _)| c.id == id && !self.runs_here(c)) {
            let (config, job) = self.restarting.remove(at);
            self.launch(config, job, cx);
        }
        for at in (0..self.after.len()).rev() {
            if self.after[at].0 == serial {
                let (_, done) = self.after.remove(at);
                self.last_exit = Some(Exit { code: combined, stopped });
                done(self, combined == Some(0), cx);
                self.last_exit = None;
            }
        }
        // A stop also drops the rerun a save queued while the test ran.
        match automatic {
            Some(state) if stopped => state.cancel(),
            Some(state) => self.auto_run(&state, cx),
            None => {}
        }
        cx.emit(());
        cx.notify();
    }

    /// A process still starting is stopped once the host gives its id. A first Stop of `flutter run --machine` asks
    /// it to stop the app on the device, and signals it only if it is still running [`FLUTTER_STOP_GRACE`] later.
    pub fn stop(&mut self, tab: usize, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get_mut(tab).filter(|t| t.exit.is_none()) else { return };
        let dropped = std::mem::take(&mut t.console);
        let first = !t.stopping;
        // evcxr answers the interrupt by ending only its evaluation process, which loses the values: its first Stop kills.
        let kills = first && t.config.id == crate::lang::rust::evcxr::CONFIG_ID;
        t.stopping = true;
        if self.stop_unity(tab, cx) {
            return cx.notify();
        }
        let t = &mut self.tabs[tab];
        match t.id.get() {
            Some(id) => match t.flutter.as_ref().filter(|_| first).and_then(|m| m.lock().stop()) {
                Some(request) => self.stop_flutter(id, request, cx),
                None if cfg!(windows)
                    && first
                    && let Some(dir) = crate::exec::profiler::recording_dir(&t.config) =>
                {
                    self.stop_recorded(id, dir, cx)
                }
                None => {
                    self.send_stop(id, cx);
                    if kills {
                        self.send_stop(id, cx);
                    }
                }
            },
            None => t.stops = t.stops.saturating_add(1),
        }
        Self::tell_dropped(&self.workspace, dropped, cx);
        cx.notify();
    }

    /// Stop on Windows ends the process tree before a JVM writes its flight recording: it writes it into `dir` first.
    fn stop_recorded(&mut self, id: RunId, dir: PathBuf, cx: &mut Context<Self>) {
        let dumped = cx.background_spawn(async move { crate::exec::profiler::dump_recordings(&dir) });
        cx.spawn(async move |this, cx| {
            dumped.await;
            this.update(cx, |this, cx| this.send_stop(id, cx)).ok();
        })
        .detach();
    }

    fn stop_flutter(&mut self, id: RunId, request: String, cx: &mut Context<Self>) {
        self.backend.call_trusted(cx, move |host, _| async move { ops::run::run_stdin(&host, id, request) }).detach();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FLUTTER_STOP_GRACE).await;
            this.update(cx, |this, cx| {
                if this.tabs.iter().find(|t| t.id.get() == Some(id)).is_none_or(|t| t.exit.is_none()) {
                    this.send_stop(id, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn send_stop(&self, id: RunId, cx: &mut Context<Self>) {
        let session = self.tabs.iter().find(|t| t.id.get() == Some(id)).and_then(|t| t.xcode_session);
        self.backend
            .call(cx, move |host, w| async move {
                // A suspended simulator app cannot handle the run's interrupt until LLDB disconnects.
                if let Some(session) = session {
                    ops::debug::debug_stop(&host, session).await.ok();
                }
                ops::run::run_stop(&host, &w, id)
            })
            .detach();
    }

    pub fn stop_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(i) = self.stop_target() {
            self.stop(i, cx);
        }
    }

    /// The tab Stop ends: the selected configuration's, else the active one while it runs (CMake Install starts a
    /// configuration other than the selected one).
    pub fn stop_target(&self) -> Option<usize> {
        let running = |t: &RunTab| t.exit.is_none();
        let selected = self.selected.as_ref();
        self.tabs
            .iter()
            .rposition(|t| Some(&t.config.id) == selected && running(t))
            .or_else(|| self.tabs.get(self.active).filter(|t| running(t)).map(|_| self.active))
    }

    pub fn close_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        self.stop(index, cx);
        // A console (IRB, a Rails console) answers the interrupt with a new prompt: closing its tab kills it. One
        // still starting is killed once it has an id, as its tab is gone.
        let tab = &self.tabs[index];
        if tab.config.extras.emulate_terminal
            && tab.exit.is_none()
            && let Some(id) = tab.id.get()
        {
            self.send_stop(id, cx);
        }
        let closed = self.tabs.remove(index);
        if let Some(name) = closed.config.extras.params.get(ide_host::mcp::AGENT_PARAM).cloned() {
            self.backend
                .call_trusted(cx, move |host, w| async move {
                    ide_host::mcp::service::mcp_agent_run_closed(&host, &w, name)
                })
                .detach();
        }
        if index < self.active {
            self.active -= 1;
        }
        self.active = self.active.min(self.tabs.len().saturating_sub(1));
        cx.emit(());
        cx.notify();
    }
}

/// Plain output has no line discipline, so its newlines become CR LF; stderr and system lines are colored.
pub(super) fn render_chunk(chunk: OutputChunk, pty: bool) -> String {
    let lines = |text: String| if pty { text } else { text.replace("\r\n", "\n").replace('\n', "\r\n") };
    match chunk {
        OutputChunk::Stdout { text } => lines(text),
        OutputChunk::Stderr { text } => format!("\x1b[31m{}\x1b[0m", lines(text)),
        OutputChunk::System { text } => {
            let text = lines(text);
            let end = if text.ends_with('\n') { "" } else { "\r\n" };
            format!("\x1b[2m{text}\x1b[0m{end}")
        }
    }
}
