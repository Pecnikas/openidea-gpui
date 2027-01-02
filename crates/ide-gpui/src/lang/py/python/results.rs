//! The results of pytest, unittest and doctest runs, and the arguments that run the failed tests again.

use super::runtargets::targets;
use ide_run::RunConfig;
use std::path::Path;

/// A pytest run reports a line per test only with `-v`: added when nothing after `pytest` chooses the
/// verbosity.
pub fn pytest_verbose(mut config: RunConfig) -> RunConfig {
    let is_pytest = |a: &str| {
        let name = a.rsplit(['/', '\\']).next().unwrap_or(a);
        name == "pytest" || name == "pytest.exe"
    };
    let command = std::iter::once(config.command.as_str()).chain(config.args.iter().map(String::as_str));
    let Some(at) = command.clone().position(is_pytest) else { return config };
    // A `pytest` after a script is that script's own argument.
    if config.args.iter().take(at).any(|a| a.ends_with(".py")) {
        return config;
    }
    let chosen = command.skip(at + 1).any(|a| {
        let short = a.len() > 1 && a.starts_with('-') && a[1..].chars().all(|c| c == 'v' || c == 'q');
        short || matches!(a, "--verbose" | "--quiet") || a.starts_with("--verbosity")
    });
    if !chosen {
        config.args.push("-v".into());
    }
    config
}

/// Where the test (or class) at `path` of a pytest tree is declared: `[file.py, Class…, test, [case]]`
/// opens the `def` in the file, `[file.py]` the file. `cwd` is the run's folder the paths are relative to.
pub fn pytest_declaration(path: &[String], cwd: &str) -> Option<crate::exec::links::FileTarget> {
    let file = path.first().filter(|f| f.ends_with(".py"))?;
    let names: Vec<&str> = path[1..].iter().map(String::as_str).filter(|p| !p.starts_with('[')).collect();
    let line = (!names.is_empty())
        .then(|| std::fs::read_to_string(Path::new(cwd).join(file)).ok())
        .flatten()
        .and_then(|text| {
            targets(&text).into_iter().find(|t| t.path.iter().map(String::as_str).eq(names.iter().copied()))
        })
        .map(|t| t.row + 1);
    Some(crate::exec::links::FileTarget { path: file.clone(), line, col: None, by_name: false })
}

/// Whether the pytest result at `leaf` belongs to the gutter target `path` as one of its tests: a class
/// covers its methods and a parametrized test its cases (`[file.py, Class, test, [case]]`).
pub fn pytest_group_of(leaf: &[String], path: &[String]) -> bool {
    leaf.first().is_some_and(|f| f.ends_with(".py"))
        && !path.is_empty()
        && (path.len()..leaf.len()).any(|k| leaf[..k].ends_with(path))
}

/// Whether the test result at `leaf` belongs to the gutter target `path` of the Python file `file` (relative to
/// the project, else absolute): a pytest node id names the file relative to the run's folder, a unittest record
/// its module; the names after it start with the target's, so a class covers its tests and a test its cases.
pub fn result_of_target(leaf: &[String], file: &str, path: &[String]) -> bool {
    let Some((first, names)) = leaf.split_first() else { return false };
    let file = file.replace('\\', "/");
    let same = if first.ends_with(".py") {
        let first = first.replace('\\', "/");
        file == first || file.ends_with(&format!("/{first}"))
    } else {
        let module = file.strip_suffix(".py").unwrap_or(&file).replace('/', ".");
        module == *first || module.ends_with(&format!(".{first}"))
    };
    same && !path.is_empty() && names.starts_with(path)
}

/// What the IDE's reporters print before each record; the test tree reads these lines, the console hides them.
pub const RECORD_MARK: &str = "@@openidea:test@@";
const UNITTEST_REPORTER: &str = include_str!("../../../../data/unittestReporter.py");
const DOCTEST_REPORTER: &str = include_str!("../../../../data/doctestReporter.py");
const UNITTEST_VAR: &str = "OPENIDEA_UNITTEST_REPORTER";
const DOCTEST_VAR: &str = "OPENIDEA_DOCTEST_REPORTER";

