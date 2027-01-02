//! What a test needs from the machine, for the tests of every crate: a test without it skips itself, says so, and
//! leaves a row for `scripts/skip-report.sh`. libtest and nextest would both call it passed.
//!
//! `OPENIDEA_TEST_HAS=svn,jdk` promises that the machine has these: a test that misses one fails. `*` promises
//! everything, and so does `OPENIDEA_TEST_NO_SKIP=1`.

use std::ffi::OsString;
use std::io::Write as _;
use std::path::{Path, PathBuf};

/// What the machine has, by the names of the needs, separated by commas.
pub const HAS: &str = "OPENIDEA_TEST_HAS";
/// Set where no test may skip itself.
pub const NO_SKIP: &str = "OPENIDEA_TEST_NO_SKIP";
/// The file that gets a JSON row for each skip. Without it only a run of nextest leaves one, in `target/test-skips`.
pub const LOG: &str = "OPENIDEA_SKIP_LOG";

/// Says that the calling test does not run because the machine lacks `need`, a short name such as `svn`; `why` is for
/// people. The caller then returns. Fails the test where the run promises `need`.
#[track_caller]
pub fn skipped(need: &str, why: &str) {
    let has = std::env::var(HAS).unwrap_or_default();
    let no_skip = std::env::var_os(NO_SKIP).is_some();
    assert!(!promised(need, &has, no_skip), "{why}, and this run promises {need} ({HAS}, {NO_SKIP})");
    let at = std::panic::Location::caller();
    // libtest names the thread after the test, except with one test thread.
    let test = std::env::var("NEXTEST_TEST_NAME")
        .ok()
        .or_else(|| std::thread::current().name().filter(|n| *n != "main").map(str::to_owned))
        .unwrap_or_else(|| format!("{}:{}", at.file(), at.line()));
    let exe = std::env::current_exe().unwrap_or_default();
    // Past the test harness, which keeps what a passing test prints to itself.
    writeln!(std::io::stderr(), "SKIPPED {test}: {why}").ok();
    if let Some(log) = log_file(std::env::var_os(LOG), std::env::var("NEXTEST_RUN_ID").ok(), &exe)
        && let Err(e) = append(&log, &row(need, why, &test, &binary(&exe)))
    {
        // A lost row would make the report claim more than was tested.
        panic!("the skip of {test} was not written to {}: {e}", log.display());
    }
}

/// The program `name` where the app would find it, else `None` after [`skipped`].
#[track_caller]
pub fn program(name: &str) -> Option<PathBuf> {
    found(name, crate::process::find_executable(name, &crate::tool_path::search_path()))
}

/// The program `name` on this process's `PATH`, for a test that starts it by name, else `None` after [`skipped`].
#[track_caller]
pub fn on_path(name: &str) -> Option<PathBuf> {
    found(name, crate::process::find_executable(name, &std::env::var_os("PATH").unwrap_or_default()))
}

/// Whether `program args` succeeds, which shows that `need` is there; [`skipped`] where it does not.
#[track_caller]
pub fn works(need: &str, program: &str, args: &[&str]) -> bool {
    // By its path: `Command` finds no `.cmd` and `.bat` on Windows.
    let at = crate::process::find_executable(program, &std::env::var_os("PATH").unwrap_or_default());
    let ok = at.is_some_and(|at| std::process::Command::new(at).args(args).output().is_ok_and(|o| o.status.success()));
    if !ok {
        skipped(need, &format!("`{program} {}` does not run here", args.join(" ")));
    }
    ok
}

/// The JDK of `JAVA_HOME`, else `None` after [`skipped`].
#[track_caller]
pub fn java_home() -> Option<PathBuf> {
    let home = std::env::var_os("JAVA_HOME").map(PathBuf::from).filter(|h| h.join("bin").is_dir());
    if home.is_none() {
        skipped("jdk", "JAVA_HOME names no JDK");
    }
    home
}

