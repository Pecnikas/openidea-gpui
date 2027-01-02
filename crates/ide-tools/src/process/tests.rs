use super::*;

#[test]
fn npm_view_version_skips_npm_warnings() {
    let out = "0.3.0\nnpm warn Unknown user config \"safe-delete\". This will stop working in the next major version of npm.\n";
    assert_eq!(npm_view_version(out).as_deref(), Some("0.3.0"));
    assert_eq!(npm_view_version("npm warn config\n1.96.0\n").as_deref(), Some("1.96.0"));
    assert_eq!(npm_view_version("npm warn only a warning\n"), None);
}

#[test]
fn curl_gets_the_system_proxy_it_cannot_read() {
    use hyper_util::client::proxy::matcher::Matcher;
    let system = Matcher::builder().http("127.0.0.1:7890").https("127.0.0.1:7890").no("internal.test").build();
    assert_eq!(
        system_proxy_args("https://github.com/o/r/releases/download/v1/x.zip", None, &system),
        ["--proxy", "http://127.0.0.1:7890/"]
    );
    assert!(system_proxy_args("https://internal.test/x.zip", None, &system).is_empty());
    assert!(system_proxy_args("https://github.com/x", None, &Matcher::builder().build()).is_empty());
}

#[test]
fn curl_follows_the_pac_route_over_the_manual_proxy() {
    use hyper_util::client::proxy::matcher::Matcher;
    use ide_core::proxy_settings::ProxyRoute;
    let system = Matcher::builder().http("127.0.0.1:7890").https("127.0.0.1:7890").build();
    let url = "https://github.com/o/r/releases/download/v1/x.zip";
    assert_eq!(
        system_proxy_args(url, Some(ProxyRoute::Via("http://127.0.0.1:3128".into())), &system),
        ["--proxy", "http://127.0.0.1:3128"]
    );
    // The PAC route already applied the manual proxy fallback and NO_PROXY.
    assert!(system_proxy_args(url, Some(ProxyRoute::Direct), &system).is_empty());
}

#[test]
fn ansi_and_carriage_returns_are_cleaned() {
    assert_eq!(strip_ansi("\u{1b}[32mok\u{1b}[0m"), "ok");
    assert_eq!(strip_ansi("10%\r50%\r100%"), "100%");
}

#[test]
fn progress_fraction() {
    match progress_event(512 * 1024, Some(1024 * 1024)) {
        InstallEvent::Progress { fraction: Some(f), message } => {
            assert!((f - 0.5).abs() < 1e-9);
            assert_eq!(message, "Downloaded 0.5 of 1.0 MB");
        }
        e => panic!("unexpected {e:?}"),
    }
    assert!(matches!(progress_event(10, None), InstallEvent::Progress { fraction: None, .. }));
}

#[cfg(unix)]
#[test]
fn streams_lines_and_reports_failure() {
    let lines = std::sync::Mutex::new(Vec::new());
    let emit = |e: InstallEvent| {
        if let InstallEvent::Line { text } = e {
            lines.lock().unwrap().push(text);
        }
    };
    let mut cmd = Command::new("sh");
    cmd.args(["-c", "echo one; echo two >&2; exit 3"]);
    let err = run_streamed(cmd, &CancellationToken::new(), &emit).unwrap_err();
    assert!(err.message.contains("failed"), "{}", err.message);
    let lines = lines.into_inner().unwrap();
    assert!(lines.contains(&"one".to_string()) && lines.contains(&"two".to_string()), "{lines:?}");
}

