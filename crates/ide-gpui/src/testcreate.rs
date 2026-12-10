//! Create Test for Python and Ruby (`pythonCreateTest.ts`, `pythonTests.ts` `pytestStubEdit`, `testNaming.ts`): where
//! the test of a module goes (`tests/` for Python, `spec/` or `test/` mirroring `lib/` and `app/` for Ruby), the
//! pytest or unittest stubs of the functions and methods chosen in a small dialog, written to a new test file or added
//! to the existing one, and the Minitest or RSpec skeleton of a Ruby class.

use crate::dialog;
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::{Path, PathBuf};

/// The test runner Python stubs are written for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PyRunner {
    Pytest,
    Unittest,
}

impl PyRunner {
    /// Settings › Python › Testing › Default test runner; `auto` looks at the project.
    pub fn of(setting: &str, project: &Path) -> Self {
        match setting {
            "unittest" => Self::Unittest,
            "pytest" => Self::Pytest,
            _ if ide_run::uses_pytest(project) => Self::Pytest,
            _ if has_unittest_tests(project) => Self::Unittest,
            _ => Self::Pytest,
        }
    }
}

fn has_unittest_tests(project: &Path) -> bool {
    [project.to_path_buf(), project.join("tests"), project.join("test")].iter().any(|dir| {
        std::fs::read_dir(dir).into_iter().flatten().flatten().take(50).any(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.starts_with("test")
                && name.ends_with(".py")
                && std::fs::read_to_string(e.path()).is_ok_and(|t| t.contains("unittest.TestCase"))
        })
    })
}

/// A function or method a test can be created for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    /// The class of a method.
    pub class: Option<String>,
    pub name: String,
}

impl Member {
    pub fn label(&self) -> String {
        match &self.class {
            Some(c) => format!("{c}.{}", self.name),
            None => self.name.clone(),
        }
    }
}

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// The name a `def` / `async def` / `class` line declares.
fn declared<'a>(line: &'a str, keyword: &str) -> Option<&'a str> {
    let t = line.trim_start();
    let t = if keyword == "def" { t.strip_prefix("async ").unwrap_or(t) } else { t };
    let rest = t.strip_prefix(keyword)?.strip_prefix(' ')?.trim_start();
    let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(rest.len());
    (end > 0).then(|| &rest[..end])
}

/// The public top-level functions and the public methods of top-level classes of a Python module, in file order.
pub fn python_members(text: &str) -> Vec<Member> {
    let mut out = Vec::new();
    let mut class: Option<(String, Option<usize>)> = None;
    for line in text.lines() {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let indent = indent_of(line);
        if indent == 0 {
            class = None;
            if let Some(name) = declared(line, "class") {
                class = Some((name.to_owned(), None));
            } else if let Some(name) = declared(line, "def").filter(|n| !n.starts_with('_')) {
                out.push(Member { class: None, name: name.to_owned() });
            }
            continue;
        }
        let Some((name, body)) = class.as_mut() else { continue };
        let body = *body.get_or_insert(indent);
        if indent == body
            && let Some(method) = declared(line, "def").filter(|n| !n.starts_with('_'))
            && !name.starts_with('_')
        {
            out.push(Member { class: Some(name.clone()), name: method.to_owned() });
        }
    }
    out
}

/// The dotted module of a Python file: its name below the packages (`__init__.py` folders) that hold it.
pub fn python_module(path: &Path) -> String {
    let mut parts = vec![path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()];
    let mut dir = path.parent();
    while let Some(d) = dir.filter(|d| d.join("__init__.py").is_file()) {
        match d.file_name() {
            Some(n) => parts.push(n.to_string_lossy().into_owned()),
            None => break,
        }
        dir = d.parent();
    }
    parts.reverse();
    parts.join(".")
}

