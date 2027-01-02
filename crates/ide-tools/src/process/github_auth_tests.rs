use super::*;

#[test]
fn explicit_tokens_keep_precedence_and_reject_header_injection() {
    let read = |key: &str| Some(if key == "GITHUB_TOKEN" { "first" } else { "second" }.to_owned());
    assert_eq!(environment_github_token(read).as_deref(), Some("first"));
    assert_eq!(
        environment_github_token(|key| Some(if key == "GITHUB_TOKEN" { "" } else { "second" }.into())).as_deref(),
        Some("second")
    );
    for bad in ["", "two words", "token\r\nX-Injected: yes", "token\0"] {
        assert!(valid_github_token(bad.into()).is_none());
    }
    assert!(valid_github_token("a".repeat(MAX_GITHUB_TOKEN + 1)).is_none());
    assert_eq!(valid_github_token("gho_example\n".into()).as_deref(), Some("gho_example"));
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn quote(path: &Path) -> String {
        format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
    }

    /// The reason is what curl says and its exit code, which the caller reads next.
    #[test]
    fn a_curl_that_ends_without_reading_the_token_is_left_to_report_why() {
        let mut child = Command::new("sh").args(["-c", "exit 5"]).stdin(Stdio::piped()).spawn().unwrap();
        while child.try_wait().unwrap().is_none() {
            std::thread::sleep(Duration::from_millis(5));
        }
        send_auth(&mut child, Some("gho_example")).unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(5));
    }

    struct Fixture {
        dir: tempfile::TempDir,
        http: Http,
    }
    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let curl = dir.path().join("curl");
            let gh = dir.path().join("gh");
            let fixture = Self {
                dir,
                http: Http {
                    curl,
                    gh: Some(gh),
                    explicit_github_token: None,
                    https_only: false,
                    follow_redirects: true,
                    revoke_best_effort: false,
                    retry: true,
                    accept: None,
                    compressed: false,
                },
            };
            fixture.script(
                "gh",
                &format!(
                    "printf '%s\\n' \"$@\" >> {}\n/bin/cat {}",
                    quote(&fixture.path("gh-args")),
                    quote(&fixture.path("token"))
                ),
            );
            fs::write(fixture.path("token"), "gho_fake_first\n").unwrap();
            fixture.curl("printf '{\"ok\":true}'");
            fixture
        }
        fn path(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }
        fn script(&self, name: &str, body: &str) {
            let path = self.path(name);
            ide_core::script::write_executable_script(&path, format!("#!/bin/sh\n{body}\n"));
        }
        fn curl(&self, body: &str) {
            self.script(
                "curl",
                &format!(
                    "printf '%s\\n' \"$@\" > {}\n/bin/cat > {}\n{body}",
                    quote(&self.path("curl-args")),
                    quote(&self.path("headers"))
                ),
            );
        }
        fn get(&self, url: &str) -> IdeResult<String> {
            self.http.get_text(url, &CancellationToken::new())
        }
    }
    const API: &str = "https://api.github.com/repos/example/project/releases/latest";

    #[test]
    fn active_gh_account_is_read_per_request_and_token_is_not_an_argument() {
        let f = Fixture::new();
        assert_eq!(f.get(API).unwrap(), "{\"ok\":true}");
        assert_eq!(fs::read_to_string(f.path("headers")).unwrap(), "Authorization: Bearer gho_fake_first\n");
        let args = fs::read_to_string(f.path("curl-args")).unwrap();
        assert!(!args.contains("gho_fake"));
        assert!(args.starts_with("-q\n"));
        assert!(args.contains("--header\n@-\n--proto-redir\n=https\n"));
        assert!(!args.contains("--location-trusted"));
        assert_eq!(fs::read_to_string(f.path("gh-args")).unwrap(), "auth\ntoken\n--hostname\ngithub.com\n");
        fs::write(f.path("token"), "gho_fake_second\n").unwrap();
        f.get(API).unwrap();
        assert_eq!(fs::read_to_string(f.path("headers")).unwrap(), "Authorization: Bearer gho_fake_second\n");
    }

    #[test]
    fn a_stalled_transfer_times_out_instead_of_hanging() {
        let f = Fixture::new();
        f.get(API).unwrap();
        let args = fs::read_to_string(f.path("curl-args")).unwrap();
        assert!(args.contains("--speed-limit\n1\n--speed-time\n30\n"), "{args}");
    }

    #[test]
    fn explicit_token_avoids_gh_and_non_github_urls_receive_no_credentials() {
        let mut f = Fixture::new();
        f.http.explicit_github_token = Some("explicit_fake".into());
        f.get(API).unwrap();
        assert!(!f.path("gh-args").exists());
        assert_eq!(fs::read_to_string(f.path("headers")).unwrap(), "Authorization: Bearer explicit_fake\n");
        f.http.explicit_github_token = None;
        for url in [
            "https://example.com/file",
            "http://api.github.com/repos/x",
            "https://api.github.com.evil.example/file",
            "https://api.github.com@evil.example/file",
            "https://github.com/example/project/releases/download/v1/file",
        ] {
            f.get(url).unwrap();
            assert_eq!(fs::read_to_string(f.path("headers")).unwrap(), "");
            assert!(!f.path("gh-args").exists());
        }
    }

    #[test]
    fn missing_logged_out_or_malformed_gh_falls_back_to_anonymous() {
        let mut f = Fixture::new();
        for body in ["exit 1", "printf 'fake\\nX-Injected: yes\\n'", "printf ''", "printf 'fake'; exit 1"] {
            f.script("gh", body);
            f.get(API).unwrap();
            assert_eq!(fs::read_to_string(f.path("headers")).unwrap(), "");
        }
        f.http.gh = None;
        f.get(API).unwrap();
        assert_eq!(fs::read_to_string(f.path("headers")).unwrap(), "");
    }

    #[test]
    fn download_auth_and_errors_do_not_expose_the_token() {
        let f = Fixture::new();
        let dest = f.path("download");
        f.curl(&format!("printf downloaded > {}", quote(&dest)));
        f.http.download(API, &dest, None, &CancellationToken::new(), &|_| {}).unwrap();
        assert_eq!(fs::read_to_string(&dest).unwrap(), "downloaded");
        assert!(fs::read_to_string(f.path("headers")).unwrap().contains("gho_fake_first"));
        f.curl(&format!("/bin/cat {} >&2; exit 22", quote(&f.path("headers"))));
        let error = f.get(API).unwrap_err().to_string();
        assert!(error.contains("[redacted]"));
        assert!(!error.contains("gho_fake_first"));
        let error = f.http.download(API, &dest, None, &CancellationToken::new(), &|_| {}).unwrap_err().to_string();
        assert!(!error.contains("gho_fake_first"));
    }

    /// curl 8.8.0 exits 43 whenever `--write-out` is given on an HTTPS transfer (#9170).
    const REJECTS_WRITE_OUT: &str = "case \" $* \" in *' --write-out '*) echo 'curl: (43) A libcurl function was given a bad argument' >&2; exit 43;; esac";

    #[test]
    fn a_curl_that_rejects_write_out_still_downloads() {
        let f = Fixture::new();
        let dest = f.path("download");
        f.curl(&format!("{REJECTS_WRITE_OUT}\nprintf downloaded > {}", quote(&dest)));
        f.http.download("https://example.test/file", &dest, None, &CancellationToken::new(), &|_| {}).unwrap();
        assert_eq!(fs::read_to_string(&dest).unwrap(), "downloaded");
        assert!(!fs::read_to_string(f.path("curl-args")).unwrap().contains("--write-out"));
        // An HTTP error still fails the download (`-f`).
        f.curl(&format!("{REJECTS_WRITE_OUT}\necho 'curl: (22) The requested URL returned error: 403' >&2; exit 22"));
        let error = f.http.download("https://example.test/file", &dest, None, &CancellationToken::new(), &|_| {});
        assert!(error.unwrap_err().to_string().contains("403"));
    }

    #[test]
    fn a_failed_request_has_its_status_not_a_number_of_its_address() {
        let f = Fixture::new();
        let status = |answer: &str| {
            f.curl(answer);
            let url = "https://example.test/issues/401";
            f.http.get_text_limited(url, Some(1 << 20), &CancellationToken::new()).unwrap_err().data
        };
        let http = |status| Some(ErrorData::HttpStatus { status });
        assert_eq!(status("echo 'curl: (22) The requested URL returned error: 401' >&2; exit 22"), http(401));
        assert_eq!(status("echo 'curl: (22) The requested URL returned error: 403' >&2; exit 22"), http(403));
        let with_reason = "echo 'curl: (22) The requested URL returned error: 401 Unauthorized' >&2; exit 22";
        assert_eq!(status(with_reason), http(401));
        assert_eq!(status("echo 'curl: (6) Could not resolve host: example.test' >&2; exit 6"), None);
    }

    #[test]
    fn a_curl_that_rejects_write_out_still_reads_404s_and_redirects() {
        let f = Fixture::new();
        let cancel = CancellationToken::new();
        f.curl(&format!("{REJECTS_WRITE_OUT}\necho 'curl: (22) The requested URL returned error: 404' >&2; exit 22"));
        assert_eq!(f.http.get_text_or_empty_on_404("https://example.test/build", &cancel).unwrap(), "[]");
        f.curl(&format!("{REJECTS_WRITE_OUT}\necho 'curl: (22) The requested URL returned error: 500' >&2; exit 22"));
        assert!(f.http.get_text_or_empty_on_404("https://example.test/build", &cancel).is_err());
        f.curl(&format!("{REJECTS_WRITE_OUT}\nprintf '[1]'"));
        assert_eq!(f.http.get_text_or_empty_on_404("https://example.test/build", &cancel).unwrap(), "[1]");
        f.curl(&format!(
            "{REJECTS_WRITE_OUT}\nprintf 'HTTP/2 302\\r\\nLocation: https://cdn.example.test/r/v2\\r\\n\\r\\n\
                 HTTP/2 301\\r\\nlocation: /r/v3/file\\r\\n\\r\\nHTTP/2 200\\r\\ncontent-length: 1\\r\\n\\r\\n'"
        ));
        assert_eq!(
            f.http.effective_url("https://example.test/latest", &cancel).unwrap(),
            "https://cdn.example.test/r/v3/file"
        );
    }

    #[test]
    fn download_resumes_the_partial_file() {
        let f = Fixture::new();
        let dest = f.path("download");
        fs::write(&dest, "partial").unwrap();
        fs::write(f.path("download.url"), "https://example.test/file").unwrap();
        f.curl(&format!("printf done > {}", quote(&dest)));
        f.http.download("https://example.test/file", &dest, None, &CancellationToken::new(), &|_| {}).unwrap();
        assert!(
            fs::read_to_string(f.path("curl-args")).unwrap().contains("-C\n-\n"),
            "curl resumes the partial file with `-C -`"
        );
    }

    #[test]
    fn download_restarts_when_the_server_has_no_byte_ranges() {
        let f = Fixture::new();
        let dest = f.path("download");
        let count = f.path("attempts");
        fs::write(&dest, "partial").unwrap();
        fs::write(f.path("download.url"), "https://example.test/file").unwrap();
        // First attempt: curl reports it cannot resume (exit 33). Second:
        // a plain download from zero, which succeeds.
        f.curl(&format!(
            "n=$(cat {} 2>/dev/null || echo 0); echo $((n + 1)) > {}; \
                 if [ \"$n\" = 0 ]; then echo 'curl: (33) no byte ranges' >&2; exit 33; fi; \
                 printf done > {}",
            quote(&count),
            quote(&count),
            quote(&dest)
        ));
        f.http.download("https://example.test/file", &dest, None, &CancellationToken::new(), &|_| {}).unwrap();
        assert_eq!(fs::read_to_string(&dest).unwrap(), "done");
        assert_eq!(fs::read_to_string(&count).unwrap().trim(), "2");
        assert!(
            !fs::read_to_string(f.path("curl-args")).unwrap().contains("-C\n-\n"),
            "the restart downloads from zero, without `-C -`"
        );
    }

    #[test]
    fn credential_lookup_is_bounded_and_cancellable_even_with_inherited_stdout() {
        let f = Fixture::new();
        // The parent exits but a child keeps stdout open: joining a reader
        // without checking the deadline would hang here.
        f.script("gh", "/bin/sleep 5 &\nexit 0");
        let started = Instant::now();
        assert!(
            read_gh_token(f.http.gh.as_ref().unwrap(), &CancellationToken::new(), Duration::from_millis(60))
                .unwrap()
                .is_none()
        );
        assert!(started.elapsed() < Duration::from_secs(3));
        f.script("gh", "/bin/sleep 5");
        let cancel = CancellationToken::new();
        let trigger = cancel.clone();
        let thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            trigger.cancel();
        });
        assert_eq!(f.http.get_text(API, &cancel).unwrap_err().kind, ErrorKind::Cancelled);
        thread.join().unwrap();
        assert!(!f.path("curl-args").exists());
    }

    #[test]
    #[ignore = "requires an active gh github.com login and network access"]
    fn live_github_release_uses_authenticated_quota() {
        let http = Http::new(&std::env::var_os("PATH").unwrap()).unwrap();
        assert!(http.gh.is_some());
        let cancel = CancellationToken::new();
        let body = http.get_text_limited("https://api.github.com/rate_limit", Some(64 * 1024), &cancel).unwrap();
        let response: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(response["resources"]["core"]["limit"].as_u64().unwrap() > 60);
        let body = http
            .get_text_limited(
                "https://api.github.com/repos/redhat-developer/vscode-xml/releases/latest",
                Some(1024 * 1024),
                &cancel,
            )
            .unwrap();
        let response: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(response["tag_name"].is_string());
    }
}