/// The environment variable `name` that says where `need` is (a server's address, say), else `None` after [`skipped`].
#[track_caller]
pub fn variable(name: &str, need: &str) -> Option<String> {
    let value = std::env::var(name).ok().filter(|v| !v.is_empty());
    if value.is_none() {
        skipped(need, &format!("{name} is not set"));
    }
    value
}

/// Returns from the test, after [`skipped`], unless every program is on the `PATH`: `require!("dlv", "go");`.
#[macro_export]
macro_rules! require {
    ($($name:expr),+ $(,)?) => {
        $(if $crate::needs::on_path($name).is_none() {
            return;
        })+
    };
}

#[track_caller]
fn found(name: &str, at: Option<PathBuf>) -> Option<PathBuf> {
    let at = at.filter(|at| !is_empty_proxy(at));
    if at.is_none() {
        skipped(name, &format!("{name} is not installed"));
    }
    at
}

/// Whether `program` is a proxy of rustup for a component the toolchain lacks: rustup puts `rust-analyzer` into
/// `~/.cargo/bin` in any case, and it fails when it is started. Other programs may lie beside rustup, as in `/usr/bin`,
/// and know no `--version`; a proxy is rustup itself by another name: a link, or a copy where links are not allowed.
fn is_empty_proxy(program: &Path) -> bool {
    let rustup = program.with_file_name(format!("rustup{}", std::env::consts::EXE_SUFFIX));
    let size = |path: &Path| std::fs::metadata(path).ok().map(|m| m.len());
    let is_proxy = size(&rustup).is_some_and(|rustup| size(program) == Some(rustup));
    is_proxy && !std::process::Command::new(program).arg("--version").output().is_ok_and(|o| o.status.success())
}

fn promised(need: &str, has: &str, no_skip: bool) -> bool {
    no_skip || has.split(',').map(str::trim).any(|h| h == "*" || h == need)
}

fn log_file(set: Option<OsString>, nextest_run: Option<String>, exe: &Path) -> Option<PathBuf> {
    set.filter(|p| !p.is_empty()).map(PathBuf::from).or_else(|| {
        // Cargo marks its target folder with this file; where in it a test binary is depends on cargo's version.
        let target = exe.ancestors().find(|p| p.join("CACHEDIR.TAG").is_file())?;
        Some(target.join("test-skips").join(format!("{}.jsonl", nextest_run?)))
    })
}

/// `<package>:<target>` of a test binary, whose file name ends with cargo's hash.
fn binary(exe: &Path) -> String {
    let stem = exe.file_stem().unwrap_or_default().to_string_lossy();
    let target = stem.rsplit_once('-').map_or(&*stem, |(name, _)| name);
    match std::env::var("CARGO_PKG_NAME") {
        Ok(package) if package.replace('-', "_") == target => format!("{package}:lib"),
        Ok(package) => format!("{package}:{target}"),
        Err(_) => target.to_owned(),
    }
}

fn row(need: &str, why: &str, test: &str, binary: &str) -> String {
    serde_json::json!({ "need": need, "why": why, "test": test, "binary": binary }).to_string() + "\n"
}