/// The folder of the project a file belongs to: the closest one up to `root` with one of `markers`, else `root`.
pub fn project_of(root: &Path, path: &Path, markers: &[&str]) -> PathBuf {
    path.ancestors()
        .skip(1)
        .take_while(|d| d.starts_with(root))
        .find(|d| markers.iter().any(|m| d.join(m).exists()))
        .unwrap_or(root)
        .to_path_buf()
}

pub const PYTHON_MARKERS: &[&str] = &["pyproject.toml", "setup.py", "setup.cfg"];
pub const RUBY_MARKERS: &[&str] = &["Gemfile", "Rakefile", ".rspec", "config.ru"];

/// Where the tests of the Python file `path` go: the project's `tests` (or `test`) folder, the module's subpackages
/// below its top-level package mirrored (`src/shop/db/conn.py` → `tests/db`).
pub fn python_test_dir(project: &Path, path: &Path) -> PathBuf {
    let tests = ["tests", "test"].iter().map(|t| project.join(t)).find(|t| t.is_dir()).unwrap_or(project.join("tests"));
    let rel = path.parent().and_then(|d| d.strip_prefix(project).ok()).unwrap_or(Path::new(""));
    let mut parts: Vec<_> = rel.components().collect();
    if parts.first().is_some_and(|c| c.as_os_str() == "src") {
        parts.remove(0);
    }
    // The top-level package itself has no folder of its own among the tests.
    if !parts.is_empty() {
        parts.remove(0);
    }
    parts.iter().fold(tests, |d, c| d.join(c))
}

/// The Ruby test framework of a project.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RubyFramework {
    Minitest,
    Rspec,
}

impl RubyFramework {
    /// RSpec when the project uses it (a `spec` folder, `.rspec` or the Gemfile), else Minitest.
    pub fn of(project: &Path) -> Self {
        if ide_run::uses_rspec(project) { Self::Rspec } else { Self::Minitest }
    }

    fn dir(self) -> &'static str {
        match self {
            Self::Rspec => "spec",
            Self::Minitest => "test",
        }
    }

    /// The test file name of `stem.rb`.
    pub fn test_name(self, stem: &str) -> String {
        match self {
            Self::Rspec => format!("{stem}_spec.rb"),
            Self::Minitest => format!("{stem}_test.rb"),
        }
    }
}

/// Where the test of the Ruby file `path` goes: `lib/` and `app/` mirrored under `spec/` or `test/`
/// (`lib/shelf/book.rb` → `spec/shelf`, Rails' `app/models/user.rb` → `spec/models`).
pub fn ruby_test_dir(project: &Path, path: &Path, framework: RubyFramework) -> PathBuf {
    let rel = path.parent().and_then(|d| d.strip_prefix(project).ok()).unwrap_or(Path::new(""));
    let mut parts: Vec<_> = rel.components().collect();
    if parts.first().is_some_and(|c| c.as_os_str() == "lib" || c.as_os_str() == "app") {
        parts.remove(0);
    }
    parts.iter().fold(project.join(framework.dir()), |d, c| d.join(c))
}

fn camel(stem: &str) -> String {
    stem.split('_')
        .map(|w| {
            let mut ch = w.chars();
            ch.next().map(|f| f.to_uppercase().collect::<String>() + ch.as_str()).unwrap_or_default()
        })
        .collect()
}

/// The first class a Ruby file declares with the modules around it (`Shelf::Book`), else the camel-cased file name.
pub fn ruby_class(text: &str, stem: &str) -> String {
    let mut scope: Vec<(usize, String)> = Vec::new();
    for line in text.lines() {
        let t = line.trim_start();
        let indent = indent_of(line);
        if t.starts_with("end") && t[3..].chars().next().is_none_or(|c| !c.is_alphanumeric() && c != '_') {
            scope.retain(|(i, _)| *i < indent);
            continue;
        }
        let word = |kw: &str| {
            t.strip_prefix(kw).and_then(|r| r.strip_prefix(' ')).map(|r| {
                let end = r.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':')).unwrap_or(r.len());
                r[..end].to_owned()
            })
        };
        if let Some(name) = word("class").filter(|n| !n.is_empty() && n != "<<") {
            return scope.iter().map(|(_, n)| n.as_str()).chain([name.as_str()]).collect::<Vec<_>>().join("::");
        }
        if let Some(name) = word("module").filter(|n| !n.is_empty()) {
            scope.push((indent, name));
        }
    }
    camel(stem)
}

