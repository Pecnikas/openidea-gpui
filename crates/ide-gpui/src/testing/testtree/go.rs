//! `go test` in plain text, and running its failed tests again.

use super::*;

// --- go test (plain and -v) ---

static GO_RUN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^=== (?:RUN|CONT|PAUSE)\s+(\S+)").expect("a valid pattern"));
static GO_RESULT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*--- (PASS|FAIL|SKIP): (\S+) \(([\d.]+s)\)").expect("a valid pattern"));
static GO_PKG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(ok|FAIL)\s+(\S+)\s+(?:\(cached\)|([\d.]+s)|\[[^\]]+\])").expect("a valid pattern"));
/// A benchmark's result line: `BenchmarkSum/small-4   10   45.50 ns/op` (the `-4` is GOMAXPROCS), its metrics
/// value-and-unit pairs of any unit (`b.ReportMetric` can replace `ns/op`).
static GO_BENCH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(Benchmark\S*?)(?:-\d+)?\s+\d+(?:\s+[-+]?[\d.]+(?:[eE][-+]?\d+)?\s+\S+)+\s*$")
        .expect("a valid pattern")
});
/// The test whose output follows, when it changes without a RUN or CONT line.
static GO_SWITCH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^=== (?:NAME {2}(\S+)$|ATTR {2}(\S+) \S|ARTIFACTS (\S+) \S)").expect("a valid pattern")
});
static GO_LOCATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s+([\w.-]+\.go):(\d+):").expect("a valid pattern"));

/// Results come per package and the package name is only in the closing `ok` / `FAIL` line: events wait for it.
#[derive(Default)]
pub struct GoParser {
    buffer: Vec<Event>,
    current: Option<Vec<String>>,
    totals: (u32, u32, u32),
    located: HashSet<String>,
}

impl GoParser {
    pub(super) fn flush(&mut self, pkg: Option<&str>) -> Vec<Event> {
        self.current = None;
        self.located.clear();
        std::mem::take(&mut self.buffer)
            .into_iter()
            .map(|mut e| {
                if let (
                    Some(pkg),
                    Event::Result { path, .. } | Event::Location { path, .. } | Event::Output { path, .. },
                ) = (pkg, &mut e)
                {
                    path.insert(0, pkg.to_owned());
                }
                e
            })
            .collect()
    }
}

impl LineParser for GoParser {
    fn feed(&mut self, line: &str) -> Vec<Event> {
        if let Some(m) = GO_RUN.captures(line) {
            self.current = Some(m[1].split('/').map(str::to_owned).collect());
        } else if let Some(m) = GO_SWITCH.captures(line) {
            self.current =
                m.iter().skip(1).flatten().next().map(|t| t.as_str().split('/').map(str::to_owned).collect());
        } else if let Some(m) = GO_RESULT.captures(line) {
            let status = match &m[1] {
                "PASS" => Status::Passed,
                "FAIL" => Status::Failed,
                _ => Status::Skipped,
            };
            let path: Vec<String> = m[2].split('/').map(str::to_owned).collect();
            self.buffer.push(result(path.clone(), status, duration_ms(&m[3])));
            if path.len() == 1 {
                match status {
                    Status::Passed => self.totals.0 += 1,
                    Status::Failed => self.totals.1 += 1,
                    _ => self.totals.2 += 1,
                }
            }
            self.current = Some(path);
        } else if let Some(m) = GO_BENCH.captures(line) {
            let path: Vec<String> = m[1].split('/').map(str::to_owned).collect();
            self.buffer.push(result(path.clone(), Status::Passed, None));
            if path.len() == 1 {
                self.totals.0 += 1;
            }
            self.current = Some(path);
        } else if let Some(m) = GO_PKG.captures(line) {
            let pkg = m[2].to_owned();
            let mut events = self.flush(Some(&pkg));
            if !events.iter().any(|e| matches!(e, Event::Result { .. })) {
                let status = if &m[1] == "ok" { Status::Passed } else { Status::Failed };
                events.push(result(vec![pkg], status, m.get(3).and_then(|d| duration_ms(d.as_str()))));
            }
            events.push(Event::Summary {
                passed: self.totals.0,
                failed: self.totals.1,
                skipped: self.totals.2,
                ms: None,
            });
            return events;
        } else if let Some(path) = self.current.clone().filter(|_| line.starts_with([' ', '\t'])) {
            self.buffer.push(Event::Output { path: path.clone(), line: line.to_owned() });
            if let Some(l) = GO_LOCATION.captures(line)
                && self.located.insert(path.join("/"))
            {
                self.buffer.push(Event::Location { path, target: target(&l[1], &l[2], None, true) });
            }
        }
        Vec::new()
    }

    fn end(&mut self) -> Vec<Event> {
        self.flush(None)
    }
}

pub(super) fn go_args(base: &[String], failed: &[&Vec<String>]) -> Option<Vec<String>> {
    let pkgs = unique(failed.iter().map(|p| p[0].clone()));
    if pkgs.len() != 1 {
        return None;
    }
    if failed.iter().any(|p| p.len() == 1) {
        return Some(base.to_vec());
    }
    let pattern = unique(
        failed.iter().map(|p| p[1..].iter().map(|n| format!("^{}$", escape_regex(n))).collect::<Vec<_>>().join("/")),
    )
    .join("|");
    let rest = drop_flag(base.get(1..).unwrap_or(&[]), &["-run", "-test.run", "--run", "--test.run"]);
    Some(["test".to_owned(), "-run".to_owned(), pattern].into_iter().chain(rest).collect())
}
