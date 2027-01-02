//! Tokens of GitHub CLI accounts (`gh auth token`), asked for anew at each use.
//!
//! `gh` may renew the token while it answers, with a refresh token that works once. Ending it at that moment
//! loses the new pair and signs the user out of `gh`, so a caller stops waiting, but `gh` always runs to its
//! end, and callers that ask for the same account meanwhile share its answer.

use crate::cli_process::PipeReader;
use crate::process::{own_group, prepare};
use crate::{CancellationToken, IdeError, IdeResult};
use parking_lot::{Condvar, Mutex};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a call waits for `gh` to answer; long enough for a renewal over a slow connection.
pub const WAIT: Duration = Duration::from_secs(30);

const MAX_TOKEN: usize = 4096;

/// Variables that would make `gh` answer with the environment's token instead of an account's.
pub const AMBIENT_TOKENS: [&str; 3] = ["COPILOT_GITHUB_TOKEN", "GH_TOKEN", "GITHUB_TOKEN"];

#[derive(Clone, PartialEq, Eq)]
struct Key {
    gh: PathBuf,
    host: String,
    login: Option<String>,
}

#[derive(Default)]
struct Lookup {
    /// `Some` once `gh` has ended, with the token it printed.
    answer: Mutex<Option<Option<String>>>,
    ended: Condvar,
}

static RUNNING: Mutex<Vec<(Key, Arc<Lookup>)>> = Mutex::new(Vec::new());

/// `text` without the line end, if it can be a token: it goes into a header.
pub fn valid(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty() && text.len() <= MAX_TOKEN && text.bytes().all(|b| b.is_ascii_graphic())).then(|| text.to_owned())
}

/// The token of `login` (`None`: the active account) on `host`; `None` when `gh` has none.
/// Fails when `gh` has not answered after `wait` or when `cancel` fires, and leaves `gh` to finish.
pub fn read(
    gh: &Path,
    host: &str,
    login: Option<&str>,
    wait: Duration,
    cancel: &CancellationToken,
) -> IdeResult<Option<String>> {
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    let key = Key { gh: gh.to_path_buf(), host: host.to_owned(), login: login.map(str::to_owned) };
    let lookup = {
        let mut running = RUNNING.lock();
        match running.iter().find(|(k, _)| *k == key) {
            Some((_, lookup)) => lookup.clone(),
            None => {
                let lookup = Arc::new(Lookup::default());
                running.push((key.clone(), lookup.clone()));
                let shared = lookup.clone();
                let started = std::thread::Builder::new().name("gh-token".into()).spawn(move || {
                    let token = run(&key);
                    RUNNING.lock().retain(|(_, l)| !Arc::ptr_eq(l, &shared));
                    *shared.answer.lock() = Some(token);
                    shared.ended.notify_all();
                });
                if let Err(e) = started {
                    running.retain(|(_, l)| !Arc::ptr_eq(l, &lookup));
                    return Err(e.into());
                }
                lookup
            }
        }
    };
    let deadline = Instant::now() + wait;
    let mut answer = lookup.answer.lock();
    loop {
        if let Some(token) = answer.as_ref() {
            return Ok(token.clone());
        }
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(IdeError::new(crate::error::ErrorKind::TimedOut, "The GitHub CLI did not answer in time"));
        }
        lookup.ended.wait_for(&mut answer, left.min(Duration::from_millis(20)));
    }
}

fn run(key: &Key) -> Option<String> {
    let mut cmd = Command::new(&key.gh);
    cmd.args(["auth", "token", "--hostname", &key.host]);
    if let Some(login) = &key.login {
        cmd.args(["--user", login]);
    }
    cmd.current_dir(std::env::temp_dir()).env("GH_PROMPT_DISABLED", "1").env("GH_NO_UPDATE_NOTIFIER", "1");
    for name in AMBIENT_TOKENS {
        cmd.env_remove(name);
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    prepare(own_group(&mut cmd));
    let mut child = cmd.spawn().ok()?;
    let stdout = PipeReader::start(child.stdout.take()?);
    let status = child.wait().ok()?;
    let text = String::from_utf8(stdout.finish()).ok()?;
    status.success().then(|| valid(&text)).flatten()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("openidea-gh-token-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn script(dir: &Path, body: &str) -> PathBuf {
        let gh = dir.join("gh");
        crate::script::write_executable_script(&gh, format!("#!/bin/sh\n{body}\n"));
        gh
    }

    #[test]
    fn a_caller_that_stops_waiting_leaves_gh_to_finish() {
        let dir = Dir::new("finish");
        let done = dir.0.join("done");
        let runs = dir.0.join("runs");
        let gh = script(
            &dir.0,
            &format!("echo run >> '{}'\nsleep 1\necho saved > '{}'\necho gho_new", runs.display(), done.display()),
        );
        let wait = Duration::from_millis(50);
        let late = read(&gh, "github.com", Some("bob"), wait, &CancellationToken::new()).unwrap_err();
        assert_eq!(late.kind, crate::error::ErrorKind::TimedOut);
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(read(&gh, "github.com", Some("bob"), WAIT, &cancel).is_err());
        assert!(!done.exists());
        // Another caller gets the answer of the same run.
        let token = read(&gh, "github.com", Some("bob"), WAIT, &CancellationToken::new()).unwrap();
        assert_eq!(token.as_deref(), Some("gho_new"));
        assert!(done.exists());
        assert_eq!(std::fs::read_to_string(runs).unwrap(), "run\n");
    }

    #[test]
    fn each_use_asks_again_and_the_environment_does_not_answer() {
        let dir = Dir::new("again");
        let token = dir.0.join("token");
        let gh = script(&dir.0, &format!("cat '{}'", token.display()));
        let ask = || read(&gh, "github.com", None, WAIT, &CancellationToken::new()).unwrap();
        for now in ["gho_one", "gho_two"] {
            std::fs::write(&token, format!("{now}\n")).unwrap();
            assert_eq!(ask().as_deref(), Some(now));
        }
        std::fs::write(&token, "two words\n").unwrap();
        assert_eq!(ask(), None);
        let gh = script(&dir.0, "exit 1");
        assert_eq!(read(&gh, "github.com", None, WAIT, &CancellationToken::new()).unwrap(), None);
    }
}