fn relative(from_dir: &Path, to: &Path) -> String {
    let (a, b): (Vec<_>, Vec<_>) = (from_dir.components().collect(), to.components().collect());
    let common = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let ups = std::iter::repeat_n("..".to_owned(), a.len() - common);
    let downs = b[common..].iter().map(|c| c.as_os_str().to_string_lossy().into_owned());
    ups.chain(downs).collect::<Vec<_>>().join("/")
}

/// The Minitest or RSpec skeleton of the test `test` of the Ruby file `subject` (declaring `class`).
pub fn ruby_test_text(framework: RubyFramework, project: &Path, subject: &Path, test: &Path, class: &str) -> String {
    let test_dir = test.parent().unwrap_or(project);
    let subject_require = || {
        let rel = relative(test_dir, subject);
        format!("require_relative \"{}\"\n", rel.strip_suffix(".rb").unwrap_or(&rel))
    };
    let mut out = String::from("# frozen_string_literal: true\n\n");
    match framework {
        RubyFramework::Rspec => {
            if project.join("spec/spec_helper.rb").is_file() {
                out.push_str("require \"spec_helper\"\n");
            } else {
                out.push_str(&subject_require());
            }
            out.push_str(&format!(
                "\nRSpec.describe {class} do\n  it \"works\" do\n    pending \"Not implemented\"\n  end\nend\n"
            ));
        }
        RubyFramework::Minitest => {
            if project.join("test/test_helper.rb").is_file() {
                out.push_str("require \"test_helper\"\n");
            } else {
                out.push_str("require \"minitest/autorun\"\n");
                out.push_str(&subject_require());
            }
            let short = class.rsplit("::").next().unwrap_or(class);
            out.push_str(&format!(
                "\nclass {short}Test < Minitest::Test\n  def test_something\n    skip \"Not implemented\"\n  end\nend\n"
            ));
        }
    }
    out
}

fn test_class_name(class: &str) -> String {
    format!("Test{class}")
}

fn module_class(module: &str) -> String {
    test_class_name(&camel(module.rsplit('.').next().unwrap_or(module)))
}

