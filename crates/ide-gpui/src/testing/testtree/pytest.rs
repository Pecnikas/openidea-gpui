//! pytest's console output, with subtests, reruns and xdist.

use super::*;

// --- pytest ---

const OUTCOME: &str = r"(PASSED|FAILED|ERROR|SKIPPED|XFAIL|XPASS)";
/// A node id: the file (whose path may hold spaces) up to the first `::`, then the names.
const NODE_ID: &str = r"(?:[A-Za-z]:)?[^\s:][^:]*?\.py::.+?";
/// `-vv` adds the file an inherited test is declared in.
const INHERITED: &str = r"(?: <- \S+\.py)?";
/// What tells a test's subtests apart: `[msg]`, `(i=1)`, `[msg] (i=1)` or `(<subtest>)`.
const SUBTEST: &str = r"([\[(].*?[\])])";
static PY_VERBOSE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^({NODE_ID}){INHERITED}\s+{OUTCOME}(?:\s|$)")).expect("a valid pattern"));
/// `test_x.py::test_y SUBFAILED[msg] (i=1)   [ 50%]`; the pytest-subtests plugin (pytest < 9): `… [msg] (i=1) SUBFAIL`.
/// With `-s`, what the test printed may come before the word: that line isn't read.
static PY_VERBOSE_SUBTEST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"^((?:[A-Za-z]:)?[^\s:][^:]*?\.py::[^\[\s]+(?:\[.*?\])?){INHERITED}\s+(?:SUBFAILED{SUBTEST}(?:\s+(?:\[[\s\d/]+%?\]|[\d.]+[a-z]+))?\s*$|SUB(?:PASSED|SKIPPED|XFAIL)[\[(]|{SUBTEST} SUB(PASS|FAIL|SKIP|XFAIL|XPASS)(?:\s|$))"
    ))
    .expect("a valid pattern")
});
/// xdist and the short summary put the id last: `SUBFAILED[msg] (i=1) test_x.py::test_y - msg`.
static PY_FAILED_SUBTEST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"^(\[gw\d+\]\s+(?:\[\s*\d+%\]\s+)?)?(?:SUBFAILED{SUBTEST}|{SUBTEST} SUBFAIL) ((?:[A-Za-z]:)?[^\s:(\[][^:]*?\.py::.+?){INHERITED}(?:\s+-\s+.*)?\s*$"
    ))
    .expect("a valid pattern")
});
/// The title of a subtest's section: its test's, then what tells the subtest apart.
static PY_SUBTEST_TITLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^([^\s\[(]+(?:\[.*?\])?) {SUBTEST}$")).expect("a valid pattern"));
static PY_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"^(?:\[gw\d+\]\s+(?:\[\s*\d+%\]\s+)?)?{OUTCOME}\s+({NODE_ID}){INHERITED}(?:\s+-\s+.*)?\s*$"))
        .expect("a valid pattern")
});
/// `R` is a rerun; `u`, `,`, `-`, `y` and `Y` are subtests.
static PY_PROGRESS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\S+\.py) ([.FEsxXRu,yY-]+)\s*(?:\[\s*\d+%\])?$").expect("a valid pattern"));
static PY_SECTION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^_{3,} (.+?) _{3,}$").expect("a valid pattern"));
static PY_LOCATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^((?:[A-Za-z]:)?[^\s:>][^:]*?\.py):(\d+): ").expect("a valid pattern"));
static PY_SUMMARY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^=+ (.*\b(?:passed|failed|error|errors|skipped|deselected|xfailed|xpassed|no tests ran)\b.*?) =+$")
        .expect("a valid pattern")
});
static PY_BANNER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^=+ .* =+$").expect("a valid pattern"));
static PY_COUNT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d+) (passed|failed|errors?|skipped|xfailed|xpassed)").expect("a valid pattern"));
static PY_IN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" in ([\d.]+s)").expect("a valid pattern"));

fn py_status(outcome: &str) -> Status {
    match outcome {
        "PASSED" | "XFAIL" => Status::Passed,
        "SKIPPED" => Status::Skipped,
        _ => Status::Failed,
    }
}