#[test]
fn a_curl_43_names_the_proxy_it_died_in() {
    use ide_core::proxy_settings::{ProxyMode, ProxySettings};
    // A proxy of the environment comes before the system's: the test runs again in a process that has none.
    if environment_proxy().is_some() {
        let module = module_path!().split_once("::").unwrap().1;
        let name = format!("{module}::a_curl_43_names_the_proxy_it_died_in");
        let mut again = Command::new(std::env::current_exe().unwrap());
        again.args(["--exact", &name]);
        for name in ["HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY"] {
            again.env_remove(name).env_remove(name.to_ascii_lowercase());
        }
        let out = again.output().unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        // A name that matches no test also exits with 0.
        assert!(out.status.success() && said.contains("1 passed"), "{name}: {said}");
        return;
    }
    let url = "https://github.com/microsoft/vscode-js-debug/releases/download/v1.140.1/js-debug-dap-v1.140.1.tar.gz";
    let message = format!("download of {url} failed: curl: (43) A libcurl function was given a bad argument");
    // A manual proxy is in front of the download: the CONNECT reply was not HTTP, the server was never reached.
    ide_core::proxy_settings::set_proxy(ProxySettings {
        mode: ProxyMode::Manual,
        host: "proxy.example".into(),
        port: 3128,
        ..Default::default()
    });
    let explained = explain_curl_bad_argument(&message, curl_proxy(url, || None).as_deref());
    assert!(explained.contains("curl exited 43"), "{explained}");
    assert!(
        explained.contains("proxy proxy.example:3128 in front") || explained.contains("://proxy.example:3128 in front"),
        "{explained}"
    );
    assert!(explained.contains("CONNECT"), "{explained}");
    assert!(explained.contains("HTTP Proxy"), "{explained}");
    // Without a proxy, a 43 is this curl build refusing one of the IDE's options.
    ide_core::proxy_settings::set_proxy(ProxySettings { mode: ProxyMode::None, ..Default::default() });
    let explained =
        explain_curl_bad_argument(&message, curl_proxy(url, || Some("http://10.0.0.1:1/".into())).as_deref());
    assert!(explained.contains("rejected one of the options"), "{explained}");
    // Following the system settings, a proxy from them (the Windows registry, macOS settings)
    // is named, since curl went through it although it doesn't read those settings itself (#9170).
    ide_core::proxy_settings::set_proxy(ProxySettings::default());
    let explained =
        explain_curl_bad_argument(&message, curl_proxy(url, || Some("http://127.0.0.1:7890/".into())).as_deref());
    assert!(explained.contains("the HTTP proxy http://127.0.0.1:7890 in front"), "{explained}");
}

#[test]
fn proxies_are_shown_without_credentials() {
    assert_eq!(shown_proxy("http://user:secret@proxy.example:3128/"), "http://proxy.example:3128");
    assert_eq!(shown_proxy("user:pw@10.0.0.1:8080"), "10.0.0.1:8080");
    assert_eq!(shown_proxy("socks5h://127.0.0.1:1080"), "socks5h://127.0.0.1:1080");
}

#[test]
fn revoke_best_effort_needs_schannel_curl_7_70() {
    let schannel = "curl 8.9.1 (Windows) libcurl/8.9.1 Schannel zlib/1.3 WinIDN\nRelease-Date: 2024-07-31\n";
    assert!(curl_takes_revoke_best_effort(schannel));
    assert!(curl_takes_revoke_best_effort("curl 7.70.0 (x86_64-pc-win32) libcurl/7.70.0 Schannel\n"));
    // Windows 10 1803 shipped 7.55, which rejects the unknown option.
    assert!(!curl_takes_revoke_best_effort("curl 7.55.1 (Windows) libcurl/7.55.1 WinSSL\n"));
    // OpenSSL never checks revocation this way; Schannel in parentheses is not the active backend.
    assert!(!curl_takes_revoke_best_effort(
        "curl 8.10.1 (x86_64-w64-mingw32) libcurl/8.10.1 OpenSSL/3.2.3 (Schannel)\n"
    ));
    assert!(!curl_takes_revoke_best_effort("WARNING: this libcurl is Debug-enabled\n"));
    assert!(curl_takes_revoke_best_effort(&format!("WARNING: this libcurl is Debug-enabled\n\n{schannel}")));
}

#[test]
fn only_curl_8_14_loses_its_exit_status_to_retry() {
    assert!(curl_retry_hides_failures("curl 8.14.1 (x86_64-apple-darwin26.0) libcurl/8.14.1 LibreSSL/3.3.6\n"));
    assert!(curl_retry_hides_failures("WARNING: this libcurl is Debug-enabled\n\ncurl 8.14.0 (Linux)\n"));
    for version in ["curl 8.13.0 (Linux)\n", "curl 8.15.0 (Linux)\n", "curl 7.88.1 (Linux)\n", "not curl\n"] {
        assert!(!curl_retry_hides_failures(version), "{version}");
    }
}

#[test]
fn redirected_url_follows_absolute_and_relative_locations() {
    assert_eq!(redirected_url("https://a.test/x", "HTTP/2 200\r\n"), "https://a.test/x");
    assert_eq!(redirected_url("https://a.test/x/y", "Location: z\r\n"), "https://a.test/x/z");
    assert_eq!(redirected_url("https://a.test/x", "Location: //b.test/q\r\n"), "https://b.test/q");
    assert_eq!(redirected_url("https://a.test/x?q=1", "location: /p\r\n"), "https://a.test/p");
}

