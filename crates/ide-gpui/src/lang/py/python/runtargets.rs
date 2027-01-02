//! The run targets of a Python file, its tests by pytest node id or unittest name and the `__main__` guard, and the
//! configurations that run them.

use crate::backend::Backend;
use crate::exec::targets::{Kind, Target, ident, indent_of};
use ide_run::RunConfig;
use std::collections::HashSet;
use std::path::Path;

struct Class {
    indent: usize,
    name: String,
    test: bool,
}

/// Whether a class with `bases` is a unittest `TestCase`: a base ending in `TestCase`, or one of the
/// classes of the file already known to be one (`unittest`).
fn is_test_case(bases: &str, unittest: &HashSet<String>) -> bool {
    bases.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|w| w.ends_with("TestCase") || unittest.contains(w))
}

/// A class header: its name and the text of its bases.
fn class_header(t: &str) -> Option<(&str, &str)> {
    let rest = t.strip_prefix("class")?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let rest = rest.trim_start();
    let name = ident(rest)?;
    let after = rest[name.len()..].trim_start();
    let bases = after.strip_prefix('(').map_or("", |b| b.split(')').next().unwrap_or(b));
    Some((name, bases))
}

fn is_main_guard(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("if") else { return false };
    // `#` cannot occur in the guard itself: what follows it is a comment.
    let rest = rest.split('#').next().unwrap_or(rest);
    let rest: String = rest.chars().filter(|c| !c.is_whitespace()).collect();
    rest == "__name__=='__main__':" || rest == "__name__==\"__main__\":"
}

/// Tests (pytest's `test*` functions and `Test*` classes, unittest's `TestCase` subclasses) and the
/// `__main__` guard. A test's path is its classes and its name; a class's its classes.
pub fn targets(text: &str) -> Vec<Target> {
    let mut out = Vec::new();
    let mut classes: Vec<Class> = Vec::new();
    let mut unittest_classes = HashSet::new();
    let in_string = ide_run::python_string_lines(text.lines());
    for (row, line) in text.lines().enumerate() {
        let t = line.trim_start();
        if in_string[row] || t.is_empty() || t.starts_with('#') {
            continue;
        }
        let row = row as u32;
        let indent = indent_of(line);
        while classes.last().is_some_and(|c| c.indent >= indent) {
            classes.pop();
        }
        let inside_tests = classes.iter().all(|c| c.test);
        if let Some((name, bases)) = class_header(t) {
            // pytest collects `Test*` classes; unittest (and Django) any `TestCase` subclass.
            let unittest = is_test_case(bases, &unittest_classes);
            if unittest {
                unittest_classes.insert(name.to_owned());
            }
            let test = (name.starts_with("Test") || unittest) && inside_tests;
            classes.push(Class { indent, name: name.into(), test });
            if test {
                let path: Vec<String> = classes.iter().map(|c| c.name.clone()).collect();
                out.push(Target { row, kind: Kind::Suite, name: name.into(), path });
            }
            continue;
        }
        let def = t.strip_prefix("async").filter(|r| r.starts_with(char::is_whitespace)).map_or(t, str::trim_start);
        if let Some(name) =
            def.strip_prefix("def").filter(|r| r.starts_with(char::is_whitespace)).map(str::trim_start).and_then(ident)
            && name.starts_with("test")
            && inside_tests
        {
            let mut path: Vec<String> = classes.iter().map(|c| c.name.clone()).collect();
            path.push(name.into());
            out.push(Target { row, kind: Kind::Test, name: path.join("."), path });
            continue;
        }
        if indent == 0 && is_main_guard(line) {
            out.push(Target { row, kind: Kind::Main, name: "main".into(), path: Vec::new() });
        }
    }
    out
}

