//! Gradle's and Maven's console output, their XML reports, and running failed JUnit and Kotest tests again.

use super::*;

/// Kotest reads each filter variable as one regular expression: several patterns are alternatives.
fn alternatives(patterns: Vec<String>) -> String {
    match patterns.len() {
        1 => patterns.into_iter().next().unwrap_or_default(),
        _ => format!("({})", patterns.join("|")),
    }
}

/// Gradle options whose value is the next argument, not a task.
pub(super) const GRADLE_VALUE_FLAGS: &[&str] =
    &["--tests", "-x", "--exclude-task", "-p", "--project-dir", "--init-script", "-I"];

// --- Gradle and Maven ---

static GRADLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(\S[^>]*?(?:\s>\s[^>]+?)+)\s+(PASSED|FAILED|SKIPPED)(?:\s+\(([\d.]+\s*m?s)\))?$")
        .expect("a valid pattern")
});
static GRADLE_SUMMARY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(\d+) tests? completed(?:, (\d+) failed)?(?:, (\d+) skipped)?").expect("a valid pattern")
});
static FRAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:([\w$]+(?:\.[\w$]+)*)\.[\w$<>-]+)?\(([\w$.-]+\.(?:java|kt|kts|scala|groovy)):(\d+)\)|\bat ([\w$.-]+\.(?:java|kt|kts|scala|groovy)):(\d+)").expect("a valid pattern")
});
static SUREFIRE3: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:\[\w+\]\s+)?([\w$.]+)\.([\w$]+)(?:\(\))?\s+--\s+Time elapsed: ([\d.,]+ s(?:ec)?)\s+<<<\s+(FAILURE|ERROR)!",
    )
    .expect("a valid pattern")
});
static SUREFIRE2: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:\[\w+\]\s+)?([\w$]+)\(([\w$.]+)\)\s+Time elapsed: ([\d.,]+ s(?:ec)?)\s+<<<\s+(FAILURE|ERROR)!")
        .expect("a valid pattern")
});
static SUREFIRE_CLASS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:\[\w+\]\s+)?Tests run: (\d+), Failures: (\d+), Errors: (\d+), Skipped: (\d+), Time elapsed: ([\d.,]+ s(?:ec)?).*?(?:-- in |- in )([\w$.]+)\s*$").expect("a valid pattern")
});
static SUREFIRE_TOTAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:\[\w+\]\s+)?Tests run: (\d+), Failures: (\d+), Errors: (\d+), Skipped: (\d+)\s*$")
        .expect("a valid pattern")
});
/// Any failed test, also one named by its parameters or in words: `add(int)[1]`, `adds two numbers`.
static SUREFIRE_FAILED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\sTime elapsed: [\d.,]+ s(?:ec)?\s+<<<\s+(?:FAILURE|ERROR)!\s*$").expect("a valid pattern")
});
static LIBRARY_FRAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*at\s+(?:\S*/)?(?:org\.junit|junit\.|org\.opentest4j|org\.testng|org\.scalatest|munit\.|scala\.|kotlin\.|jdk\.internal|java\.|javax\.|sun\.|org\.gradle)").expect("a valid pattern")
});

/// The source place of a frame in the project's code; a frame with a class resolves to its package directory.
pub(crate) fn frame_target(line: &str) -> Option<FileTarget> {
    let f = FRAME.captures(line).filter(|_| !LIBRARY_FRAME.is_match(line))?;
    Some(match f.get(2) {
        Some(file) => {
            let dir = f
                .get(1)
                .map(|c| {
                    c.as_str().rsplit_once('.').map_or(String::new(), |(p, _)| format!("{}/", p.replace('.', "/")))
                })
                .unwrap_or_default();
            target(&format!("{dir}{}", file.as_str()), &f[3], None, true)
        }
        None => target(&f[4], &f[5], None, true),
    })
}

/// Surefire's times have thousands separators: `1,234.5 s`.
fn surefire_ms(text: &str) -> Option<f64> {
    duration_ms(&text.replace(',', ""))
}

