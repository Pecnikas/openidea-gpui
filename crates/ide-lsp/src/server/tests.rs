use super::*;

#[tokio::test]
async fn retirement_events_preserve_successor_diagnostics_on_the_same_path() {
    for stopping in [false, true] {
        let s = Arc::new(server());
        let path = PathBuf::from("/p/a.vue");
        let generation = s.begin_start().unwrap();
        s.set_diagnostics(path.clone(), vec![lsp::Diagnostic::default()]);
        s.progress.lock().insert(
            "old".into(),
            Progress {
                task: TaskId::next(),
                title: "Old work".into(),
                message: None,
                cancel: None,
                last: tokio::time::Instant::now(),
                fraction: None,
                stalled: false,
            },
        );
        let seen = Arc::new(Mutex::new(Vec::new()));
        let manager = Arc::new(Mutex::new(std::sync::Weak::<crate::LspManager>::new()));
        let sink: SharedSink = {
            let (s, path, seen, manager) = (s.clone(), path.clone(), seen.clone(), manager.clone());
            Arc::new(move |event: IdeEvent| match event {
                IdeEvent::Diagnostics { items, .. } => seen.lock().push(items.len()),
                IdeEvent::Task { done: true, .. } => {
                    s.begin_start().unwrap();
                    let shown = s.set_diagnostics(path.clone(), vec![lsp::Diagnostic::default()]);
                    let mgr = manager.lock().upgrade().unwrap();
                    mgr.emit_diagnostics(&s, path.clone(), shown, crate::protocol::text::Encoding::Utf16);
                }
                _ => {}
            })
        };
        let mgr = crate::LspManager::new(
            PathBuf::from("/p"),
            Arc::new(ide_language::LanguageRegistry::from_configs(vec![])),
            sink.clone(),
        );
        *manager.lock() = Arc::downgrade(&mgr);
        if stopping {
            s.state.lock().conn = Conn::Stopping;
            s.end_stop(generation, &sink);
        } else {
            assert!(s.on_closed(generation, &sink, None).is_some());
        }
        assert_eq!(s.diagnostics_for(&path).len(), 1);
        assert_eq!(*seen.lock(), vec![0, 1], "the UI must retain the replacement's diagnostics");
    }
}

fn server() -> Server {
    let cfg: LanguageServerConfig = toml::from_str("name = \"s\"\ncommand = \"s\"").unwrap();
    Server::new(cfg, PathBuf::from("/p"), LanguageId::new("vue"))
}

#[tokio::test(start_paused = true)]
async fn a_progress_task_turns_silent_once_its_reports_stop() {
    let stale = Duration::from_secs(180);
    let mut p = Progress {
        task: TaskId::next(),
        title: "Importing Maven project(s)".into(),
        message: Some("https://maven.example/".into()),
        cancel: None,
        last: tokio::time::Instant::now(),
        fraction: Some(0.44),
        stalled: false,
    };
    assert!(!p.silent(stale));
    tokio::time::advance(stale).await;
    assert!(p.silent(stale), "no report for the whole window");
    // A report puts the task back to work, whatever it was doing.
    p.last = tokio::time::Instant::now();
    p.stalled = true;
    assert!(!p.silent(stale));
    p.stalled = false;
    assert!(!p.silent(stale));
}

#[test]
fn a_stalled_progress_task_does_not_keep_the_server_busy() {
    let s = server();
    s.progress.lock().insert(
        "p".into(),
        Progress {
            task: TaskId::next(),
            title: "Importing Maven project(s)".into(),
            message: None,
            cancel: None,
            last: tokio::time::Instant::now(),
            fraction: None,
            stalled: true,
        },
    );
    assert!(!s.is_busy(), "a stuck task must not hold wait_indexed or ReferencesIncomplete::Indexing");
    s.progress.lock().get_mut("p").unwrap().stalled = false;
    assert!(s.is_busy(), "a reporting task keeps the server busy");
}