/// A Python file as a whole, for one without a `__main__` block or a test class to run: pytest runs the tests of a test
/// module (`test_*.py`, `*_test.py`), the interpreter runs any other file but a `conftest.py`, which pytest loads.
pub fn whole_file(rel: &str, text: &str) -> Option<Target> {
    let name = Path::new(rel).file_name()?.to_str()?;
    let stem = name.strip_suffix(".py")?;
    let kind = if stem.starts_with("test_") || stem.ends_with("_test") {
        targets(text).iter().any(|t| t.kind == Kind::Test).then_some(Kind::Suite)?
    } else {
        (stem != "conftest").then_some(Kind::Main)?
    };
    Some(Target { row: 0, kind, name: name.to_owned(), path: Vec::new() })
}

/// Whether the target's innermost class is a `TestCase` subclass in `text`.
fn in_unittest_class(text: &str, target: &Target) -> bool {
    let classes =
        if target.kind == Kind::Suite { &target.path[..] } else { &target.path[..target.path.len().saturating_sub(1)] };
    let Some(last) = classes.last() else { return false };
    let mut stack: Vec<Class> = Vec::new();
    let mut unittest_classes = HashSet::new();
    let in_string = ide_run::python_string_lines(text.lines());
    for (line, in_string) in text.lines().zip(in_string) {
        let t = line.trim_start();
        if in_string || t.is_empty() || t.starts_with('#') {
            continue;
        }
        let indent = indent_of(line);
        while stack.last().is_some_and(|c| c.indent >= indent) {
            stack.pop();
        }
        if let Some((name, bases)) = class_header(t) {
            let unittest = is_test_case(bases, &unittest_classes);
            if unittest {
                unittest_classes.insert(name.to_owned());
            }
            stack.push(Class { indent, name: name.into(), test: true });
            if name == last && stack.iter().map(|c| c.name.as_str()).eq(classes.iter().map(String::as_str)) {
                return unittest;
            }
        }
    }
    false
}

/// A module of unittest tests and not pytest's.
pub(crate) fn is_unittest_module(text: &str) -> bool {
    let imports = |module: &str| {
        text.lines().any(|l| {
            let t = l.trim_start();
            [format!("import {module}"), format!("from {module}")].iter().any(|p| {
                t.strip_prefix(p.as_str()).is_some_and(|r| r.is_empty() || r.starts_with([' ', '.', ',', '\t']))
            })
        })
    };
    imports("unittest") && !imports("pytest")
}

/// The module unittest imports the file at `rel` as: dotted from the project folder, or, for a file
/// outside the project (an absolute `rel`), its name in its own folder.
fn unittest_module(rel: &str) -> Option<String> {
    let path = Path::new(rel);
    if ide_core::host_path::is_absolute_anywhere(path) {
        return path.file_stem().map(|s| s.to_string_lossy().into_owned());
    }
    Some(rel.strip_suffix(".py").unwrap_or(rel).replace('/', "."))
}

/// The project folder of `file` at `rel`, else the file's folder.
fn project_of<'a>(file: &'a Path, rel: &str) -> Option<&'a Path> {
    if ide_core::host_path::is_absolute(rel, file) {
        return file.parent();
    }
    file.ancestors().nth(Path::new(rel).components().count())
}