/// The class and the method of a test Gradle's log names by its containers (`OrderTest > Paid > ships()`): a nested
/// class goes by its binary name, and one with a display name (`when paid`) by a wildcard.
fn gradle_method(parts: &[&str]) -> Option<Vec<String>> {
    // What follows the method are its invocations.
    let at = (1..parts.len()).find(|&i| ide_run::junit::method_name(parts[i]).len() < parts[i].len())?;
    // A Kotest spec is logged by its full class name, a JUnit class by its simple one.
    if parts[0].contains('.') && (at > 1 || !is_class_name(ide_run::junit::method_name(parts[at]))) {
        return None;
    }
    let mut class = parts[0].to_owned();
    for nested in &parts[1..at] {
        class.push('$');
        class.push_str(if is_class_name(nested) { nested } else { "*" });
    }
    Some(vec![class, format!("{}()", ide_run::junit::method_name(parts[at]))])
}

pub(super) fn is_class_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_')
}

#[derive(Default)]
pub struct JvmParser {
    failure: Option<Vec<String>>,
    located: bool,
}

impl LineParser for JvmParser {
    fn feed(&mut self, line: &str) -> Vec<Event> {
        let mut events = Vec::new();
        let totals = |run: u32, failed: u32, skipped: u32| Event::Summary {
            passed: run.saturating_sub(failed.saturating_add(skipped)),
            failed,
            skipped,
            ms: None,
        };
        let n = |c: &regex::Captures, i: usize| c.get(i).and_then(|m| m.as_str().parse::<u32>().ok()).unwrap_or(0);
        if let Some(m) = GRADLE.captures(line.trim()).filter(|_| !line.starts_with(' ')) {
            let parts: Vec<&str> = m[1].split(" > ").map(str::trim).collect();
            let last = parts.len() - 1;
            let path: Vec<String> = parts
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    if i < last {
                        return (*p).to_owned();
                    }
                    // A Kotest leaf under containers comes as `shop.OrderSpec.Then: it ships`.
                    let p =
                        p.strip_prefix(parts[0]).and_then(|r| r.strip_prefix('.')).filter(|_| last > 1).unwrap_or(p);
                    // A Kotest title may end in `()` itself; those are logged under the full class name.
                    let method = p.strip_suffix("()").filter(|m| !parts[0].contains('.') || is_class_name(m));
                    method.unwrap_or(p).to_owned()
                })
                .collect();
            let status = match &m[2] {
                "PASSED" => Status::Passed,
                "FAILED" => Status::Failed,
                _ => Status::Skipped,
            };
            events.push(result(path.clone(), status, m.get(3).and_then(|d| duration_ms(d.as_str()))));
            events.extend(gradle_method(&parts).map(|method| Event::Method { path: path.clone(), method }));
            self.failure = (status == Status::Failed).then_some(path);
            self.located = false;
        } else if let Some(m) = GRADLE_SUMMARY.captures(line) {
            events.push(totals(n(&m, 1), n(&m, 2), n(&m, 3)));
            self.failure = None;
        } else if let Some((m, v3)) =
            SUREFIRE3.captures(line).map(|m| (m, true)).or_else(|| SUREFIRE2.captures(line).map(|m| (m, false)))
        {
            let (class, method) =
                if v3 { (m[1].to_owned(), m[2].to_owned()) } else { (m[2].to_owned(), m[1].to_owned()) };
            let path = vec![class, method];
            events.push(result(path.clone(), Status::Failed, surefire_ms(&m[3])));
            self.failure = Some(path);
            self.located = false;
        } else if let Some(m) = SUREFIRE_CLASS.captures(line) {
            let (run, failed, skipped) = (n(&m, 1), n(&m, 2) + n(&m, 3), n(&m, 4));
            let status = if failed > 0 {
                Status::Failed
            } else if skipped == run {
                Status::Skipped
            } else {
                Status::Passed
            };
            events.push(result(vec![m[6].to_owned()], status, surefire_ms(&m[5])));
            self.failure = None;
        } else if SUREFIRE_FAILED.is_match(line) {
            // The XML reports name this test and its class; what follows is not the previous test's failure.
            self.failure = None;
        } else if let Some(m) = SUREFIRE_TOTAL.captures(line) {
            events.push(totals(n(&m, 1), n(&m, 2) + n(&m, 3), n(&m, 4)));
            self.failure = None;
        } else if let Some(path) = self.failure.clone() {
            if line.trim().is_empty() {
                return events;
            }
            if line.starts_with("[INFO]") || line.starts_with("[WARNING]") {
                self.failure = None;
                return events;
            }
            events.push(Event::Output { path: path.clone(), line: line.to_owned() });
            if !self.located
                && let Some(target) = frame_target(line)
            {
                self.located = true;
                events.push(Event::Location { path, target });
            }
        }
        events
    }
}