/// One write on an append handle: the rows of parallel tests and processes do not mix.
fn append(log: &Path, row: &str) -> std::io::Result<()> {
    if let Some(dir) = log.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::OpenOptions::new().create(true).append(true).open(log)?.write_all(row.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Output};

    #[test]
    fn a_promise_names_needs_or_is_everything() {
        assert!(promised("svn", "jdk, svn", false));
        assert!(!promised("svn", "svnserve,jdk", false));
        assert!(!promised("svn", "", false));
        assert!(promised("svn", "*", false));
        assert!(promised("svn", "", true));
    }

    #[cfg(unix)]
    #[test]
    fn only_a_link_to_rustup_is_a_proxy_of_it() {
        let dir = tempfile::tempdir().unwrap();
        let (bin, lib) = (dir.path().join("bin"), dir.path().join("lib"));
        std::fs::create_dir(&bin).unwrap();
        std::fs::create_dir(&lib).unwrap();
        // Of its components only cargo is installed.
        let rustup = "#!/bin/sh\ncase \"$0\" in */cargo) exit 0 ;; *) exit 1 ;; esac\n";
        crate::script::write_executable_script(&bin.join("rustup"), rustup);
        for name in ["rust-analyzer", "cargo"] {
            std::os::unix::fs::symlink("rustup", bin.join(name)).unwrap();
        }
        std::fs::hard_link(bin.join("rustup"), bin.join("rustfmt")).unwrap();
        // A distribution has rustup and Go in one folder, and Go knows no `--version`.
        crate::script::write_executable_script(&lib.join("go"), "#!/bin/sh\n[ \"$1\" = version ]\n");
        std::os::unix::fs::symlink("../lib/go", bin.join("go")).unwrap();
        let empty = |name: &str| is_empty_proxy(&bin.join(name));
        assert!(!empty("go"), "a program of its own, whatever it makes of --version");
        assert!(empty("rust-analyzer") && empty("rustfmt"));
        assert!(!empty("cargo"));
    }

    #[test]
    fn nextest_gets_a_log_in_the_target_folder_and_the_variable_comes_first() {
        let target = tempfile::tempdir().unwrap();
        std::fs::write(target.path().join("CACHEDIR.TAG"), "").unwrap();
        let exe = target.path().join("debug/deps/git-0123456789abcdef");
        let own = target.path().join("test-skips/run.jsonl");
        assert_eq!(log_file(None, None, &exe), None);
        assert_eq!(log_file(None, Some("run".into()), &exe), Some(own));
        assert_eq!(log_file(Some("/l".into()), Some("run".into()), &exe), Some("/l".into()));
    }

    #[test]
    fn rows_of_parallel_writers_do_not_mix() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("new/skips.jsonl");
        std::thread::scope(|s| {
            for n in 0..8 {
                let log = &log;
                s.spawn(move || {
                    for _ in 0..50 {
                        append(log, &row("svn", "a \"reason\"\nof two lines", &format!("test{n}"), "crate:lib"))
                            .unwrap();
                    }
                });
            }
        });
        let text = std::fs::read_to_string(&log).unwrap();
        assert_eq!(text.lines().count(), 400);
        for line in text.lines() {
            let row: serde_json::Value = serde_json::from_str(line).unwrap();
            assert_eq!(row["need"], "svn");
        }
    }

    /// The test the two below start in a process of its own, where they can set its environment.
    #[test]
    #[ignore = "helper process, not a test"]
    fn needs_a_missing_program() {
        require!("openidea-no-such-program");
        unreachable!("the program exists");
    }

    fn run(vars: &[(&str, &str)], log: &Path) -> Output {
        Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "needs::tests::needs_a_missing_program"])
            .env_remove(HAS)
            .env_remove(NO_SKIP)
            .env_remove("NEXTEST_TEST_NAME")
            .env(LOG, log)
            .envs(vars.iter().copied())
            .output()
            .unwrap()
    }

    #[test]
    fn a_skip_passes_is_printed_and_logged() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("skips.jsonl");
        let out = run(&[(HAS, "svn")], &log);
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "{out:?}");
        let why = "openidea-no-such-program is not installed";
        assert!(err.contains(why) && err.contains("SKIPPED "), "{err}");
        let row: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&log).unwrap()).unwrap();
        assert_eq!((&row["need"], &row["why"]), (&"openidea-no-such-program".into(), &why.into()));
        assert!(row["binary"].as_str().unwrap().contains("ide"), "{row}");
    }

    #[test]
    fn a_promised_need_fails_the_test_and_logs_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("skips.jsonl");
        for vars in [[(HAS, "svn,openidea-no-such-program")], [(HAS, "*")], [(NO_SKIP, "1")]] {
            let out = run(&vars, &log);
            assert!(!out.status.success(), "{vars:?}: {out:?}");
            assert!(!log.exists());
        }
    }
}
