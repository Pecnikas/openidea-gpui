//! `cargo` launch integration (what the CodeLLDB VS Code extension does):
//! a launch request may carry `"cargo": {"args": ["build", …], "filter": {…}}`
//! instead of `program`; we run the build with JSON messages and launch the
//! produced executable.

use crate::adapter::find_binary;
use ide_core::{IdeError, IdeResult};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, BufReader};

#[derive(Debug, Default, Clone)]
pub struct CargoFilter {
    pub name: Option<String>,
    pub kind: Option<String>,
}

impl CargoFilter {
    pub fn from_json(v: Option<&Value>) -> Self {
        let get = |k: &str| v.and_then(|v| v.get(k)).and_then(Value::as_str).map(str::to_owned);
        Self { name: get("name"), kind: get("kind") }
    }
}

/// Picks the executable from one `cargo --message-format=json` stdout line.
pub fn artifact_executable(line: &str, filter: &CargoFilter) -> Option<PathBuf> {
    let msg: Value = serde_json::from_str(line).ok()?;
    if msg.get("reason")?.as_str()? != "compiler-artifact" {
        return None;
    }
    let exe = msg.get("executable")?.as_str()?;
    let target = msg.get("target");
    if let Some(name) = &filter.name
        && target.and_then(|t| t.get("name")).and_then(Value::as_str) != Some(name.as_str())
    {
        return None;
    }
    if let Some(kind) = &filter.kind {
        let kinds = target.and_then(|t| t.get("kind")).and_then(Value::as_array);
        if !kinds.is_some_and(|k| k.iter().any(|x| x.as_str() == Some(kind.as_str()))) {
            return None;
        }
    }
    Some(PathBuf::from(exe))
}

/// The crate a cargo-built executable is the root of: its file name without a test build's `-<hash>`, with `-`
/// read as `_` (`my-app` → `my_app`, `demo-0123456789abcdef` → `demo`).
pub fn crate_name(program: &Path) -> Option<String> {
    let stem = program.file_stem()?.to_str()?;
    let stem = match stem.rsplit_once('-') {
        Some((head, hash)) if hash.len() == 16 && hash.chars().all(|c| c.is_ascii_hexdigit()) => head,
        _ => stem,
    };
    Some(stem.replace('-', "_"))
}

/// Runs cargo and returns the (last matching) executable artifact. Human
/// readable compiler output is passed to `on_output` line by line.
pub async fn build(
    cwd: &Path,
    args: &[String],
    env: &BTreeMap<String, String>,
    filter: &CargoFilter,
    cancel: &ide_core::CancellationToken,
    on_output: impl Fn(String) + Send + Sync + 'static,
) -> IdeResult<PathBuf> {
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    let cargo = find_binary("cargo", cwd).ok_or_else(|| IdeError::unavailable("`cargo` not found on PATH"))?;
    let mut cmd = command(&cargo, cwd, args, env);
    cmd.arg("--message-format=json-render-diagnostics");
    on_output(format!("> cargo {}\n", args.join(" ")));
    let mut child = cmd.spawn().map_err(|e| IdeError::unavailable(format!("failed to run cargo: {e}")))?;
    #[cfg(windows)]
    let job = child.id().and_then(ide_core::process::Job::for_pid);
    let stderr = child.stderr.take().ok_or_else(|| IdeError::internal("cargo stderr unavailable"))?;
    let stdout = child.stdout.take().ok_or_else(|| IdeError::internal("cargo stdout unavailable"))?;
    let on_output = std::sync::Arc::new(on_output);
    let err_out = on_output.clone();
    let mut err_task = tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).split(b'\n');
        while let Ok(Some(line)) = lines.next_segment().await {
            let line = ide_core::output_encoding::decode_tool_output(&line);
            let line = line.trim_end_matches('\r');
            err_out(format!("{line}\n"));
        }
    });
    let outcome = tokio::select! {
        biased;
        _ = cancel.cancelled() => None,
        result = async {
            let mut found = None;
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(exe) = artifact_executable(&line, filter) {
                    found = Some(exe);
                }
            }
            let _ = (&mut err_task).await;
            let status = child.wait().await?;
            if !status.success() {
                return Err(IdeError::invalid(format!("cargo {} failed ({status})", args.first().map_or("", |s| s))));
            }
            found.ok_or_else(|| IdeError::invalid("cargo produced no executable to debug"))
        } => Some(result),
    };
    match outcome {
        Some(result) => result,
        None => {
            err_task.abort();
            end_tree(
                child.id(),
                #[cfg(windows)]
                job,
            )
            .await;
            let _ = child.kill().await;
            Err(IdeError::cancelled())
        }
    }
}