/// Index of `-m module` in `args`, or of the reporter's `-c <bootstrap>` that took its place.
fn module_at(args: &[String], module: &str) -> Option<usize> {
    let var = if module == "unittest" { UNITTEST_VAR } else { DOCTEST_VAR };
    // What follows the script is the script's own arguments.
    let end = args.iter().position(|a| a.ends_with(".py")).unwrap_or(args.len());
    args[..end].windows(2).position(|w| (w[0] == "-m" && w[1] == module) || (w[0] == "-c" && w[1].contains(var)))
}

/// Whether the run is `python -m unittest` or `python -m doctest`, which report through the IDE's reporters.
pub fn reports_records(config: &RunConfig) -> bool {
    matches!(config.kind.as_str(), "unittest" | "doctest")
        || module_at(&config.args, "unittest").is_some()
        || module_at(&config.args, "doctest").is_some()
}

/// `config` with `-m unittest` (`-m doctest`) replaced by the IDE's reporter, which runs unittest's
/// (doctest's) own main program with the same arguments and also prints a record per test. The
/// reporter's source travels in an environment variable, so the command line stays short.
pub fn with_reporter(mut config: RunConfig) -> RunConfig {
    for (module, var, source) in
        [("unittest", UNITTEST_VAR, UNITTEST_REPORTER), ("doctest", DOCTEST_VAR, DOCTEST_REPORTER)]
    {
        if let Some(at) = module_at(&config.args, module).filter(|&at| config.args[at] == "-m") {
            let bootstrap = format!("import os; exec(os.environ.pop(\"{var}\"))");
            config.args.splice(at..at + 2, ["-c".to_owned(), bootstrap]);
            config.env.insert(var.to_owned(), source.to_owned());
            break;
        }
    }
    config
}

#[derive(serde::Deserialize)]
struct Record {
    path: Vec<String>,
    status: String,
    ms: Option<f64>,
    file: Option<String>,
    line: Option<u32>,
    col: Option<u32>,
    error: Option<String>,
}

/// The records of the IDE's reporters: a result per test, its
/// declaration (`file`, else the path's first element) and its failure text.
#[derive(Default)]
pub struct RecordsParser;

impl crate::testing::testtree::LineParser for RecordsParser {
    fn feed(&mut self, line: &str) -> Vec<crate::testing::testtree::Event> {
        use crate::testing::testtree::{Event, Status};
        let Some(at) = line.find(RECORD_MARK) else { return Vec::new() };
        let Ok(r) = serde_json::from_str::<Record>(&line[at + RECORD_MARK.len()..]) else { return Vec::new() };
        if r.path.is_empty() {
            return Vec::new();
        }
        let status = match r.status.as_str() {
            "passed" => Status::Passed,
            "skipped" => Status::Skipped,
            _ => Status::Failed,
        };
        let mut events = vec![Event::Result { path: r.path.clone(), status, ms: r.ms }];
        let file = r.file.or_else(|| (r.path.len() > 1).then(|| r.path[0].clone()));
        if let (Some(line), Some(file)) = (r.line, file) {
            let target = crate::exec::links::FileTarget { path: file, line: Some(line), col: r.col, by_name: false };
            events.push(Event::Location { path: r.path.clone(), target });
        }
        for text in r.error.iter().flat_map(|e| e.split('\n')) {
            events.push(Event::Output { path: r.path.clone(), line: text.to_owned() });
        }
        events
    }
}

/// Drops the reporters' record lines from a run's console output, which arrives in arbitrary chunks:
/// a partial line that may still become a record waits for the rest.
#[derive(Default)]
pub struct RecordFilter {
    pending: String,
}