/// `file.py::Class::test[id]` is `[file.py, Class, test, [id]]`: a case is a child of its test.
pub(super) fn py_split(nodeid: &str) -> Vec<String> {
    let from = nodeid.find("::").map_or(0, |file| file + 2);
    let open = nodeid[from..].find('[').map(|i| i + from);
    let head = open.map_or(nodeid, |o| &nodeid[..o]);
    let mut parts: Vec<String> = head.split("::").filter(|p| !p.is_empty()).map(str::to_owned).collect();
    if let Some(o) = open.filter(|_| parts.len() > 1) {
        parts.push(nodeid[o..].to_owned());
    }
    parts
}

/// pytest's arguments without the files and folders to collect: the tests named next to them would not narrow those.
pub(super) fn pytest_options(args: &[String]) -> Vec<String> {
    // Options without a value, after which an argument is a path.
    const SWITCHES: &str = "-v -vv -vvv -q -qq -s -x -l -h --verbose --quiet --exitfirst --showlocals --lf --last-failed \
        --ff --failed-first --nf --new-first --sw --stepwise --pdb --trace --pyargs --no-header \
        --no-summary --strict --strict-markers --strict-config --no-cov --cache-clear \
        --disable-warnings --runxfail --setup-show";
    let start = args.iter().position(|a| is_pytest(a)).map_or(0, |i| i + 1);
    let mut out = args[..start].to_vec();
    for (i, arg) in args.iter().enumerate().skip(start) {
        let value = i > start && args[i - 1].starts_with('-') && !args[i - 1].contains('=');
        let named =
            arg.contains(".py::") || arg.ends_with(".py") || matches!(arg.trim_end_matches('/'), "test" | "tests");
        let path = !arg.starts_with('-') && (named || !value || SWITCHES.split(' ').any(|s| s == args[i - 1]));
        if !path {
            out.push(arg.clone());
        }
    }
    out
}

pub(super) fn is_pytest(arg: &str) -> bool {
    matches!(arg.rsplit(['/', '\\']).next(), Some("pytest" | "pytest.exe" | "py.test"))
}

/// What the tree calls a case: pytest writes `имя` in a node id as `\u0438\u043c\u044f`.
pub(super) fn py_case_name(id: &str) -> String {
    let mut out = String::new();
    let mut rest = id;
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        let digits = match rest.as_bytes().get(at + 1) {
            Some(b'x') => 2,
            Some(b'u') => 4,
            Some(b'U') => 8,
            _ => 0,
        };
        let code = rest.get(at + 2..at + 2 + digits).filter(|d| !d.is_empty());
        let letter = code.and_then(|d| u32::from_str_radix(d, 16).ok()).and_then(char::from_u32);
        let (text, used) = match letter.filter(|c| !c.is_control()) {
            Some(c) => (c.to_string(), 2 + digits),
            None => ("\\".to_owned(), 1),
        };
        out.push_str(&text);
        rest = &rest[at + used..];
    }
    out + rest
}

/// The pytest node id of a test path: a case's `[id]` follows its test without `::`.
pub fn pytest_node_id(path: &[String]) -> String {
    match path.last() {
        Some(last) if last.starts_with('[') && path.len() > 2 => format!("{}{last}", path[..path.len() - 1].join("::")),
        _ => path.join("::"),
    }
}

#[derive(Default)]
pub struct PytestParser {
    known: Vec<Vec<String>>,
    failure: Option<Vec<String>>,
    located: bool,
    /// Failure sections that came before their node id (non-verbose runs name tests in the summary at the end).
    unresolved: Vec<PySection>,
    pending: Option<usize>,
    ids: usize,
    /// In the `PASSES` part of `-rA`: the output of tests that passed.
    passes: bool,
    /// Each test's own outcome, without its subtests.
    own: HashMap<Vec<String>, Status>,
    /// The test of each failed subtest, as the run went and in the short summary.
    subtests: [Vec<Vec<String>>; 2],
}

/// A test's section whose test isn't known yet.
struct PySection {
    id: usize,
    /// The end of the test's path, from the section's title.
    parts: Vec<String>,
    subtest: Option<String>,
    events: Vec<Event>,
}