/// Whether a failed JVM test is a Kotest one: its class is a known spec, the run was a Kotest one, or its name is
/// no method's (a JUnit 5 method ends in `()`, a JUnit 4 parameterized one in `[n]`, and an invocation of a JUnit 5
/// parameterized method, `adds(int, int) > [1] 1, 2`, starts with `[` under its method).
pub(super) fn is_kotest(config: &RunConfig, path: &[String], kotest: &std::collections::BTreeSet<String>) -> bool {
    static PARAMETERIZED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\w$]+\[.*\]$").expect("a valid pattern"));
    let Some(last) = path.last().filter(|_| path.len() >= 2) else { return false };
    let invocation = last.starts_with('[') && path[1..path.len() - 1].iter().any(|s| s.ends_with(')'));
    kotest.contains(&path[0])
        || config.env.contains_key("kotest_filter_specs")
        || (!last.ends_with(')')
            && !PARAMETERIZED.is_match(last)
            && !invocation
            && (path.len() > 2 || last.contains(char::is_whitespace)))
}

/// The `kotest_filter_tests` pattern of a failed Kotest test's path (spec first).
pub(super) fn kotest_pattern(path: &[String]) -> String {
    let names: Vec<String> = path[1..].iter().map(|n| kotest_name(n).to_owned()).collect();
    crate::exec::targets::kotest_filter(&names)
}

/// A Kotest test's name in its path: the log shows BehaviorSpec's with their keyword (`Given: an order`).
fn kotest_name(name: &str) -> &str {
    ["Given: ", "When: ", "Then: ", "And: "].iter().find_map(|k| name.strip_prefix(k)).unwrap_or(name)
}

/// The method a JVM test name stands for: `adds(int, int)` → `adds`; a name in words keeps its parentheses.
fn jvm_method(name: &str) -> &str {
    match name.split_once('(') {
        Some((method, _)) if is_class_name(method) => method,
        _ => ide_run::junit::method_name(name),
    }
}

pub(super) fn jvm_args(
    config: &RunConfig,
    failed: &[&Vec<String>],
    kotest: &std::collections::BTreeSet<String>,
) -> Option<(Vec<String>, std::collections::BTreeMap<String, String>)> {
    let (specs, failed): (Vec<&Vec<String>>, Vec<&Vec<String>>) =
        failed.iter().copied().partition(|p| is_kotest(config, p, kotest));
    let tests: Vec<(String, String)> =
        failed.iter().filter(|p| p.len() >= 2).map(|p| (p[0].clone(), jvm_method(&p[1]).to_owned())).collect();
    let spec_classes = unique(specs.iter().map(|p| p[0].clone()));
    let classes = unique(failed.iter().filter(|p| p.len() == 1).map(|p| p[0].clone()).chain(spec_classes.clone()));
    if tests.is_empty() && classes.is_empty() {
        return None;
    }
    let mut env = config.env.clone();
    env.remove("kotest_filter_specs");
    env.remove("kotest_filter_tests");
    if !specs.is_empty() {
        let patterns = specs.iter().map(|p| kotest_pattern(p));
        env.insert("kotest_filter_specs".into(), alternatives(spec_classes.iter().map(|c| escape_regex(c)).collect()));
        env.insert("kotest_filter_tests".into(), alternatives(unique(patterns)));
    }
    if config.kind == "maven" || config.command.contains("mvn") {
        let mut specs: Vec<String> = Vec::new();
        for class in unique(tests.iter().map(|t| t.0.clone())) {
            let methods =
                unique(tests.iter().filter(|t| t.0 == class).map(|t| crate::lang::jvm::spock::maven_filter(&t.1)))
                    .join("+");
            specs.push(format!("{class}#{methods}"));
        }
        specs.extend(classes.into_iter().filter(|c| !tests.iter().any(|t| &t.0 == c)));
        let mut args: Vec<String> = config.args.iter().filter(|a| !a.starts_with("-Dtest=")).cloned().collect();
        args.push(format!("-Dtest={}", specs.join(",")));
        return Some((args, env));
    }
    let filters = unique(
        tests.iter().map(|t| format!("{}.{}", t.0, crate::lang::jvm::spock::gradle_filter(&t.1))).chain(classes),
    );
    let args = drop_flag(&config.args, &["--tests"])
        .into_iter()
        .chain(filters.into_iter().flat_map(|f| ["--tests".to_owned(), f]))
        .collect();
    Some((args, env))
}