/// The configuration that runs `target` of the Python file `file` (at `rel` in the project); `text`
/// is the file's content. Tests run from the project folder (pytest's rootdir), on `python3`, which
/// the host replaces with the project interpreter at launch (`run_apply_settings`).
pub fn target_config(target: &Target, file: &Path, rel: &str, text: &str) -> Option<RunConfig> {
    let rel = rel.replace('\\', "/");
    let test = target.kind != Kind::Main;
    let (kind, args, cwd) = match target.kind {
        Kind::Main => ("python", vec![file.to_string_lossy().into_owned()], file.parent()?),
        _ if in_unittest_class(text, target) && is_unittest_module(text) => {
            let module = unittest_module(&rel).filter(|_| rel.ends_with(".py"))?;
            let dotted = std::iter::once(module).chain(target.path.iter().cloned()).collect::<Vec<_>>().join(".");
            ("unittest", vec!["-m".into(), "unittest".into(), dotted], project_of(file, &rel)?)
        }
        _ => {
            let id = std::iter::once(rel.clone()).chain(target.path.iter().cloned()).collect::<Vec<_>>().join("::");
            ("pytest", vec!["-m".into(), "pytest".into(), id], project_of(file, &rel)?)
        }
    };
    let short = target.path.last().cloned().unwrap_or_else(|| target.name.clone());
    Some(RunConfig {
        id: format!("gutter:{rel}:{}", if test { target.path.join("::") } else { "main".into() }),
        name: if test { short } else { file.file_name()?.to_string_lossy().into_owned() },
        kind: kind.into(),
        command: if cfg!(windows) { "python" } else { "python3" }.into(),
        args,
        cwd: Some(cwd.to_path_buf().into()),
        env: Default::default(),
        // The host puts the project interpreter in.
        detected: test,
        is_test: test,
        debug_adapter: Some("debugpy".into()),
        allow_parallel: false,
        extras: ide_run::RunExtras {
            module: test.then(|| file.parent().map(ide_core::ipc_path::to_ipc)).flatten(),
            ..Default::default()
        },
    })
}

/// The file and the test path of a gutter test configuration (`gutter:{rel}:{Class::test}`).
fn gutter_test(config: &RunConfig) -> Option<(String, Vec<String>)> {
    let rest = config.id.strip_prefix("gutter:")?;
    let at = rest.find(".py:")? + 3;
    let names: Vec<String> = rest[at + 1..].split("::").map(str::to_owned).collect();
    (config.is_test && names.iter().all(|n| !n.is_empty())).then(|| (rest[..at].to_owned(), names))
}

/// A gutter test run on the Default test runner of Settings › Python › Testing: `unittest` runs a
/// test of a class by its dotted name, `pytest` by its node id; `auto` keeps what the file asks for
/// (unittest for a module of TestCase tests). A function outside a class stays with pytest.
pub fn with_test_runner(mut config: RunConfig, runner: &str) -> RunConfig {
    let Some((rel, names)) = gutter_test(&config) else { return config };
    match (runner, config.kind.as_str()) {
        ("unittest", "pytest") if names.len() >= 2 => {
            let Some(module) = unittest_module(&rel) else { return config };
            let dotted = std::iter::once(module).chain(names).collect::<Vec<_>>().join(".");
            (config.kind, config.args) = ("unittest".into(), vec!["-m".into(), "unittest".into(), dotted]);
        }
        ("pytest", "unittest") => {
            let id = std::iter::once(rel).chain(names).collect::<Vec<_>>().join("::");
            (config.kind, config.args) = ("pytest".into(), vec!["-m".into(), "pytest".into(), id]);
        }
        _ => {}
    }
    config
}