fn ends_with(path: &[String], parts: &[String]) -> bool {
    path.len() >= parts.len() && path[path.len() - parts.len()..] == *parts
}

impl PytestParser {
    /// Gives the test at `path` its section when that came first: the short summary has a line for each section, in
    /// their order.
    fn remember(&mut self, path: &[String], subtest: Option<&str>) -> Vec<Event> {
        if !self.known.iter().any(|k| k == path) {
            self.known.push(path.to_vec());
        }
        let section = self.unresolved.iter().position(|s| ends_with(path, &s.parts) && s.subtest.as_deref() == subtest);
        section.map(|i| Self::at(path, self.unresolved.remove(i).events)).unwrap_or_default()
    }

    pub(super) fn at(path: &[String], mut events: Vec<Event>) -> Vec<Event> {
        for e in &mut events {
            if let Event::Output { path: p, .. } | Event::Location { path: p, .. } = e {
                *p = path.to_vec();
            }
        }
        events
    }

    /// A test's own outcome. A failed subtest fails its test: pytest itself reports a `TestCase` method as passed.
    pub(super) fn outcome(&mut self, path: &[String], status: Status) -> Vec<Event> {
        self.own.insert(path.to_vec(), status);
        let failed = self.subtests.iter().flatten().any(|p| p == path);
        let mut events = vec![result(path.to_vec(), if failed { Status::Failed } else { status }, None)];
        events.extend(self.remember(path, None));
        events
    }

    fn failed_subtest(&mut self, path: &[String], subtest: &str, in_summary: bool) -> Vec<Event> {
        self.subtests[usize::from(in_summary)].push(path.to_vec());
        let mut events = vec![result(path.to_vec(), Status::Failed, None)];
        events.extend(self.remember(path, Some(subtest)));
        events
    }

    /// The end of the path of the test a section is about, and its subtest.
    fn title_parts(title: &str) -> (Vec<String>, Option<String>) {
        static PREFIX: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^(ERROR at \w+ of |ERROR collecting )").expect("a valid pattern"));
        let name = PREFIX.replace(title, "");
        let subtest = PY_SUBTEST_TITLE.captures(&name);
        let subtest = subtest.map(|m| (m.get(1).map_or(0, |t| t.end()), m[2].to_owned()));
        let name = subtest.as_ref().map_or(&*name, |(end, _)| &name[..*end]);
        let open = name.find('[');
        let mut parts: Vec<String> = open.map_or(name, |o| &name[..o]).split('.').map(str::to_owned).collect();
        if let Some(o) = open.filter(|o| *o > 0) {
            parts.push(name[o..].to_owned());
        }
        (parts, subtest.map(|s| s.1))
    }

    /// pytest counts a failed subtest as a failed test, and its test by the test's own outcome.
    fn count_tests(&self, passed: &mut u32, failed: &mut u32, skipped: &mut u32) {
        let subtests = self.subtests.iter().rev().find(|s| !s.is_empty()).map_or(&[][..], |s| s);
        *failed = failed.saturating_sub(subtests.len() as u32);
        let tests: std::collections::HashSet<&Vec<String>> = subtests.iter().collect();
        for test in tests {
            match self.own.get(test) {
                Some(Status::Failed) => continue,
                Some(Status::Skipped) => *skipped = skipped.saturating_sub(1),
                _ => *passed = passed.saturating_sub(1),
            }
            *failed += 1;
        }
    }
}