#[cfg(unix)]
#[test]
fn absent_build_is_empty_but_http_failures_are_not() {
    let tmp = tempfile::tempdir().unwrap();
    let curl = tmp.path().join("curl");
    let http = Http {
        curl: curl.clone(),
        gh: None,
        explicit_github_token: None,
        https_only: false,
        follow_redirects: true,
        revoke_best_effort: false,
        retry: true,
        accept: None,
        compressed: false,
    };
    for (code, exit, expected) in [(404, 22, Some("[]")), (200, 0, Some("payload")), (403, 22, None), (0, 7, None)] {
        ide_core::script::write_executable_script(
            &curl,
            format!("#!/bin/sh\nprintf 'payload\\n{code:03}'\nexit {exit}\n"),
        );
        let result = http.get_text_or_empty_on_404("https://example.test/build", &CancellationToken::new());
        match expected {
            Some(body) => assert_eq!(result.unwrap(), body),
            None => assert!(result.is_err()),
        }
    }
}

/// A stand-in for curl 8.14.1: after a failure it exits 0 unless given `--retry 0` (curl/curl#17554).
/// `fail` runs before each request; an HTTP code it prints fails the request with it under `-f`.
/// It writes `payload` to `-o`'s file (printing the HTTP code, as `download`'s `--write-out`) or stdout.
#[cfg(unix)]
fn curl_8_14(dir: &Path, fail: &str) -> Http {
    let curl = dir.join("curl");
    let script = format!(
        "#!/bin/sh\n[ \"$1\" = --version ] && {{ echo 'curl 8.14.1 (test) libcurl/8.14.1'; exit 0; }}\n\
             out=''; retry=''; for a in \"$@\"; do [ \"$prev\" = -o ] && out=$a; [ \"$prev\" = --retry ] && retry=$a; prev=$a; done\n\
             code=$({fail})\nif [ -n \"$code\" ]; then\n  echo \"curl: (22) The requested URL returned error: $code\" >&2\n\
             [ \"$retry\" = 0 ] && exit 22\n  exit 0\nfi\n\
             if [ -n \"$out\" ]; then printf payload > \"$out\"; printf 200; else printf payload; fi\n"
    );
    std::fs::write(&curl, script).unwrap();
    ide_core::script::make_executable(&curl);
    Http::new(dir.as_os_str()).unwrap()
}

#[cfg(unix)]
#[test]
fn a_failed_request_fails_on_curl_8_14() {
    let tmp = tempfile::tempdir().unwrap();
    let http = curl_8_14(tmp.path(), "echo 404");
    assert!(http.get_text("https://example.test/x", &CancellationToken::new()).is_err());
}

#[cfg(unix)]
#[test]
fn curl_8_14_still_retries_a_transient_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let count = tmp.path().join("count");
    let count = count.display();
    let http = curl_8_14(tmp.path(), &format!("echo x >> '{count}'; [ $(wc -l < '{count}') -gt 1 ] || echo 503"));
    assert_eq!(http.get_text("https://example.test/x", &CancellationToken::new()).unwrap(), "payload");
    assert_eq!(std::fs::read_to_string(tmp.path().join("count")).unwrap().lines().count(), 2);
}

#[cfg(unix)]
#[test]
fn curl_8_14_still_retries_a_download() {
    let tmp = tempfile::tempdir().unwrap();
    let count = tmp.path().join("count");
    let count = count.display();
    let http = curl_8_14(tmp.path(), &format!("echo x >> '{count}'; [ $(wc -l < '{count}') -gt 1 ] || echo 503"));
    let dest = tmp.path().join("archive");
    http.download("https://example.test/archive", &dest, None, &CancellationToken::new(), &|_| {}).unwrap();
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "payload");
    assert_eq!(std::fs::read_to_string(tmp.path().join("count")).unwrap().lines().count(), 2);
}

#[cfg(unix)]
#[test]
fn cancellation_kills_the_child() {
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        c2.cancel();
    });
    let mut cmd = Command::new("sh");
    cmd.args(["-c", "sleep 10"]);
    let started = Instant::now();
    let err = run_streamed(cmd, &cancel, &|_| {}).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(5));
}

/// `npm` / `go` / `pip` run the real work in children of their own: cancelling
/// kills those too, not only the process the installer started.
#[cfg(unix)]
#[test]
fn cancellation_kills_what_the_child_started() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    let watch = pid_file.clone();
    std::thread::spawn(move || {
        while !watch.exists() {
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(50));
        c2.cancel();
    });
    let mut cmd = Command::new("sh");
    cmd.arg("-c").arg(format!("sleep 30 & echo $! > '{}'; wait", pid_file.display()));
    let err = run_streamed(cmd, &cancel, &|_| {}).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Cancelled);
    let pid: i32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    // SAFETY: signal 0 only checks that the process exists.
    while unsafe { libc::kill(pid, 0) } == 0 {
        assert!(Instant::now() < deadline, "the grandchild {pid} survived the cancel");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(unix)]