/// `env` is the run configuration's own: cargo builds and selects the same as when it runs the configuration.
fn command(cargo: &Path, cwd: &Path, args: &[String], env: &BTreeMap<String, String>) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(cargo);
    cmd.current_dir(cwd).envs(env);
    ide_core::process::prepare(cmd.as_std_mut());
    ide_core::process::own_group(cmd.as_std_mut());
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    cmd
}

/// Ends cargo with the compilers and test binaries it started: one left behind keeps the lock of the target folder.
async fn end_tree(pid: Option<u32>, #[cfg(windows)] job: Option<ide_core::process::Job>) {
    let Some(pid) = pid else { return };
    let _ = tokio::task::spawn_blocking(move || {
        #[cfg(windows)]
        if let Some(job) = job {
            job.terminate();
            return;
        }
        ide_core::process::kill_tree_of(pid);
    })
    .await;
}

/// The longest command line of tests a program is started with: Windows takes 32,767 characters in all, Linux a few
/// hundred thousand with the environment.
const MAX_ARGUMENTS: usize = if cfg!(windows) { 30_000 } else { 500_000 };

/// The test binary to debug and what its harness gets to run the tests that nextest selects.
#[derive(Debug, PartialEq)]
pub struct Selected {
    pub program: PathBuf,
    pub args: Vec<String>,
    /// Other test binaries with selected tests: one program is debugged at a time.
    pub others: Vec<String>,
}

/// Reads the output of `cargo nextest list --message-format json`; `None` when no test is selected.
fn selected(list: &Value) -> Option<Selected> {
    let suites = list.get("rust-suites")?.as_object()?;
    let mut found: Option<Selected> = None;
    for (id, suite) in suites {
        let Some(tests) = suite.get("testcases").and_then(Value::as_object) else { continue };
        let matches = |t: &Value| t.pointer("/filter-match/status").and_then(Value::as_str) == Some("matches");
        let chosen: Vec<_> = tests.iter().filter(|(_, t)| matches(t)).collect();
        if chosen.is_empty() {
            continue;
        }
        if let Some(found) = &mut found {
            found.others.push(id.clone());
            continue;
        }
        let Some(program) = suite.get("binary-path").and_then(Value::as_str) else { continue };
        let mut args = Vec::new();
        // All tests need no names. The harness leaves the ignored ones out by itself, but not the ordinary ones that
        // `--run-ignored only` leaves out for the same reason.
        let ignored = |t: &Value| t.get("ignored").and_then(Value::as_bool) == Some(true);
        let by_itself = |t: &Value| ignored(t) && t.pointer("/filter-match/reason") == Some(&"ignored".into());
        let left_out = |t: &Value| !matches(t) && !by_itself(t);
        if tests.values().any(left_out) {
            args.extend(chosen.iter().map(|(name, _)| (*name).clone()));
            args.push("--exact".to_owned());
        }
        if chosen.iter().any(|(_, t)| ignored(t)) {
            args.push("--include-ignored".to_owned());
        }
        found = Some(Selected { program: program.into(), args, others: Vec::new() });
    }
    found
}

/// Asks nextest which tests its filters select: `args` is the whole `nextest list … --message-format json` line.
pub async fn nextest_selection(
    cwd: &Path,
    args: &[String],
    env: &BTreeMap<String, String>,
    cancel: &ide_core::CancellationToken,
) -> IdeResult<Selected> {
    let cargo = find_binary("cargo", cwd).ok_or_else(|| IdeError::unavailable("`cargo` not found on PATH"))?;
    nextest_selection_of(&cargo, cwd, args, env, cancel).await
}