impl LineParser for PytestParser {
    fn feed(&mut self, line: &str) -> Vec<Event> {
        let mut events = Vec::new();
        // `run.py -x` is a command.
        let progress = || {
            let m = PY_PROGRESS.captures(line).filter(|_| self.failure.is_none())?;
            let option = m[2].strip_prefix('-').is_some_and(|o| o.starts_with(|c: char| c.is_ascii_alphanumeric()));
            (!option).then_some(m)
        };
        if let Some(m) = PY_VERBOSE_SUBTEST.captures(line) {
            let plugin = m.get(3).filter(|_| m.get(4).is_some_and(|word| word.as_str() == "FAIL"));
            if let Some(subtest) = m.get(2).or(plugin) {
                events = self.failed_subtest(&py_split(&m[1]), subtest.as_str(), false);
            }
        } else if let Some(m) = PY_FAILED_SUBTEST.captures(line) {
            let subtest = m.get(2).or(m.get(3)).map_or("", |s| s.as_str());
            events = self.failed_subtest(&py_split(&m[4]), subtest, m.get(1).is_none());
            self.failure = None;
            self.pending = None;
        } else if let Some(m) = PY_VERBOSE.captures(line) {
            events = self.outcome(&py_split(&m[1]), py_status(&m[2]));
        } else if let Some(m) = PY_PREFIX.captures(line) {
            events = self.outcome(&py_split(&m[2]), py_status(&m[1]));
            self.failure = None;
            self.pending = None;
        } else if let Some(m) = progress() {
            let tests = m[2].replace(['R', 'u', ',', 'y', 'Y', '-'], "");
            let status = if tests.contains(['F', 'E']) {
                Status::Failed
            } else if tests.is_empty() || m[2].contains('u') {
                // `u` is a failed subtest, or with `verbosity_subtests` a passed one too: the short summary tells.
                return events;
            } else if tests.chars().all(|c| c == 's' || c == 'x') {
                Status::Skipped
            } else {
                Status::Passed
            };
            events.push(result(vec![m[1].to_owned()], status, None));
        } else if let Some(m) = PY_SUMMARY.captures(line) {
            self.failure = None;
            let (mut passed, mut failed, mut skipped) = (0, 0, 0);
            for c in PY_COUNT.captures_iter(&m[1]) {
                let n: u32 = c[1].parse().unwrap_or(0);
                match &c[2] {
                    "passed" | "xfailed" => passed += n,
                    "skipped" => skipped = n,
                    _ => failed += n,
                }
            }
            self.count_tests(&mut passed, &mut failed, &mut skipped);
            let ms = PY_IN.captures(&m[1]).and_then(|d| duration_ms(&d[1]));
            events.push(Event::Summary { passed, failed, skipped, ms });
        } else if let Some(m) = PY_SECTION.captures(line) {
            let (parts, subtest) = Self::title_parts(&m[1]);
            // The test's output says which of its subtests failed.
            let title = subtest.as_ref().map(|_| m[1].to_owned());
            let hit = self.known.iter().find(|k| ends_with(k, &parts)).cloned();
            self.pending = None;
            if hit.is_none() {
                self.ids += 1;
                self.pending = Some(self.ids);
                self.unresolved.push(PySection { id: self.ids, parts: parts.clone(), subtest, events: Vec::new() });
            }
            let path = hit.unwrap_or(parts);
            if let Some(line) = title {
                let output = Event::Output { path: path.clone(), line };
                match self.unresolved.last_mut().filter(|_| self.pending.is_some()) {
                    Some(section) => section.events.push(output),
                    None => events.push(output),
                }
            }
            self.failure = Some(path);
            self.located = false;
        } else if PY_BANNER.is_match(line) {
            self.failure = None;
            self.pending = None;
            self.passes = line.contains("= PASSES =");
        } else if let Some(path) = self.failure.clone() {
            let mut found = vec![Event::Output { path: path.clone(), line: line.to_owned() }];
            // A line in what a passing test printed isn't where it failed.
            if !self.located
                && !self.passes
                // `E   other.py:3: …` is the text of an error.
                && let Some(l) = PY_LOCATION.captures(line).filter(|_| !line.starts_with("E  "))
            {
                self.located = true;
                found.push(Event::Location { path, target: target(&l[1], &l[2], None, false) });
            }
            match self.pending.and_then(|id| self.unresolved.iter_mut().find(|u| u.id == id)) {
                Some(u) => u.events.extend(found),
                None => events.extend(found),
            }
        }
        events
    }

    fn end(&mut self) -> Vec<Event> {
        let mut out = Vec::new();
        for PySection { parts, events, .. } in std::mem::take(&mut self.unresolved) {
            match self.known.iter().find(|k| ends_with(k, &parts)) {
                Some(path) => out.extend(Self::at(path, events)),
                None => {
                    out.push(result(parts, Status::Failed, None));
                    out.extend(events);
                }
            }
        }
        out
    }
}