#[test]
fn only_time_spent_ready_counts_as_uptime() {
    let sink: SharedSink = Arc::new(|_: IdeEvent| {});
    let s = server();
    for n in 1..=MAX_RESTARTS + 1 {
        // Never ready: crashes after a slow start count however long the start took.
        let generation = s.begin_start().unwrap();
        assert!(s.started.lock().is_none());
        s.set_start_error(generation, "it did not answer initialize within 300 s".into());
        let delay = s.on_closed(generation, &sink, None).unwrap();
        assert_eq!(delay.is_some(), n <= MAX_RESTARTS, "crash {n}");
        let message = s.status_message().unwrap();
        assert!(message.starts_with(&format!("{} failed to start: it did not answer initialize", s.name)), "{message}");
        s.state.lock().conn = Conn::Idle;
    }
    assert!(matches!(s.state.lock().conn, Conn::Idle));
}

#[test]
fn an_instance_is_live_from_its_start_until_it_is_retired() {
    let sink: SharedSink = Arc::new(|_: IdeEvent| {});
    let s = server();
    let generation = s.begin_start().unwrap();
    assert!(s.is_live(generation), "still starting: its progress (an import) is being watched");
    assert!(!s.is_live(generation + 1));
    assert!(s.fail_start(generation, Conn::Failed, &sink, ServerStatus::Crashed, None));
    assert!(!s.is_live(generation));
}

#[test]
fn crashes_of_short_lived_instances_exhaust_the_budget_whatever_the_spacing() {
    let s = server();
    for _ in 0..MAX_RESTARTS {
        // Even crashes spread minutes apart count while each instance dies young.
        *s.started.lock() = Some(Instant::now());
        assert!(s.record_crash().is_some());
    }
    *s.started.lock() = Some(Instant::now());
    assert_eq!(s.record_crash(), None);
    s.reset_for_restart();
    assert!(s.record_crash().is_some());
}

#[test]
fn a_stable_run_resets_the_budget() {
    let s = server();
    for _ in 0..MAX_RESTARTS {
        assert!(s.record_crash().is_some());
    }
    *s.started.lock() = Instant::now().checked_sub(STABLE_UPTIME);
    assert_eq!(s.record_crash(), Some(Duration::from_millis(500)));
}

/// The settings are the user's own, or the project's.
#[test]
fn a_suspended_java_build_replaces_settings_of_another_shape() {
    use serde_json::json;
    for own in [json!([]), json!({ "java": "x" }), json!({ "java": { "autobuild": true } })] {
        let config = serde_json::from_value(json!({ "name": "jdtls", "command": "jdtls", "settings": own })).unwrap();
        let server = Server::new(config, PathBuf::from("/p"), LanguageId::new("java"));
        server.java_autobuild_suspended.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(server.effective_config().settings.unwrap()["java"]["autobuild"]["enabled"], false);
    }
}