#[test]
fn quiet_run_times_out() {
    let mut cmd = Command::new("sh");
    cmd.args(["-c", "sleep 5"]);
    assert!(run_quiet(cmd, Duration::from_millis(100)).is_none());
    let mut cmd = Command::new("sh");
    cmd.args(["-c", "echo v1.2.3"]);
    assert_eq!(run_quiet(cmd, Duration::from_secs(5)), Some((true, "v1.2.3\n".into())));
}

/// Runs `work` on another thread and fails if it does not finish within `limit`, so a
/// hang on pipe EOF cannot stall `cargo test`.
#[cfg(unix)]
fn finish_within<T: Send + 'static>(limit: Duration, work: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    rx.recv_timeout(limit).unwrap_or_else(|_| panic!("did not return within {limit:?}"))
}

#[cfg(unix)]
fn kill_recorded_pid(pid_file: &Path) {
    if let Ok(text) = std::fs::read_to_string(pid_file)
        && let Ok(pid) = text.trim().parse::<i32>()
    {
        // SAFETY: SIGKILL of the leftover descendant this test started.
        unsafe {
            libc::kill(pid, libc::SIGKILL);
        }
    }
}

#[cfg(unix)]
struct KillRecordedPid(std::path::PathBuf);
#[cfg(unix)]
impl Drop for KillRecordedPid {
    fn drop(&mut self) {
        kill_recorded_pid(&self.0);
    }
}

/// The tool prints, leaves a descendant holding stdout, and exits. The call must return
/// without waiting for that descendant.
#[cfg(unix)]
#[test]
fn streamed_run_returns_when_a_descendant_holds_the_pipe() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let mut cmd = Command::new("sh");
    cmd.args(["-c", &format!("echo hi; (sleep 30 & echo $! > '{}'); exit 0", pid_file.display())]);
    let _cleanup = KillRecordedPid(pid_file.clone());
    let started = Instant::now();
    let output =
        finish_within(Duration::from_secs(3), move || run_streamed(cmd, &CancellationToken::new(), &|_| {}).unwrap());
    assert!(output.contains("hi"), "{output:?}");
    assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
}

/// A descendant that keeps writing after the tool exits must not hold the install open.
#[cfg(unix)]
#[test]
fn streamed_run_returns_when_a_descendant_keeps_writing() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let mut cmd = Command::new("sh");
    cmd.args([
        "-c",
        &format!("echo hi; (while :; do echo y; sleep 0.05; done & echo $! > '{}'); exit 0", pid_file.display()),
    ]);
    let _cleanup = KillRecordedPid(pid_file);
    let started = Instant::now();
    let output =
        finish_within(Duration::from_secs(3), move || run_streamed(cmd, &CancellationToken::new(), &|_| {}).unwrap());
    assert!(output.contains("hi"), "{output:?}");
    assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
}

#[cfg(unix)]
#[test]
fn quiet_run_returns_when_a_descendant_holds_the_pipe() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let mut cmd = Command::new("sh");
    cmd.args(["-c", &format!("echo hi; (sleep 30 & echo $! > '{}'); exit 0", pid_file.display())]);
    let _cleanup = KillRecordedPid(pid_file);
    let started = Instant::now();
    let result = finish_within(Duration::from_secs(3), move || run_quiet(cmd, Duration::from_secs(1)));
    assert_eq!(result, Some((true, "hi\n".into())));
    assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
}

#[cfg(unix)]
#[test]
fn quiet_run_timeout_kills_what_the_child_started() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let mut cmd = Command::new("sh");
    cmd.args(["-c", &format!("sleep 30 & echo $! > '{}'; wait", pid_file.display())]);
    let started = Instant::now();
    assert!(finish_within(Duration::from_secs(3), move || run_quiet(cmd, Duration::from_millis(200))).is_none());
    assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
    let deadline = Instant::now() + Duration::from_secs(2);
    while !pid_file.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let pid: i32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
    let gone_by = Instant::now() + Duration::from_secs(5);
    // SAFETY: signal 0 only checks that the process exists.
    while unsafe { libc::kill(pid, 0) } == 0 {
        if Instant::now() >= gone_by {
            kill_recorded_pid(&pid_file);
            panic!("the grandchild {pid} survived the timeout");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(unix)]
#[test]
fn a_server_error_is_retried_also_when_curl_adds_its_reason() {
    use std::os::unix::process::ExitStatusExt;
    let failed = std::process::ExitStatus::from_raw(22 << 8);
    let retried =
        |error: &str| curl_would_retry(failed, &format!("curl: (22) The requested URL returned error: {error}\n"));
    for error in ["408", "429", "500", "502", "503", "504", "503 Service Unavailable", "500 Error 404"] {
        assert!(retried(error), "{error}");
    }
    for error in ["401 Unauthorized", "404", "501", "505", "5030", ""] {
        assert!(!retried(error), "{error}");
    }
}