/// Settings › Python › Testing › Default test runner of the project.
pub fn test_runner(backend: &Backend) -> String {
    backend.effective().languages.python.test_runner
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use std::path::PathBuf;

    fn summary(t: &[Target]) -> Vec<(u32, Kind, String)> {
        t.iter().map(|t| (t.row, t.kind, t.path.join("::"))).collect()
    }

    #[test]
    fn pytest_and_unittest_targets_carry_their_classes() {
        let text = "import unittest\n\nclass TestCalc:\n    def test_add(self):\n        pass\n\n    class TestNested:\n        async def test_deep(self):\n            pass\n\n    def helper(self):\n        pass\n\ndef test_top():\n    pass\n\nclass Stock(unittest.TestCase):\n    def test_take(self):\n        pass\n\nclass Helper:\n    def test_not_collected(self):\n        pass\n\nif __name__ == '__main__':\n    unittest.main()\n";
        assert_eq!(
            summary(&targets(text)),
            [
                (2, Kind::Suite, "TestCalc".into()),
                (3, Kind::Test, "TestCalc::test_add".into()),
                (6, Kind::Suite, "TestCalc::TestNested".into()),
                (7, Kind::Test, "TestCalc::TestNested::test_deep".into()),
                (13, Kind::Test, "test_top".into()),
                (16, Kind::Suite, "Stock".into()),
                (17, Kind::Test, "Stock::test_take".into()),
                (24, Kind::Main, "".into()),
            ]
        );
    }

    #[test]
    fn a_test_runs_by_its_node_id_or_unittest_name_from_the_project() {
        let pytest = "class TestX:\n    def test_add(self):\n        pass\n\ndef test_add():\n    pass\n";
        let found = targets(pytest);
        let file = Path::new("/p/tests/test_x.py");
        let method = target_config(&found[1], file, "tests/test_x.py", pytest).unwrap();
        let python = if cfg!(windows) { "python" } else { "python3" };
        assert_eq!((method.kind.as_str(), method.command.as_str()), ("pytest", python));
        assert_eq!(method.args, ["-m", "pytest", "tests/test_x.py::TestX::test_add"]);
        assert_eq!(method.cwd.unwrap().0, Path::new("/p"));
        assert_eq!(method.extras.module.as_deref(), Some("/p/tests"), "the interpreter is looked up from the file");
        assert_eq!(method.debug_adapter.as_deref(), Some("debugpy"));
        assert!(method.is_test && method.detected);
        let class = target_config(&found[0], file, "tests/test_x.py", pytest).unwrap();
        assert_eq!(class.args[2], "tests/test_x.py::TestX");
        let top = target_config(&found[2], file, "tests/test_x.py", pytest).unwrap();
        assert_eq!(top.args[2], "tests/test_x.py::test_add");
        assert_ne!(top.id, method.id);

        let unittest =
            "import unittest\n\nclass StockTest(unittest.TestCase):\n    def test_take(self):\n        pass\n";
        let found = targets(unittest);
        let c = target_config(&found[1], Path::new("/p/tests/test_stock.py"), "tests/test_stock.py", unittest).unwrap();
        assert_eq!(c.kind, "unittest");
        assert_eq!(c.args, ["-m", "unittest", "tests.test_stock.StockTest.test_take"]);
        // A TestCase in a pytest module runs under pytest, which collects it too.
        let mixed = format!("import pytest\n{unittest}");
        let found = targets(&mixed);
        assert_eq!(target_config(&found[1], Path::new("/p/t.py"), "t.py", &mixed).unwrap().kind, "pytest");

        let main = targets("def main():\n    pass\n\nif __name__ == \"__main__\":\n    main()\n");
        let c = target_config(&main[0], Path::new("/p/src/app.py"), "src/app.py", "").unwrap();
        assert_eq!((c.kind.as_str(), c.args[0].as_str(), c.is_test), ("python", "/p/src/app.py", false));
        assert_eq!(c.cwd.unwrap().0, Path::new("/p/src"));
    }

    #[test]
    fn a_unittest_test_outside_the_project_runs_as_a_module_of_its_folder() {
        let unittest =
            "import unittest\n\nclass StockTest(unittest.TestCase):\n    def test_take(self):\n        pass\n";
        let found = targets(unittest);
        let folder = if cfg!(windows) { r"C:\elsewhere\checks" } else { "/elsewhere/checks" };
        let file = Path::new(folder).join("test_stock.py");
        let c = target_config(&found[1], &file, &file.to_string_lossy(), unittest).unwrap();
        assert_eq!(c.args, ["-m", "unittest", "test_stock.StockTest.test_take"]);
        assert_eq!(c.cwd.as_ref().unwrap().0, Path::new(folder));
        let pytest = with_test_runner(c, "pytest");
        let back = with_test_runner(pytest, "unittest");
        assert_eq!(back.args, ["-m", "unittest", "test_stock.StockTest.test_take"]);
    }

    #[test]
    fn a_unittest_class_through_a_project_base_keeps_its_targets() {
        let text = "import unittest\n\nclass Base(unittest.TestCase):\n    pass\n\nclass Orders(Base):\n    def test_total(self):\n        pass\n";
        let found = targets(text);
        assert_eq!(
            summary(&found),
            [
                (2, Kind::Suite, "Base".into()),
                (5, Kind::Suite, "Orders".into()),
                (6, Kind::Test, "Orders::test_total".into())
            ]
        );
        let c = target_config(&found[2], Path::new("/p/test_orders.py"), "test_orders.py", text).unwrap();
        assert_eq!(c.args, ["-m", "unittest", "test_orders.Orders.test_total"]);
    }

    #[test]
    fn the_text_of_a_string_ends_no_test_class() {
        let text = "class TestSql:\n    def test_a(self):\n        q = \"\"\"\nSELECT 1\ndef test_no(): ...\n\"\"\"\n    def test_b(self):\n        pass\n";
        let found = targets(text);
        let paths: Vec<String> = found.iter().map(|t| t.path.join("::")).collect();
        assert_eq!(paths, ["TestSql", "TestSql::test_a", "TestSql::test_b"]);
    }

    #[test]
    fn a_file_without_a_main_block_runs_as_a_whole() {
        let run = |rel: &str, text: &str| {
            let target = whole_file(rel, text)?;
            let c = target_config(&target, &Path::new("/p").join(rel), rel, text)?;
            Some((c.kind, c.args.last().cloned().unwrap_or_default(), c.name))
        };
        let said = |kind: &str, arg: PathBuf, name: &str| {
            Some((kind.to_owned(), arg.to_string_lossy().into_owned(), name.to_owned()))
        };
        assert_eq!(run("jobs/loop.py", "print(1)\n"), said("python", Path::new("/p").join("jobs/loop.py"), "loop.py"));
        let test = "def test_a():\n    pass\n";
        assert_eq!(run("tests/test_a.py", test), said("pytest", "tests/test_a.py".into(), "test_a.py"));
        assert_eq!(run("tests/test_a.py", "import os\n"), None);
        assert_eq!(run("tests/conftest.py", ""), None);
        assert_eq!(run("notes.txt", "print(1)\n"), None);
    }

    #[test]
    fn a_main_guard_with_a_trailing_comment_is_a_target() {
        let found = targets("if __name__ == \"__main__\":  # pragma: no cover\n    main()\n");
        assert_eq!(summary(&found), [(0, Kind::Main, "".into())]);
        assert!(!is_main_guard("if __name__ == '__main__' or x:"));
    }

    #[test]
    fn the_default_test_runner_decides_how_a_gutter_test_runs() {
        let file = Path::new("/p/tests/test_calc.py");
        let text = "import unittest\n\nclass CalcTest(unittest.TestCase):\n    def test_add(self):\n        pass\n\ndef test_free():\n    pass\n";
        let found = targets(text);
        let config = |name: &str| {
            target_config(found.iter().find(|t| t.name == name).unwrap(), file, "tests/test_calc.py", text).unwrap()
        };
        let auto = config("CalcTest.test_add");
        assert_eq!(with_test_runner(auto.clone(), "auto"), auto);
        let pytest = with_test_runner(auto.clone(), "pytest");
        assert_eq!(
            (pytest.kind.as_str(), pytest.args[2].as_str()),
            ("pytest", "tests/test_calc.py::CalcTest::test_add")
        );
        let back = with_test_runner(pytest, "unittest");
        assert_eq!((back.kind.as_str(), back.args[2].as_str()), ("unittest", "tests.test_calc.CalcTest.test_add"));
        let free = config("test_free");
        assert_eq!(with_test_runner(free.clone(), "unittest"), free, "a function stays with pytest");
        let suite = with_test_runner(config("CalcTest"), "pytest");
        assert_eq!(suite.args[2], "tests/test_calc.py::CalcTest");
    }
}