impl RecordFilter {
    pub fn filter(&mut self, text: &str) -> String {
        self.pending.push_str(text);
        let mut out = String::new();
        while let Some(end) = self.pending.find('\n') {
            let line: String = self.pending.drain(..=end).collect();
            if !line.contains(RECORD_MARK) {
                out.push_str(&line);
            }
        }
        let partial = self.pending.trim_start_matches('\r');
        if !partial.contains(RECORD_MARK) && !RECORD_MARK.starts_with(partial) {
            out.push_str(&std::mem::take(&mut self.pending));
        }
        out
    }
}

/// The dotted module of a file, as the doctest reporter imports it: `pkg/calc.py` is `pkg.calc`.
fn module_of(file: &str) -> String {
    let stem = file.strip_suffix(".py").unwrap_or(file);
    let stem = stem.strip_suffix("/__init__").or_else(|| (stem == "__init__").then_some("")).unwrap_or(stem);
    stem.replace('/', ".")
}

/// The arguments of a unittest or doctest run that runs only the tests at `failed` (tree paths), or
/// `None` when it is neither. unittest: a `-k` pattern per test in place of the run's own, matching exactly
/// the whole id (`[m*]odule.Class.test`: a pattern without `*` would match any id containing it); a failed
/// class or module fixture runs all of its tests (`module.Class.*`). doctest: `file::Object` per object, the
/// whole file for its module docstring, the run's options kept.
pub fn rerun_args(args: &[String], failed: &[&Vec<String>]) -> Option<Vec<String>> {
    if module_at(args, "unittest").is_some() {
        let mut kept = Vec::new();
        let mut i = 0;
        while i < args.len() {
            if args[i] == "-k" {
                i += 1;
            } else if !args[i].starts_with("-k") {
                kept.push(args[i].clone());
            }
            i += 1;
        }
        let mut ids: Vec<String> = Vec::new();
        for p in failed {
            let id = p.iter().take(3).cloned().collect::<Vec<_>>().join(".");
            let id = match id.chars().next() {
                _ if p.len() < 3 => format!("{id}.*"),
                Some(first) => format!("[{first}*]{}", &id[first.len_utf8()..]),
                None => continue,
            };
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        kept.extend(ids.into_iter().flat_map(|id| ["-k".to_owned(), id]));
        return Some(kept);
    }
    let at = module_at(args, "doctest")?;
    let is_module = |file: &str, owner: &str| format!(".{}", module_of(file)).ends_with(&format!(".{owner}"));
    let targets: Vec<String> = failed
        .iter()
        .filter_map(|p| {
            let file = p.first()?;
            Some(match p.get(1) {
                Some(owner) if !is_module(file, owner) => format!("{file}::{owner}"),
                _ => file.clone(),
            })
        })
        .collect();
    let rest = &args[at + 2..];
    let options = rest.iter().enumerate().filter(|(i, a)| a.starts_with('-') || (*i > 0 && rest[i - 1] == "-o"));
    let whole: Vec<&String> = targets.iter().filter(|t| !t.contains("::")).collect();
    let mut out: Vec<String> = args[..at + 2].to_vec();
    out.extend(options.map(|(_, a)| a.clone()));
    for t in &targets {
        let covered = t.contains("::") && whole.iter().any(|w| t.split("::").next() == Some(w.as_str()));
        if !covered && !out[at + 2..].contains(t) {
            out.push(t.clone());
        }
    }
    Some(out)
}

#[cfg(test)]
pub(super) fn pytest_config(command: &str, args: &[&str]) -> RunConfig {
    RunConfig {
        id: "t".into(),
        name: "t".into(),
        kind: "pytest".into(),
        command: command.into(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        cwd: None,
        env: Default::default(),
        detected: true,
        is_test: true,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn pytest_runs_get_v_unless_they_choose_the_verbosity() {
        let args = |c: &str, a: &[&str]| pytest_verbose(pytest_config(c, a)).args;
        assert_eq!(args("pytest", &[]), ["-v"]);
        assert_eq!(args("python3", &["-m", "pytest", "tests"]), ["-m", "pytest", "tests", "-v"]);
        assert_eq!(args("uv", &["run", "pytest", "-x"]), ["run", "pytest", "-x", "-v"]);
        assert_eq!(args(".venv/bin/pytest", &["-q"]), ["-q"]);
        assert_eq!(args("pytest", &["-vv"]), ["-vv"]);
        assert_eq!(args("pytest", &["--verbosity=2"]), ["--verbosity=2"]);
        assert_eq!(args("python3", &["-v", "-m", "pytest"]), ["-v", "-m", "pytest", "-v"], "python's own -v");
        assert_eq!(args("python3", &["-m", "pytest_cov"]), ["-m", "pytest_cov"]);
        assert_eq!(args("pytest", &["t.py", "-q"]), ["t.py", "-q"], "an option after a test file");
        assert_eq!(args("pytest", &["t.py"]), ["t.py", "-v"]);
        assert_eq!(args("python3", &["tools.py", "pytest"]), ["tools.py", "pytest"], "a script's own argument");
    }

    #[test]
    fn a_pytest_class_or_parametrized_test_covers_its_results() {
        let leaf = |p: &[&str]| p.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let case = leaf(&["t.py", "TestMath", "test_ids", "[x::y]"]);
        assert!(pytest_group_of(&case, &leaf(&["test_ids"])));
        assert!(pytest_group_of(&case, &leaf(&["TestMath"])));
        assert!(pytest_group_of(&case, &leaf(&["TestMath", "test_ids"])));
        assert!(!pytest_group_of(&case, &leaf(&["test_other"])));
        assert!(!pytest_group_of(&case, &case), "the leaf itself is matched by its end");
        assert!(!pytest_group_of(&leaf(&["pkg", "TestSum", "empty"]), &leaf(&["TestSum"])), "pytest only");
    }

    #[test]
    fn a_gutter_target_covers_the_results_of_its_own_file_only() {
        let leaf = |p: &[&str]| p.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let target = leaf(&["TestAPI", "test_fetch"]);
        let private = leaf(&["tests/test_private.py", "TestAPI", "test_fetch", "[bad]"]);
        assert!(!result_of_target(&private, "tests/test_public.py", &target));
        assert!(result_of_target(&private, "tests/test_private.py", &target));
        assert!(result_of_target(&private, "tests/test_private.py", &leaf(&["TestAPI"])));
        assert!(!result_of_target(&private, "tests/test_private.py", &leaf(&["test_fetch"])));
        let from_tests = leaf(&["test_public.py", "TestAPI", "test_fetch"]);
        assert!(result_of_target(&from_tests, "tests/test_public.py", &target), "a run from the tests folder");
        let record = leaf(&["tests.test_public", "TestAPI", "test_fetch"]);
        assert!(result_of_target(&record, "tests/test_public.py", &target));
        assert!(!result_of_target(&record, "tests/test_private.py", &target));
        assert!(result_of_target(&leaf(&["test_public", "TestAPI", "test_fetch"]), "tests/test_public.py", &target));
    }

    #[test]
    fn unittest_and_doctest_runs_go_through_the_reporters() {
        let c = with_reporter(pytest_config("python3", &["-m", "unittest", "discover", "-s", "tests"]));
        assert_eq!(c.args[0], "-c");
        assert!(c.args[1].contains(UNITTEST_VAR) && c.env[UNITTEST_VAR].contains(RECORD_MARK));
        assert_eq!(&c.args[2..], ["discover", "-s", "tests"]);
        assert!(reports_records(&c), "recognised after the replacement too");
        assert_eq!(with_reporter(c.clone()), c);
        let d = with_reporter(pytest_config("python3", &["-m", "doctest", "-v", "calc.py"]));
        assert!(d.args[1].contains(DOCTEST_VAR) && d.env.contains_key(DOCTEST_VAR));
        assert!(!reports_records(&pytest_config("python3", &["-m", "pytest"])));
    }

    #[test]
    fn a_script_s_own_module_options_are_not_rewritten() {
        let script = pytest_config("python3", &["tools.py", "-m", "unittest"]);
        assert!(!reports_records(&script));
        assert_eq!(with_reporter(script.clone()), script);
    }

    #[test]
    fn the_doctest_reporter_runs_text_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("README.txt"), ">>> 1 + 1\n2\n").unwrap();
        let out = std::process::Command::new("python3")
            .args(["-c", DOCTEST_REPORTER, "README.txt"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&out.stdout);
        assert!(out.contains(r#""path": ["README.txt", "README.txt", "1 + 1"], "status": "passed""#), "{out}");
        assert!(out.contains("1 examples, 0 failed"), "{out}");
    }

    #[test]
    fn records_fill_the_tree_and_leave_the_console() {
        use crate::testing::testtree::{Event, LineParser, Status};
        let mut p = RecordsParser;
        let line = format!(
            r#"{RECORD_MARK}{{"path":["tests.test_a","ATest","test_x"],"status":"failed","ms":1.5,"file":"tests/test_a.py","line":7,"error":"Traceback\nAssertionError"}}"#
        );
        let events = p.feed(&line);
        assert!(matches!(&events[0], Event::Result { status: Status::Failed, ms: Some(_), .. }));
        assert!(
            matches!(&events[1], Event::Location { target, .. } if target.path == "tests/test_a.py" && target.line == Some(7))
        );
        assert_eq!(events.len(), 4);
        assert!(p.feed("Ran 1 test in 0.001s").is_empty());

        let mut f = RecordFilter::default();
        let mut out = f.filter("start\n@@open");
        out += &f.filter("idea:test@@{\"path\":[\"a\"]}\nRan 1 te");
        out += &f.filter("st\n");
        assert_eq!(out, "start\nRan 1 test\n");
    }

    #[test]
    fn reruns_select_the_failed_unittest_ids_and_doctest_objects() {
        let args = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let failed = [
            args(&["tests.test_a", "ATest", "test_x"]),
            args(&["tests.test_a", "ATest", "test_x", "(i=1)"]),
            args(&["tests.test_b"]),
        ];
        let failed: Vec<&Vec<String>> = failed.iter().collect();
        let rerun = rerun_args(&args(&["-m", "unittest", "discover", "-k", "old"]), &failed).unwrap();
        assert_eq!(
            rerun,
            args(&["-m", "unittest", "discover", "-k", "[t*]ests.test_a.ATest.test_x", "-k", "tests.test_b.*"])
        );

        let docs = [
            args(&["shop/money.py", "Money.add", "1"]),
            args(&["shop/money.py", "money", "1"]),
            args(&["calc.py", "double", "1"]),
        ];
        let docs: Vec<&Vec<String>> = docs.iter().collect();
        let rerun =
            rerun_args(&args(&["-m", "doctest", "-o", "ELLIPSIS", "-v", "shop/money.py", "calc.py"]), &docs).unwrap();
        assert_eq!(rerun, args(&["-m", "doctest", "-o", "ELLIPSIS", "-v", "shop/money.py", "calc.py::double"]));
        assert_eq!(rerun_args(&args(&["-m", "pytest"]), &docs), None);
    }

    #[test]
    fn a_unittest_rerun_runs_only_the_failed_ids() {
        let dir = tempfile::tempdir().unwrap();
        let case =
            "import unittest\n\nclass C(unittest.TestCase):\n    def test_x(self):\n        print('ran', __name__)\n";
        std::fs::write(dir.path().join("test_api.py"), case).unwrap();
        std::fs::write(dir.path().join("test_other_test_api.py"), case).unwrap();
        let failed = ["test_api".to_owned(), "C".to_owned(), "test_x".to_owned()];
        let args = rerun_args(&["-m".to_owned(), "unittest".to_owned()], &[&failed.to_vec()]).unwrap();
        let out = std::process::Command::new("python3").args(&args).current_dir(dir.path()).output().unwrap();
        let out = String::from_utf8_lossy(&out.stdout);
        assert!(out.lines().any(|l| l == "ran test_api") && !out.contains("test_other_test_api"), "{args:?}: {out}");
    }
}