/// Folders (below the project root) whose `build/test-results` a Gradle run of module tasks (`:core:model:test`)
/// wrote: the log of such a run names no test, the XML reports do. `cwd` is the run's working directory.
pub fn gradle_test_modules(config: &RunConfig, cwd: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // Another runner's run in the same folder would take the reports a Gradle run left there.
    if !crate::lang::jvm::jvmagent::is_gradle(config) {
        return out;
    }
    // The tasks: `:app:test` is the module `app`, a bare `test` the build itself; flags and their values are not.
    let tasks =
        config.args.iter().enumerate().filter(|(i, a)| {
            !a.starts_with('-') && !(*i > 0 && GRADLE_VALUE_FLAGS.contains(&config.args[i - 1].as_str()))
        });
    for (_, task) in tasks {
        let parts: Vec<&str> = task.split(':').filter(|p| !p.is_empty()).collect();
        let [module @ .., _] = parts.as_slice() else { continue };
        let dir =
            std::iter::once(cwd).filter(|c| !c.is_empty()).chain(module.iter().copied()).collect::<Vec<_>>().join("/");
        if !out.contains(&dir) {
            out.push(dir);
        }
    }
    out
}

/// Whether the stack trace of a failed test runs through a method of its name (or a coroutine of it) in its class.
pub(super) fn is_method_in(case: &ide_run::junit::TestCaseReport) -> bool {
    let frame = format!("{}.{}(", case.class_name, case.name);
    let lambda = format!("{}${}$", case.class_name, case.name);
    case.output.as_deref().is_some_and(|o| o.contains(&frame) || o.contains(&lambda))
}

/// The class and the method of the JVM test at `path`: `[com.acme.OrderTest, adds()]`.
pub(super) fn jvm_test(path: &[String]) -> Option<(String, Option<String>)> {
    static CLASS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:[\w$]+\.)+[A-Z][\w$]*$").expect("a valid pattern"));
    let class = path.first().filter(|c| CLASS.is_match(c))?;
    Some((class.clone(), path.get(1).cloned()))
}

/// The 1-based line of `test` in `text`, the source of `class`; else that of the class. A method named by its
/// parameters or its invocation (`adds(int)[1]`) is the method.
pub(crate) fn jvm_test_line(text: &str, class: &str, test: Option<&str>) -> Option<u32> {
    let simple = class.rsplit('.').next().unwrap_or(class);
    let declared = |name: &str, from: usize| {
        let class = format!(r"\b(?:class|object|record|interface)\s+`?({})\b", regex::escape(name));
        Some(from + Regex::new(&class).ok()?.captures(&text[from..])?.get(1)?.start())
    };
    // Each nested class of `Outer$Inner` is after its outer one, and its methods after it.
    let nested = simple.split('$').skip(1).try_fold(0, |from, name| declared(name, from));
    let from = nested.unwrap_or(0);
    let line = |pattern: String| {
        let found = from + Regex::new(&pattern).ok()?.captures(&text[from..])?.get(1)?.start();
        Some(text[..found].matches('\n').count() as u32 + 1)
    };
    let method = test.and_then(|test| {
        let name = regex::escape(test.split(['(', '[']).next().unwrap_or(test).trim());
        let words = regex::escape(test.strip_suffix("()").unwrap_or(test));
        // Declared: after a type or modifier (Java, Groovy) or `fun` (Kotlin), not called (`adds()`, `x.adds()`).
        line(format!(r"(?m)^[ \t]*(?:@[\w.]+(?:\([^)\n]*\))?[ \t]+)*(?:[\w<>\[\],.?]+[ \t]+)+({name})[ \t]*\("))
            .or_else(|| line(format!(r"(?m)\bfun[ \t]+`({words}|{name})`[ \t]*\(")))
    });
    method.or_else(|| {
        let at = declared(simple.rsplit('$').next().unwrap_or(simple), 0)?;
        Some(text[..nested.filter(|n| *n > 0).unwrap_or(at)].matches('\n').count() as u32 + 1)
    })
}