#[test]
fn external_build_suspends_only_the_effective_autobuild_setting() {
    let mut config: LanguageServerConfig = toml::from_str("name = \"jdtls\"\ncommand = \"jdtls\"").unwrap();
    config.settings = Some(serde_json::json!({"java": {"autobuild": {"enabled": true}, "other": "kept"}}));
    let server = Server::new(config.clone(), PathBuf::from("/p"), LanguageId::new("java"));
    server.java_autobuild_suspended.store(true, std::sync::atomic::Ordering::SeqCst);
    let settings = super::handler::all_settings(&server.effective_config());
    assert_eq!(settings["java"]["autobuild"]["enabled"], false);
    assert_eq!(settings["java"]["other"], "kept");
    server.java_autobuild_suspended.store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(server.effective_config(), config);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_start_reports_its_status_before_waiters_wake() {
    // The race behind "jdtls is not ready (Starting)": a request woken by the
    // phase change reads the status to say why it has no server, so the status
    // must already be the failure's.
    let s = Arc::new(server());
    let sink: SharedSink = Arc::new(|_: IdeEvent| {});
    let generation = s.begin_start().unwrap();
    let waiter = {
        let s = s.clone();
        tokio::spawn(async move {
            let run = s.wait_ready(Duration::from_secs(30)).await;
            (run.is_none(), s.status())
        })
    };
    tokio::task::yield_now().await;
    assert!(s.fail_start(generation, Conn::Failed, &sink, ServerStatus::Crashed, Some("boom".into())));
    assert_eq!(waiter.await.unwrap(), (true, ServerStatus::Crashed));
}

#[test]
fn only_a_server_nothing_starts_again_is_stopped() {
    let sink: SharedSink = Arc::new(|_: IdeEvent| {});
    let s = server();
    assert!(!s.is_stopped(), "never started");
    let generation = s.begin_start().unwrap();
    assert!(!s.is_stopped(), "starting");
    s.on_closed(generation, &sink, Some(1)).unwrap().unwrap();
    assert!(!s.is_stopped(), "comes back after the crash");
    s.begin_start().unwrap();
    s.begin_stop(&sink, false);
    assert!(!s.is_stopped(), "restarting");
    s.begin_start().unwrap();
    s.begin_stop(&sink, true);
    assert!(s.is_stopped(), "stopped on request");
    let generation = s.begin_start().unwrap();
    assert!(s.fail_start(generation, Conn::Missing, &sink, ServerStatus::Missing, None));
    assert!(s.is_stopped(), "missing");
}

#[test]
fn an_expired_build_is_not_restarted() {
    let sink: SharedSink = Arc::new(|_: IdeEvent| {});
    let s = server();
    let generation = s.begin_start().unwrap();
    s.push_stderr(generation, "idea.system.path=/tmp/idea-system".into());
    s.push_stderr(
        generation,
        "This build of kotlin-server has expired. The IDE will now close. Please download a new build".into(),
    );
    assert_eq!(s.on_closed(generation, &sink, Some(7)), Some(None));
    assert_eq!(s.status(), ServerStatus::Crashed);
    assert!(s.status_message().unwrap().ends_with("This build has expired; update it to start it again."));
    assert!(matches!(s.state.lock().conn, Conn::Failed));
    // A manual restart (after an update) starts it again.
    s.reset_for_restart();
    assert!(s.begin_start().is_some());

    // Any other crash is restarted.
    let s = server();
    let generation = s.begin_start().unwrap();
    s.push_stderr(generation, "Exception in thread main".into());
    assert_eq!(s.on_closed(generation, &sink, Some(1)), Some(Some(Duration::from_millis(500))));
}

#[test]
fn a_server_that_stopped_reading_its_input_says_so_and_restarts() {
    let sink: SharedSink = Arc::new(|_: IdeEvent| {});
    let s = server();
    let generation = s.begin_start().unwrap();
    s.set_stopped_reading(generation);
    assert_eq!(s.on_closed(generation, &sink, None), Some(Some(Duration::from_millis(500))));
    let message = s.status_message().unwrap();
    assert!(message.starts_with("s stopped reading its input"), "{message}");
    assert!(message.contains("Restarting…"), "{message}");
}

#[test]
fn a_superseded_start_is_not_announced() {
    let s = server();
    let generation = s.begin_start().unwrap();
    let sink: SharedSink = Arc::new(|_: IdeEvent| {});
    s.begin_stop(&sink, false); // abandons the start and invalidates its generation
    assert!(!s.fail_start(generation, Conn::Failed, &sink, ServerStatus::Crashed, Some("boom".into())));
    assert_eq!(s.status(), ServerStatus::Stopped);
}

#[tokio::test]
async fn final_stop_cancels_pending_restarts_in_every_phase() {
    for phase in ["starting", "stopping", "between"] {
        let s = server();
        let sink: SharedSink = Arc::new(|_: IdeEvent| {});
        let generation = s.begin_start().unwrap();
        if phase == "starting" {
            s.begin_stop(&sink, false);
        } else {
            let mut st = s.state.lock();
            st.conn = Conn::Stopping;
            st.restarting = true;
        }
        if phase == "between" {
            s.end_stop(generation, &sink);
        }
        assert!(tokio::time::timeout(Duration::from_millis(10), s.wait_ready(Duration::from_secs(30))).await.is_err());
        s.begin_stop(&sink, true);
        s.end_stop(generation, &sink);
        assert_eq!(*s.phase.borrow(), Phase::Down);
        assert!(
            tokio::time::timeout(Duration::from_secs(1), s.wait_ready(Duration::from_secs(30)))
                .await
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn failure_publication_can_restart_without_overwriting_the_new_phase() {
    for conn in [Conn::Missing, Conn::Failed] {
        let s = Arc::new(server());
        let generation = s.begin_start().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink: SharedSink = {
            let (s, seen) = (s.clone(), seen.clone());
            Arc::new(move |event: IdeEvent| {
                if let IdeEvent::LanguageServer { status, .. } = event {
                    seen.lock().push(status);
                    if status == ServerStatus::Crashed {
                        s.reset_for_restart();
                        let next = s.begin_start().unwrap();
                        let sink: SharedSink = Arc::new(|_: IdeEvent| {});
                        assert!(s.starting_status(next, &sink).is_some());
                    }
                }
            })
        };
        assert!(s.fail_start(generation, conn, &sink, ServerStatus::Crashed, Some("boom".into())));
        assert_eq!(*s.phase.borrow(), Phase::Starting);
        assert_eq!(s.status(), ServerStatus::Starting);
        assert_eq!(*seen.lock(), vec![ServerStatus::Crashed, ServerStatus::Starting]);
    }
}

#[test]
fn retirement_callbacks_cannot_clear_successor_state() {
    for stopping in [false, true] {
        let s = Arc::new(server());
        let generation = s.begin_start().unwrap();
        s.set_diagnostics(PathBuf::from("old"), vec![lsp::Diagnostic::default()]);
        *s.loading.lock() = Some(true);
        if stopping {
            s.state.lock().conn = Conn::Stopping;
        }
        let sink: SharedSink = {
            let s = s.clone();
            Arc::new(move |event: IdeEvent| {
                if matches!(event, IdeEvent::Diagnostics { .. }) {
                    let next = s.begin_start().unwrap();
                    s.set_diagnostics(PathBuf::from("new"), vec![lsp::Diagnostic::default()]);
                    *s.loading.lock() = Some(true);
                    let sink: SharedSink = Arc::new(|_: IdeEvent| {});
                    assert!(s.starting_status(next, &sink).is_some());
                }
            })
        };
        if stopping {
            s.end_stop(generation, &sink);
        } else {
            assert_eq!(s.on_closed(generation, &sink, None), Some(Some(Duration::from_millis(500))));
        }
        assert_eq!(*s.phase.borrow(), Phase::Starting);
        assert_eq!(s.status(), ServerStatus::Starting);
        assert!(s.diagnostics_for(Path::new("old")).is_empty());
        assert_eq!(s.diagnostics_for(Path::new("new")).len(), 1);
        assert!(s.is_loading());
        assert_eq!(s.on_closed(generation, &sink, None), None);
        s.end_stop(generation, &sink);
        assert_eq!(*s.phase.borrow(), Phase::Starting);
        assert_eq!(s.diagnostics_for(Path::new("new")).len(), 1);
    }
}

#[test]
fn a_start_keeps_its_cancel_token_when_publication_restarts_it() {
    let s = Arc::new(server());
    let generation = s.begin_start().unwrap();
    let sink: SharedSink = {
        let s = s.clone();
        Arc::new(move |event: IdeEvent| {
            if matches!(event, IdeEvent::LanguageServer { status: ServerStatus::Starting, .. })
                && s.state.lock().generation == generation
            {
                let sink: SharedSink = Arc::new(|_: IdeEvent| {});
                s.begin_stop(&sink, false);
                let next = s.begin_start().unwrap();
                assert!(s.starting_status(next, &sink).is_some());
            }
        })
    };
    let cancel = s.starting_status(generation, &sink).unwrap();
    assert!(cancel.is_cancelled());
    assert!(!s.start_token().is_cancelled());
    assert!(s.starting_status(generation, &sink).is_none());
    assert_eq!(*s.phase.borrow(), Phase::Starting);
    assert_eq!(s.status(), ServerStatus::Starting);
}

#[test]
fn abandoned_start_cannot_replace_successor_launch_metadata() {
    let s = server();
    let old = s.begin_start().unwrap();
    let sink: SharedSink = Arc::new(|_: IdeEvent| {});
    s.begin_stop(&sink, false);
    let next = s.begin_start().unwrap();
    let mut config = s.config.clone();
    config.command = "successor".into();
    s.set_effective_config(next, config.clone());
    assert!(s.set_resolved_binary(next, Some(PathBuf::from("successor"))));
    s.push_stderr(next, "successor output".into());
    config.command = "abandoned".into();
    s.set_effective_config(old, config);
    assert!(!s.set_resolved_binary(old, Some(PathBuf::from("abandoned"))));
    s.push_stderr(old, "abandoned output".into());
    assert_eq!(s.effective_config().command, "successor");
    assert_eq!(*s.resolved_binary.read(), Some(PathBuf::from("successor")));
    assert_eq!(s.stderr_tail(5), "successor output");
}

#[test]
fn crash_report_quotes_only_the_crashed_instance_without_colour_codes() {
    let s = server();
    let sink: SharedSink = Arc::new(|_: IdeEvent| {});
    let first = s.begin_start().unwrap();
    s.push_stderr(first, "\x1b[31;1mfirst failure\x1b[0m".into());
    assert_eq!(s.stderr_tail(5), "first failure");
    assert!(s.on_closed(first, &sink, Some(1)).is_some());
    let second = s.begin_start().unwrap();
    s.push_stderr(second, "\x1b[31;1m\x1b[31;1msecond failure\x1b[0m".into());
    assert_eq!(s.stderr_tail(5), "second failure");
}

#[test]
fn stderr_contains_sees_only_the_current_instance() {
    let s = server();
    let sink: SharedSink = Arc::new(|_: IdeEvent| {});
    let first = s.begin_start().unwrap();
    s.push_stderr(first, "FATAL ERROR: Reached heap limit Allocation failed - JavaScript heap out of memory".into());
    assert!(s.stderr_contains("JavaScript heap out of memory"));
    assert!(s.on_closed(first, &sink, Some(134)).is_some());
    let second = s.begin_start().unwrap();
    s.push_stderr(first, "old generation JavaScript heap out of memory".into());
    assert!(!s.stderr_contains("JavaScript heap out of memory"));
    s.push_stderr(second, "JavaScript heap out of memory".into());
    assert!(s.stderr_contains("JavaScript heap out of memory"));
}

#[test]
fn intentional_close_is_retired_only_by_the_stop_owner() {
    let s = server();
    let generation = s.begin_start().unwrap();
    s.state.lock().conn = Conn::Stopping;
    s.set_diagnostics(PathBuf::from("old"), vec![lsp::Diagnostic::default()]);
    let sink: SharedSink = Arc::new(|_: IdeEvent| {});
    assert_eq!(s.on_closed(generation, &sink, None), None);
    assert_eq!(s.diagnostics_for(Path::new("old")).len(), 1);
    assert!(s.begin_start().is_none());
    s.end_stop(generation, &sink);
    assert!(s.diagnostics_for(Path::new("old")).is_empty());
    let next = s.begin_start().unwrap();
    assert!(s.starting_status(next, &sink).is_some());
    assert_eq!(s.on_closed(generation, &sink, None), None);
    assert_eq!(*s.phase.borrow(), Phase::Starting);
    assert_eq!(*s.crashes.lock(), 0);
}

#[test]
fn crash_excerpt_keeps_the_exception_line() {
    // Node.js 24 crash of vue-language-server (issue #25), verbatim shape.
    let node = [
        "C:\\tools\\node_modules\\@vue\\language-server\\lib\\server.js:40",
        "                        projectInfoPromise = sendTsServerRequest('_vue:' + ts.server.protocol.CommandTypes.ProjectInfo, {",
        "                                                                                     ^",
        "",
        "TypeError: Cannot read properties of undefined (reading 'protocol')",
        "    at Object.getLanguageService (C:\\tools\\node_modules\\@vue\\language-server\\lib\\server.js:40:86)",
        "    at Immediate.<anonymous> (C:\\tools\\node_modules\\@volar\\language-server\\lib\\features\\languageFeatures.js:744:62)",
        "    at process.processImmediate (node:internal/timers:504:21)",
        "",
        "Node.js v24.12.0",
    ];
    let out = crash_excerpt(&node, 5);
    assert!(out.starts_with("TypeError: Cannot read properties of undefined (reading 'protocol')"), "{out}");
    assert!(out.ends_with("Node.js v24.12.0"));

    let python = [
        "Traceback (most recent call last):",
        "  File \"x.py\", line 1",
        "ModuleNotFoundError: No module named 'jedi'",
    ];
    assert_eq!(crash_excerpt(&python, 5), python.join("\n"));

    let mut long_stack = vec!["Exception in thread \"main\" java.lang.IllegalStateException: boom"];
    long_stack.extend(std::iter::repeat_n("\tat a.b.C.d(C.java:1)", 30));
    let out = crash_excerpt(&long_stack, 5);
    assert!(out.starts_with("Exception in thread \"main\""), "{out}");
    assert_eq!(out.lines().count(), 7);

    let plain = ["starting", "listening", "bye"];
    assert_eq!(crash_excerpt(&plain, 2), "listening\nbye");
    // "Error" in prose is not a headline.
    assert_eq!(crash_excerpt(&["No Error here: fine", "a", "b"], 2), "a\nb");
}

#[test]
fn a_release_from_a_retired_generation_does_not_drop_the_current_hold() {
    let s = server();
    let path = PathBuf::from("/p/f.mk");
    assert!(s.hold_transient(&path, 1));
    assert!(s.hold_transient(&path, 2));
    assert!(!s.release_transient(&path, 1), "a retired generation must not close the current copy");
    assert!(s.suppresses_diagnostics(&path), "the current generation still holds the file");
    assert!(s.holds_transient(&path));
    assert!(s.release_transient(&path, 2));
    assert!(!s.holds_transient(&path));
}

#[test]
fn a_hold_from_a_retired_generation_does_not_replace_the_current_hold() {
    let s = server();
    let path = PathBuf::from("/p/f.mk");
    assert!(s.hold_transient(&path, 2));
    assert!(!s.hold_transient(&path, 1), "an older generation must not take the file over");
    assert!(s.holds_transient(&path));
    assert!(s.suppresses_diagnostics(&path));
    assert!(!s.release_transient(&path, 1));
    assert!(s.holds_transient(&path), "the current generation still holds the file");
    assert!(s.release_transient(&path, 2));
}

#[test]
fn diagnostics_matching_keeps_only_the_accepted_diagnostics_in_stored_order() {
    let s = server();
    let path = PathBuf::from("/p/a.mk");
    let diag = |line: u32| lsp::Diagnostic {
        range: lsp::Range::new(lsp::Position::new(line, 0), lsp::Position::new(line, 5)),
        ..Default::default()
    };
    s.set_diagnostics(path.clone(), vec![diag(1), diag(5), diag(10)]);
    let kept = s.diagnostics_matching(&path, |d| d.range.start.line >= 5);
    let lines: Vec<u32> = kept.iter().map(|d| d.range.start.line).collect();
    assert_eq!(lines, [5, 10], "the matching diagnostics keep their stored order");
    assert!(s.diagnostics_matching(Path::new("/p/missing.mk"), |_| true).is_empty());
}