async fn nextest_selection_of(
    cargo: &Path,
    cwd: &Path,
    args: &[String],
    env: &BTreeMap<String, String>,
    cancel: &ide_core::CancellationToken,
) -> IdeResult<Selected> {
    let failed = |e: std::io::Error| IdeError::unavailable(format!("failed to run cargo: {e}"));
    let child = command(cargo, cwd, args, env).spawn().map_err(failed)?;
    let pid = child.id();
    #[cfg(windows)]
    let job = pid.and_then(ide_core::process::Job::for_pid);
    let output = child.wait_with_output();
    tokio::pin!(output);
    let out = tokio::select! {
        biased;
        _ = cancel.cancelled() => None,
        out = &mut output => Some(out.map_err(failed)?),
    };
    let Some(out) = out else {
        end_tree(
            pid,
            #[cfg(windows)]
            job,
        )
        .await;
        return Err(IdeError::cancelled());
    };
    if !out.status.success() {
        let said = ide_core::output_encoding::decode_tool_output(&out.stderr);
        return Err(IdeError::invalid(format!("cargo nextest list failed ({}):\n{}", out.status, said.trim())));
    }
    let list: Value =
        serde_json::from_slice(&out.stdout).map_err(|e| IdeError::internal(format!("cargo nextest list: {e}")))?;
    let found =
        selected(&list).ok_or_else(|| IdeError::invalid("No test matches the filter of this nextest configuration"))?;
    // Each in quotes and behind a space.
    if found.args.iter().map(|a| a.len() + 3).sum::<usize>() > MAX_ARGUMENTS {
        return Err(IdeError::invalid(format!(
            "The filter selects {} tests, too many names for the command line of a debugged program. Select fewer, or \
             every test of a binary.",
            found.args.len()
        )));
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_crate_of_an_executable() {
        assert_eq!(super::crate_name(Path::new("/t/debug/my-app")).as_deref(), Some("my_app"));
        assert_eq!(super::crate_name(Path::new("/t/debug/deps/demo-0123456789abcdef")).as_deref(), Some("demo"));
        assert_eq!(super::crate_name(Path::new("/t/debug/app.exe")).as_deref(), Some("app"));
    }

    use super::*;
    use serde_json::json;

    #[test]
    fn picks_executables_with_filters() {
        let line =
            r#"{"reason":"compiler-artifact","target":{"name":"app","kind":["bin"]},"executable":"/t/debug/app"}"#;
        let lib = r#"{"reason":"compiler-artifact","target":{"name":"core","kind":["lib"]},"executable":null}"#;
        let any = CargoFilter::default();
        assert_eq!(artifact_executable(line, &any), Some(PathBuf::from("/t/debug/app")));
        assert_eq!(artifact_executable(lib, &any), None);
        assert_eq!(artifact_executable("not json", &any), None);
        let other = CargoFilter { name: Some("other".into()), kind: None };
        assert_eq!(artifact_executable(line, &other), None);
        let bin = CargoFilter { name: None, kind: Some("bin".into()) };
        assert!(artifact_executable(line, &bin).is_some());
    }
    #[test]
    fn the_tests_nextest_selects_reach_the_harness_by_name() {
        let test = |ignored: bool, status: &str| json!({ "ignored": ignored, "filter-match": { "status": status } });
        let suite = |path: &str, tests: Value| json!({ "binary-path": path, "testcases": tests });
        let list = |suites: Value| json!({ "rust-suites": suites });
        let none = suite("/t/none", json!({ "x": test(false, "mismatch") }));
        let some = suite("/t/app", json!({ "a": test(false, "matches"), "b": test(false, "mismatch") }));
        let all = suite("/t/it", json!({ "c": test(true, "matches"), "d": test(false, "matches") }));
        let found = selected(&list(json!({ "app": none, "app::bin/app": some, "app::it": all }))).unwrap();
        assert_eq!((found.program, found.args), ("/t/app".into(), vec!["a".to_owned(), "--exact".to_owned()]));
        assert_eq!(found.others, ["app::it"]);
        let found = selected(&list(json!({ "app::it": all }))).unwrap();
        assert_eq!(found.args, ["--include-ignored"], "every test of the binary");
        assert_eq!(selected(&list(json!({ "app": none }))), None);
        // `all()` with an ignored test, which nextest does not select either.
        let ignored = json!({ "ignored": true, "filter-match": { "status": "mismatch", "reason": "ignored" } });
        let most = suite("/t/most", json!({ "e": test(false, "matches"), "slow": ignored }));
        assert!(selected(&list(json!({ "app::most": most }))).unwrap().args.is_empty());
    }

    /// What nextest 0.9.155 says of `--run-ignored`: the reason "ignored" stands at every test the option leaves out,
    /// with `only` at the ordinary ones.
    #[test]
    fn run_ignored_decides_which_tests_reach_the_harness() {
        let yes = |ignored: bool| json!({ "ignored": ignored, "filter-match": { "status": "matches" } });
        let no = |ignored: bool, reason: &str| {
            let status = json!({ "status": "mismatch", "reason": reason });
            json!({ "ignored": ignored, "filter-match": status })
        };
        let args = |tests: Value| {
            let list = json!({ "rust-suites": { "app": { "binary-path": "/t/app", "testcases": tests } } });
            selected(&list).unwrap().args
        };
        let only = args(json!({ "fast": no(false, "ignored"), "slow": yes(true) }));
        assert_eq!(only, ["slow", "--exact", "--include-ignored"]);
        assert_eq!(args(json!({ "slow": yes(true) })), ["--include-ignored"], "only, and all tests are ignored ones");
        assert_eq!(args(json!({ "fast": yes(false), "slow": yes(true) })), ["--include-ignored"], "all");
        let all = args(json!({ "fast": no(false, "expression"), "slow": yes(true) }));
        assert_eq!(all, ["slow", "--exact", "--include-ignored"], "all, with a filter");
        assert!(args(json!({ "fast": yes(false), "slow": no(true, "ignored") })).is_empty(), "default");
        let default =
            args(json!({ "fast": yes(false), "other": no(false, "expression"), "slow": no(true, "ignored") }));
        assert_eq!(default, ["fast", "--exact"], "default, with a filter");
    }

    #[tokio::test]
    async fn the_build_gets_the_environment_of_the_configuration() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/main.rs"), "fn main() {}\n").unwrap();
        let manifest = "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n";
        std::fs::write(dir.path().join("Cargo.toml"), manifest).unwrap();
        let target = dir.path().join("elsewhere");
        let env = BTreeMap::from([("CARGO_TARGET_DIR".to_owned(), target.to_string_lossy().into_owned())]);
        let (args, filter) = (["build".to_owned()], CargoFilter::default());
        let program = build(dir.path(), &args, &env, &filter, &Default::default(), |_| {}).await.unwrap();
        assert!(program.starts_with(&target), "{program:?}");
    }

    /// The default filter of a nextest profile, which `NEXTEST_PROFILE` names.
    #[cfg(unix)]
    #[tokio::test]
    async fn nextest_lists_with_the_environment_of_the_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let cargo = dir.path().join("cargo");
        let list = |test: &str| {
            let tests = json!({ test: { "ignored": false, "filter-match": { "status": "matches" } },
                "left out": { "ignored": false, "filter-match": { "status": "mismatch", "reason": "default-filter" } } });
            json!({ "rust-suites": { "app": { "binary-path": "/t/app", "testcases": tests } } })
        };
        std::fs::write(dir.path().join("ci"), list("of_ci").to_string()).unwrap();
        std::fs::write(dir.path().join("default"), list("of_default").to_string()).unwrap();
        ide_core::script::write_executable_script(&cargo, "#!/bin/sh\ncat \"${NEXTEST_PROFILE:-default}\"\n");
        let env = BTreeMap::from([("NEXTEST_PROFILE".to_owned(), "ci".to_owned())]);
        let found = nextest_selection_of(&cargo, dir.path(), &[], &env, &Default::default()).await.unwrap();
        assert_eq!(found.args, ["of_ci", "--exact"]);
    }

    /// As cargo starts rustc or nextest a test binary that hangs.
    #[cfg(unix)]
    #[tokio::test]
    async fn stopping_while_nextest_lists_ends_what_cargo_started() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let (cargo, pid) = (dir.path().join("cargo"), dir.path().join("pid"));
        std::fs::write(&cargo, "#!/bin/sh\nsleep 300 &\necho $! > pid.new\nmv pid.new pid\nwait\n").unwrap();
        std::fs::set_permissions(&cargo, std::fs::Permissions::from_mode(0o755)).unwrap();
        let cancel = ide_core::CancellationToken::new();
        let stop = async {
            while !pid.is_file() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            cancel.cancel();
        };
        let env = BTreeMap::new();
        let (answer, ()) = tokio::join!(nextest_selection_of(&cargo, dir.path(), &[], &env, &cancel), stop);
        assert_eq!(answer.unwrap_err().kind, ide_core::error::ErrorKind::Cancelled);
        let pid: libc::pid_t = std::fs::read_to_string(&pid).unwrap().trim().parse().unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        // SAFETY: signal 0 only asks whether the process exists.
        while unsafe { libc::kill(pid, 0) } == 0 {
            assert!(std::time::Instant::now() < end, "{pid} is still running");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }
}