/// What the stubs need imported from the module: the classes of chosen methods and the chosen functions, in order.
fn imported(members: &[Member]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for m in members {
        let name = m.class.clone().unwrap_or_else(|| m.name.clone());
        if !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

/// The lines of one test function (`indent` is its own indentation).
fn stub(runner: PyRunner, name: &str, method: bool, indent: &str) -> String {
    let (args, body) = match (runner, method) {
        (PyRunner::Unittest, _) => ("self", "self.fail()"),
        (PyRunner::Pytest, true) => ("self", "assert False"),
        (PyRunner::Pytest, false) => ("", "assert False"),
    };
    format!("{indent}def test_{name}({args}):\n{indent}    {body}\n")
}

/// The test classes and functions the chosen members get, grouped by class in member order: `(class, functions)`;
/// a pytest function outside a class has no class.
fn groups(runner: PyRunner, module: &str, members: &[Member]) -> Vec<(Option<String>, Vec<String>)> {
    let mut out: Vec<(Option<String>, Vec<String>)> = Vec::new();
    for m in members {
        let class = match (&m.class, runner) {
            (Some(c), _) => Some(test_class_name(c)),
            (None, PyRunner::Unittest) => Some(module_class(module)),
            (None, PyRunner::Pytest) => None,
        };
        match out.iter_mut().find(|(c, _)| *c == class && c.is_some()) {
            Some((_, names)) => names.push(m.name.clone()),
            None => out.push((class, vec![m.name.clone()])),
        }
    }
    out
}

/// The end (byte offset after its last non-blank line) of the top-level class `name` in `text`.
fn class_end(text: &str, name: &str) -> Option<usize> {
    class_span(text, name).map(|(_, end)| end)
}

/// The start (its `class` line) and end of the top-level class `name` in `text`.
fn class_span(text: &str, name: &str) -> Option<(usize, usize)> {
    let mut offset = 0;
    let mut inside = false;
    let mut start = 0;
    let mut end = None;
    for line in text.split_inclusive('\n') {
        let next = offset + line.len();
        if line.trim().is_empty() {
        } else if indent_of(line) == 0 {
            if inside {
                break;
            }
            inside = declared(line, "class") == Some(name);
            if inside {
                start = offset;
                end = Some(next);
            }
        } else if inside {
            end = Some(next);
        }
        offset = next;
    }
    end.map(|end| (start, end))
}

/// The text of the test file after Create Test for `members` of `module`: `existing` (when the file is there) with
/// the import, test classes and functions it lacks added, else a new file.
pub fn python_test_text(runner: PyRunner, module: &str, members: &[Member], existing: Option<&str>) -> String {
    let mut text = existing.unwrap_or("").to_owned();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    let has = |text: &str, line: &str| text.lines().any(|l| l.trim_end() == line);
    // Imports: `import unittest`, then `from module import A, f` (an existing one-line import of the module grows).
    let mut imports = String::new();
    if runner == PyRunner::Unittest && !has(&text, "import unittest") {
        imports.push_str("import unittest\n");
    }
    let names = imported(members);
    let prefix = format!("from {module} import ");
    let current = text.lines().find(|l| l.starts_with(&prefix) && !l.contains('(') && !l.ends_with('\\'));
    match current {
        Some(line) => {
            let mut all: Vec<String> = line[prefix.len()..].split(',').map(|n| n.trim().to_owned()).collect();
            let more: Vec<String> = names.into_iter().filter(|n| !all.contains(n)).collect();
            if !more.is_empty() {
                all.extend(more);
                let grown = format!("{prefix}{}", all.join(", "));
                text = text.replacen(line, &grown, 1);
            }
        }
        None if !names.is_empty() => {
            if !imports.is_empty() {
                imports.push('\n');
            }
            imports.push_str(&format!("{prefix}{}\n", names.join(", ")));
        }
        None => {}
    }
    if !imports.is_empty() {
        // After the file's own imports (and a module docstring or `from __future__` above them), else at the top.
        let lines: Vec<&str> = text.split_inclusive('\n').collect();
        let last_import = lines.iter().rposition(|l| l.starts_with("import ") || l.starts_with("from "));
        let at: usize = match last_import {
            Some(i) => lines[..=i].iter().map(|l| l.len()).sum(),
            None => 0,
        };
        let tail = &text[at..];
        let after = if tail.trim().is_empty() || last_import.is_some() { "" } else { "\n\n" };
        text = format!("{}{imports}{after}{tail}", &text[..at]);
    }
    for (class, functions) in groups(runner, module, members) {
        let scope = match &class {
            Some(class) => class_span(&text, class).map_or("", |(start, end)| &text[start..end]),
            None => text.as_str(),
        };
        let fresh: Vec<String> =
            functions.iter().filter(|f| !scope.contains(&format!("def test_{f}("))).cloned().collect();
        if fresh.is_empty() {
            continue;
        }
        match class {
            Some(class) => {
                let body: String = fresh.iter().map(|f| stub(runner, f, true, "    ")).collect::<Vec<_>>().join("\n");
                match class_end(&text, &class) {
                    Some(end) => text.insert_str(end, &format!("\n{body}")),
                    None => {
                        let base = if runner == PyRunner::Unittest { "(unittest.TestCase)" } else { "" };
                        push_block(&mut text, &format!("class {class}{base}:\n{body}"));
                    }
                }
            }
            None => {
                for f in fresh {
                    push_block(&mut text, &stub(runner, &f, false, ""));
                }
            }
        }
    }
    text
}

/// Adds a top-level block two blank lines after what is there.
fn push_block(text: &mut String, block: &str) {
    let trimmed = text.trim_end_matches('\n').len();
    text.truncate(trimmed);
    if !text.is_empty() {
        text.push_str("\n\n\n");
    }
    text.push_str(block);
}

// --- the dialog --------------------------------------------------------------------------------------------------

pub enum CreateTestEvent {
    Close,
    /// The chosen members.
    Create(Vec<Member>),
}

impl EventEmitter<CreateTestEvent> for CreateTestDialog {}

/// Create Test for a Python module: the test file it goes to and the functions and methods to write tests for.
pub struct CreateTestDialog {
    pub target: String,
    pub runner: PyRunner,
    pub members: Vec<Member>,
    pub checked: Vec<bool>,
    pub selected: usize,
    focus: FocusHandle,
}

impl CreateTestDialog {
    pub fn new(target: String, runner: PyRunner, members: Vec<Member>, cx: &mut Context<Self>) -> Self {
        let checked = vec![false; members.len()];
        Self { target, runner, members, checked, selected: 0, focus: cx.focus_handle() }
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub fn chosen(&self) -> Vec<Member> {
        self.members.iter().zip(&self.checked).filter(|(_, c)| **c).map(|(m, _)| m.clone()).collect()
    }

    pub fn toggle(&mut self, i: usize, cx: &mut Context<Self>) {
        if let Some(c) = self.checked.get_mut(i) {
            *c = !*c;
            self.selected = i;
            cx.notify();
        }
    }

    pub fn set_all(&mut self, on: bool, cx: &mut Context<Self>) {
        self.checked.iter_mut().for_each(|c| *c = on);
        cx.notify();
    }

    /// OK: the chosen members, or an empty test module when the module has none.
    pub fn submit(&mut self, cx: &mut Context<Self>) {
        if self.members.is_empty() || self.checked.iter().any(|c| *c) {
            cx.emit(CreateTestEvent::Create(self.chosen()));
        }
    }

    fn on_key(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let n = self.members.len();
        match e.keystroke.key.as_str() {
            "down" if n > 0 => self.selected = (self.selected + 1).min(n - 1),
            "up" => self.selected = self.selected.saturating_sub(1),
            "space" => return self.toggle(self.selected, cx),
            "enter" => return self.submit(cx),
            "a" if e.keystroke.modifiers.secondary(cx) => {
                let all = self.checked.iter().all(|c| *c);
                return self.set_all(!all, cx);
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
}

impl Render for CreateTestDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let runner = match self.runner {
            PyRunner::Pytest => "pytest",
            PyRunner::Unittest => "unittest",
        };
        let all = !self.checked.is_empty() && self.checked.iter().all(|c| *c);
        let rows: Vec<AnyElement> = self
            .members
            .iter()
            .enumerate()
            .map(|(i, m)| {
                div()
                    .id(("create-test-member", i))
                    .debug_selector(move || format!("create-test-member-{i}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded(metrics::control_radius())
                    .when(i == self.selected, |r| r.bg(p.selected))
                    .cursor_pointer()
                    .child(Checkbox::new(("create-test-box", i)).checked(self.checked[i]))
                    .child(div().min_w_0().truncate().child(m.label()))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(i, cx)))
                    .into_any_element()
            })
            .collect();
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(dialog::hint(format!("{} ({runner})", self.target), cx))
            .when(self.members.is_empty(), |d| d.child(dialog::hint("The module has no functions or methods.", cx)))
            .when(!self.members.is_empty(), |d| {
                d.child(
                    div()
                        .id("create-test-all")
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .cursor_pointer()
                        .child(Checkbox::new("create-test-all-box").checked(all))
                        .child("Select all")
                        .on_click(cx.listener(move |this, _, _, cx| this.set_all(!all, cx))),
                )
                .child(
                    div()
                        .id("create-test-members")
                        .max_h(px(320.))
                        .overflow_y_scroll()
                        .border_1()
                        .border_color(p.border)
                        .rounded(metrics::control_radius())
                        .p_1()
                        .children(rows),
                )
            });
        let ready = self.members.is_empty() || self.checked.iter().any(|c| *c);
        let buttons = vec![
            Button::new("create-test-cancel")
                .small()
                .label("Cancel")
                .on_click(cx.listener(|_, _, _, cx| cx.emit(CreateTestEvent::Close)))
                .into_any_element(),
            Button::new("create-test-ok")
                .small()
                .primary()
                .label("OK")
                .disabled(!ready)
                .on_click(cx.listener(|this, _, _, cx| this.submit(cx)))
                .into_any_element(),
        ];
        let weak = cx.entity().downgrade();
        dialog::modal(
            "create-test",
            "Create Test",
            px(420.),
            &self.focus,
            div().on_key_down(cx.listener(Self::on_key)).child(body),
            buttons,
            move |_, cx| {
                weak.update(cx, |_, cx| cx.emit(CreateTestEvent::Close)).ok();
            },
            cx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    const MODELS: &str = "from dataclasses import dataclass\n\n\nclass Priority:\n    LOW = 1\n\n\n@dataclass\nclass Task:\n    title: str\n\n    def is_overdue(self, today) -> bool:\n        return False\n\n\nclass TaskList:\n    def __init__(self) -> None:\n        self._tasks = []\n\n    def add(self, title: str) -> Task:\n        def inner():\n            pass\n        return Task(title)\n\n    async def pending(self):\n        return []\n\n    def _hidden(self):\n        pass\n\n\ndef parse(text):\n    return text\n\n\ndef _private():\n    pass\n";

    fn member(class: Option<&str>, name: &str) -> Member {
        Member { class: class.map(str::to_owned), name: name.to_owned() }
    }

    #[test]
    fn python_members_are_public_functions_and_methods() {
        let labels: Vec<String> = python_members(MODELS).iter().map(Member::label).collect();
        assert_eq!(labels, ["Task.is_overdue", "TaskList.add", "TaskList.pending", "parse"]);
    }

    #[test]
    fn a_pytest_test_for_a_method_imports_its_class() {
        let text = python_test_text(PyRunner::Pytest, "tasks.models", &[member(Some("TaskList"), "add")], None);
        assert_eq!(
            text,
            "from tasks.models import TaskList\n\n\nclass TestTaskList:\n    def test_add(self):\n        assert False\n"
        );
        let more = python_test_text(
            PyRunner::Pytest,
            "tasks.models",
            &[member(Some("TaskList"), "add"), member(Some("TaskList"), "pending"), member(None, "parse")],
            Some(&text),
        );
        assert_eq!(
            more,
            "from tasks.models import TaskList, parse\n\n\nclass TestTaskList:\n    def test_add(self):\n        assert False\n\n    def test_pending(self):\n        assert False\n\n\ndef test_parse():\n    assert False\n"
        );
    }

    #[test]
    fn an_existing_test_file_keeps_its_imports_and_tests() {
        let existing =
            "import os\n\nimport pytest\n\nfrom tasks import TaskList\n\n\ndef test_old():\n    assert TaskList()\n";
        let text = python_test_text(PyRunner::Pytest, "tasks.models", &[member(None, "parse")], Some(existing));
        assert_eq!(
            text,
            "import os\n\nimport pytest\n\nfrom tasks import TaskList\nfrom tasks.models import parse\n\n\ndef test_old():\n    assert TaskList()\n\n\ndef test_parse():\n    assert False\n"
        );
    }

    #[test]
    fn a_test_of_another_class_does_not_count_as_existing() {
        let existing = "class TestTaskList:\n    def test_add(self):\n        pass\n";
        let members = [member(Some("TaskList"), "add"), member(Some("Other"), "add")];
        let text = python_test_text(PyRunner::Pytest, "tasks.models", &members, Some(existing));
        assert_eq!(text.matches("def test_add(").count(), 2, "{text}");
        assert!(text.contains("class TestOther"), "{text}");
    }

    #[test]
    fn unittest_stubs_are_test_cases() {
        let text = python_test_text(
            PyRunner::Unittest,
            "tasks.models",
            &[member(Some("TaskList"), "add"), member(None, "parse")],
            None,
        );
        assert_eq!(
            text,
            "import unittest\n\nfrom tasks.models import TaskList, parse\n\n\nclass TestTaskList(unittest.TestCase):\n    def test_add(self):\n        self.fail()\n\n\nclass TestModels(unittest.TestCase):\n    def test_parse(self):\n        self.fail()\n"
        );
    }

    #[test]
    fn python_tests_go_to_the_tests_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("src/tasks/db")).unwrap();
        std::fs::write(root.join("src/tasks/__init__.py"), "").unwrap();
        std::fs::write(root.join("src/tasks/db/__init__.py"), "").unwrap();
        assert_eq!(python_module(&root.join("src/tasks/models.py")), "tasks.models");
        assert_eq!(python_module(&root.join("src/tasks/db/conn.py")), "tasks.db.conn");
        assert_eq!(python_module(&root.join("script.py")), "script");
        assert_eq!(python_test_dir(root, &root.join("src/tasks/models.py")), root.join("tests"));
        assert_eq!(python_test_dir(root, &root.join("src/tasks/db/conn.py")), root.join("tests/db"));
        std::fs::create_dir(root.join("test")).unwrap();
        assert_eq!(python_test_dir(root, &root.join("app.py")), root.join("test"));
    }

    #[test]
    fn ruby_tests_mirror_lib_and_app() {
        let root = Path::new("/p");
        let book = root.join("lib/shelf/book.rb");
        assert_eq!(ruby_test_dir(root, &book, RubyFramework::Rspec), root.join("spec/shelf"));
        assert_eq!(ruby_test_dir(root, &book, RubyFramework::Minitest), root.join("test/shelf"));
        assert_eq!(
            ruby_test_dir(root, &root.join("app/models/user.rb"), RubyFramework::Rspec),
            root.join("spec/models")
        );
        assert_eq!(RubyFramework::Minitest.test_name("book"), "book_test.rb");
        assert_eq!(ruby_class("module Shelf\n  class Book < Base\n  end\nend\n", "book"), "Shelf::Book");
        assert_eq!(ruby_class("module A\nend\nclass B\nend\n", "b"), "B");
        assert_eq!(ruby_class("puts 1\n", "order_item"), "OrderItem");
    }

    #[test]
    fn ruby_skeletons_load_the_helper_or_the_subject() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let subject = root.join("lib/shelf/book.rb");
        let spec = root.join("spec/shelf/book_spec.rb");
        let text = ruby_test_text(RubyFramework::Rspec, root, &subject, &spec, "Shelf::Book");
        assert_eq!(
            text,
            "# frozen_string_literal: true\n\nrequire_relative \"../../lib/shelf/book\"\n\nRSpec.describe Shelf::Book do\n  it \"works\" do\n    pending \"Not implemented\"\n  end\nend\n"
        );
        std::fs::create_dir_all(root.join("test")).unwrap();
        std::fs::write(root.join("test/test_helper.rb"), "").unwrap();
        let test = ruby_test_text(
            RubyFramework::Minitest,
            root,
            &subject,
            &root.join("test/shelf/book_test.rb"),
            "Shelf::Book",
        );
        assert!(test.contains("require \"test_helper\"\n\nclass BookTest < Minitest::Test\n"), "{test}");
    }
}
