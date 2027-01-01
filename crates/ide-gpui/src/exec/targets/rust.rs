//! Rust: programs, tests, doctests and benchmarks of a file, and Cargo's options for running them.

use super::*;

/// Strips strings and line comments, roughly, so braces inside them do not count.
pub(super) fn code_only(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let (mut quoted, mut escaped) = (false, false);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            match (escaped, c) {
                (true, _) => escaped = false,
                (false, '\\') => escaped = true,
                (false, '"') => quoted = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => quoted = true,
            '/' if chars.peek() == Some(&'/') => break,
            c => out.push(c),
        }
    }
    out
}

fn strip<'a>(line: &'a str, words: &[&str]) -> &'a str {
    let mut line = line;
    loop {
        let before = line;
        for w in words {
            if let Some(rest) = line.strip_prefix(w) {
                line = rest.trim_start();
            }
        }
        if line == before {
            return line;
        }
    }
}

/// The name rustdoc gives a doctest after `(line N)`, when the info string of a doc comment's code fence makes it a
/// doctest that runs: rustdoc's rule, a block is Rust unless it only has tags rustdoc does not know (`text`, `toml`).
fn doctest_fence(info: &str) -> Option<&'static str> {
    let (mut rust, mut other, mut suffix) = (false, false, "");
    for tag in info.split(|c: char| c == ',' || c.is_whitespace()).filter(|t| !t.is_empty()) {
        match tag {
            "ignore" => return None,
            t if t.starts_with("ignore-") => return None,
            "no_run" => {
                rust = true;
                if suffix.is_empty() {
                    suffix = " - compile";
                }
            }
            "compile_fail" => {
                rust = true;
                suffix = " - compile fail";
            }
            "rust" | "should_panic" | "test_harness" | "standalone_crate" => rust = true,
            t if t.starts_with("edition") => rust = true,
            _ => other = true,
        }
    }
    (rust || !other).then_some(suffix)
}

/// The self type of an `impl` header (`impl<T: Clone> Wrap<T>`, `impl Speak for Inv`), as rustdoc names its items.
fn impl_type(body: &str) -> Option<String> {
    let mut rest = body.strip_prefix("impl")?;
    if rest.starts_with('<') {
        let mut depth = 0;
        let end = rest.char_indices().find_map(|(i, c)| {
            match c {
                '<' => depth += 1,
                '>' => depth -= 1,
                _ => {}
            }
            (depth == 0).then_some(i)
        })?;
        rest = &rest[end + 1..];
    } else if !rest.starts_with(' ') {
        return None;
    }
    let head = rest.split('{').next()?;
    let head = head.split(" where ").next()?.trim();
    let ty = head.rsplit_once(" for ").map_or(head, |(_, t)| t);
    let ty = ty.split_whitespace().collect::<Vec<_>>().join(" ");
    (!ty.is_empty()).then_some(ty)
}

/// The bench target a file under `benches/` is (`benches/fib.rs`, `benches/fib/main.rs`).
fn bench_target(rel: &str) -> Option<String> {
    let rest = rel.strip_prefix("benches/").or_else(|| rel.split_once("/benches/").map(|(_, r)| r))?;
    let rest = rest.strip_suffix(".rs")?;
    Some(rest.strip_suffix("/main").unwrap_or(rest).to_owned()).filter(|r| !r.contains('/'))
}

static GROUP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(\w+)\s*=\s*\w+\s*\.\s*benchmark_group\(\s*"([^"]*)""#).expect("a valid pattern"));
static BENCH_FUNCTION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?:(\w+)\s*)?\.\s*bench_function\(\s*"([^"]*)""#).expect("a valid pattern"));

/// An attribute that makes its function a test: `#[test]`, `#[tokio::test(…)]`, `#[rstest]`, `#[test_case(…)]`,
/// `#[quickcheck]`, `#[proptest]`.
static RUST_TEST_ATTR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^#\[(?:(?:[\w:]+::)?(?:test|rstest|quickcheck|proptest|property_test)|test_case(?:::\w+)?)\s*[\](]")
        .expect("a valid pattern")
});
/// An attribute that makes a test of every case, each in a module named like the function: `#[test_case(1)]`, and of
/// rstest `#[case(1)]` and `#[case::name(1)]` above it, `#[values(1, 2)]` and `#[files("*.txt")]` before a parameter.
static RUST_TEST_CASES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"#\[(?:test_case(?:::\w+)?|(?:rstest::)?(?:case(?:::\w+)?|values|files))\s*\(")
        .expect("a valid pattern")
});
/// The start of an item, which no line inside an attribute's arguments looks like.
static RUST_ITEM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"^(?:pub\b|impl\b|(?:async|unsafe)\s+(?:extern|fn|unsafe)\b|(?:const|enum|extern|fn|mod|static|struct|trait|type|use)\s+[\w$":])"#,
    )
    .expect("a valid pattern")
});

/// The module a file is in an integration test of several files: `tests/api/users.rs` is `users` of `tests/api/main.rs`.
fn tests_module(rel: &str) -> Option<Vec<String>> {
    let rest = rel.strip_prefix("tests/").or_else(|| rel.split_once("/tests/").map(|(_, r)| r))?;
    let (_, module) = rest.strip_suffix(".rs")?.split_once('/')?;
    let mut path: Vec<String> = module.split('/').map(str::to_owned).collect();
    if path.last().is_some_and(|l| l == "mod") || path == ["main"] {
        path.pop();
    }
    Some(path)
}

/// `loose`: no Cargo package owns the file, so it is its own crate root: its `main` runs it and its tests have no
/// module prefix of a `src/` folder.
pub(super) fn rust(text: &str, rel: &str, loose: bool) -> Vec<Target> {
    let mut out = Vec::new();
    let binary = loose
        || rel.ends_with("src/main.rs")
        || rel.contains("src/bin/")
        || rel.starts_with("examples/")
        || rel.contains("/examples/");
    let prefix: Vec<String> = rel
        .strip_prefix("src/")
        .or_else(|| rel.split_once("/src/").map(|(_, r)| r))
        .filter(|_| !loose)
        .and_then(|r| r.strip_suffix(".rs"))
        .map(|r| r.split('/').map(str::to_owned).collect::<Vec<_>>())
        .filter(|p| !(p.len() == 1 && (p[0] == "lib" || p[0] == "main")) && p[0] != "bin")
        .map(|mut p| {
            if p.last().is_some_and(|l| l == "mod") {
                p.pop();
            }
            p
        })
        .or_else(|| tests_module(rel).filter(|_| !loose))
        .unwrap_or_default();
    // Doctests are the library's: its files are under `src/`, outside the binaries.
    let library = !binary && (rel.starts_with("src/") || rel.contains("/src/"));
    let mut mods: Vec<(String, i32)> = Vec::new();
    // `impl` and `trait` blocks, which name the doctests of their items.
    let mut containers: Vec<(String, i32)> = Vec::new();
    let mut opening: Option<String> = None;
    // The doctest fences of the doc comment above the next item: (row, suffix of the name).
    let mut doc_fences: Vec<(u32, &'static str)> = Vec::new();
    let mut fence: Option<char> = None;
    let mut groups: Vec<(String, String)> = Vec::new();
    let (mut depth, mut attr, mut cfg_test) = (0i32, None::<Kind>, false);
    // The attributes above make a test of every case.
    let mut cases = false;
    // Unclosed `[` of an attribute that spans lines.
    let mut brackets = 0usize;
    for (row, raw) in text.lines().enumerate() {
        if let Some(doc) = raw.trim_start().strip_prefix("///").filter(|d| !d.starts_with('/')) {
            let d = doc.trim();
            match fence {
                Some(c) if d.starts_with(&c.to_string().repeat(3)) => fence = None,
                Some(_) => {}
                None => {
                    if let Some(c) = ['`', '~'].into_iter().find(|c| d.starts_with(&c.to_string().repeat(3))) {
                        fence = Some(c);
                        let suffix = doctest_fence(d.trim_start_matches(c));
                        if let Some(suffix) = suffix.filter(|_| library) {
                            doc_fences.push((row as u32, suffix));
                        }
                    }
                }
            }
            continue;
        }
        fence = None;
        let line = code_only(raw);
        let trimmed = line.trim();
        // The attribute above was never closed.
        if trimmed.starts_with("#[") || RUST_ITEM.is_match(trimmed) {
            brackets = 0;
        }
        // The line after its leading attributes.
        let mut t = trimmed;
        while !t.is_empty() && (brackets > 0 || t.starts_with("#[")) {
            if brackets == 0 {
                if RUST_TEST_ATTR.is_match(t) {
                    attr = Some(Kind::Test);
                } else if t.starts_with("#[bench]") {
                    attr = Some(Kind::Bench);
                }
                cfg_test |= t.starts_with("#[cfg(test)]");
                cases |= RUST_TEST_CASES.is_match(t);
            }
            let end = t.char_indices().find_map(|(at, c)| {
                match c {
                    '[' => brackets += 1,
                    ']' => brackets -= 1,
                    _ => {}
                }
                (c == ']' && brackets == 0).then_some(at + 1)
            });
            t = t[end.unwrap_or(t.len())..].trim_start();
        }
        if t.starts_with("criterion_main!") {
            let stem = bench_target(rel).unwrap_or_else(|| {
                Path::new(rel).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
            });
            out.push(Target { row: row as u32, kind: Kind::Bench, name: stem, path: Vec::new() });
        }
        if let Some(m) = GROUP.captures(raw) {
            groups.retain(|g| g.0 != m[1]);
            groups.push((m[1].to_owned(), m[2].to_owned()));
        }
        if let Some(m) = BENCH_FUNCTION.captures(raw) {
            let group = m.get(1).and_then(|v| groups.iter().find(|g| g.0 == v.as_str()));
            let id = group.map_or_else(|| m[2].to_owned(), |g| format!("{}/{}", g.1, &m[2]));
            out.push(Target { row: row as u32, kind: Kind::Bench, name: id.clone(), path: vec![id] });
        }
        let body = strip(t, &["pub", "async", "unsafe", "extern"]);
        let body =
            if body.starts_with('(') { body.split_once(')').map_or(body, |(_, r)| r.trim_start()) } else { body };
        let body = strip(body, &["async", "unsafe", "extern"]);
        let body = body.strip_prefix("const ").map(str::trim_start).filter(|b| b.starts_with("fn ")).unwrap_or(body);
        let body = strip(body, &["async", "unsafe", "extern"]);
        // Text after an attribute that starts no item (`#[test] /* slow */`) keeps what the attributes said.
        let code = RUST_ITEM.is_match(t) || !t.is_empty() && t == trimmed;
        if !doc_fences.is_empty() && code {
            const ITEMS: [&str; 10] =
                ["fn ", "struct ", "enum ", "union ", "trait ", "type ", "const ", "static ", "mod ", "macro_rules! "];
            let item = ITEMS
                .iter()
                .find_map(|k| body.strip_prefix(k))
                .map(|r| r.trim_start())
                .map(|r| r.strip_prefix("mut ").unwrap_or(r))
                .and_then(ident);
            if let Some(item) = item {
                let mut path = prefix.clone();
                path.extend(mods.iter().map(|m| m.0.clone()));
                path.extend(containers.iter().map(|c| c.0.clone()));
                path.push(item.into());
                let item = path.join("::");
                for (row, suffix) in doc_fences.drain(..) {
                    let name = format!("{item} (line {})", row + 1);
                    let full = format!("{name}{suffix}");
                    out.push(Target { row, kind: Kind::Doctest, name, path: vec![full] });
                }
            }
            doc_fences.clear();
        }
        if let Some(name) = body.strip_prefix("fn ").and_then(ident) {
            let mut path = prefix.clone();
            path.extend(mods.iter().map(|m| m.0.clone()));
            if let Some(kind) = attr {
                path.push(name.into());
                let header = text.lines().skip(row).take(40);
                cases |= header
                    .scan(true, |open, l| std::mem::replace(open, !l.contains('{')).then_some(l))
                    .any(|l| RUST_TEST_CASES.is_match(l));
                // The cases are tests of a module named like the function.
                let kind = if cases && kind == Kind::Test { Kind::Suite } else { kind };
                out.push(Target { row: row as u32, kind, name: name.into(), path });
            } else if name == "main" && depth == 0 && binary {
                out.push(Target { row: row as u32, kind: Kind::Main, name: "main".into(), path: Vec::new() });
            }
            attr = None;
            cfg_test = false;
        } else if let Some(name) = body.strip_prefix("mod ").and_then(ident).filter(|_| body.contains('{')) {
            let mut path = prefix.clone();
            path.extend(mods.iter().map(|m| m.0.clone()));
            path.push(name.into());
            if cfg_test || name == "tests" {
                out.push(Target { row: row as u32, kind: Kind::Suite, name: name.into(), path });
            }
            mods.push((name.into(), depth));
            attr = None;
            cfg_test = false;
        } else if let Some(ty) = impl_type(body).or_else(|| body.strip_prefix("trait ").and_then(ident).map(Into::into))
        {
            opening = Some(ty);
            attr = None;
            cfg_test = false;
        } else if code {
            attr = None;
            cfg_test = false;
        }
        cases &= attr.is_some();
        for c in line.chars() {
            match c {
                '{' => {
                    if let Some(ty) = opening.take() {
                        containers.push((ty, depth));
                    }
                    depth += 1;
                }
                '}' => {
                    depth -= 1;
                    while mods.last().is_some_and(|m| m.1 >= depth) {
                        mods.pop();
                    }
                    while containers.last().is_some_and(|m| m.1 >= depth) {
                        containers.pop();
                    }
                }
                ';' => opening = None,
                _ => {}
            }
        }
    }
    out
}

/// The configuration that runs a Rust file no Cargo package owns: `rustc` compiles it into the run cache by a before
/// launch step (with the test harness for `test`), then the binary runs with `args`; Debug launches the same binary.
pub fn rustc_config(file: &Path, id: String, name: String, test: bool, args: &[String]) -> Option<RunConfig> {
    let ty = crate::exec::runtypes::type_for("rustc")?;
    let mut params = ty.new_params();
    params.insert("file".into(), file.to_string_lossy().into_owned());
    params.insert("programArgs".into(), crate::exec::run::join_args(args));
    if test {
        params.insert("test".into(), "true".into());
    }
    let config = RunConfig {
        id,
        name,
        kind: "rustc".into(),
        command: String::new(),
        args: Vec::new(),
        cwd: Some(file.parent()?.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        is_test: test,
        debug_adapter: Some("codelldb".into()),
        allow_parallel: false,
        extras: Default::default(),
    };
    Some(ty.apply(config, params))
}

/// What a play icon of a loose Rust file runs; nothing for a doctest or benchmark, which only Cargo runs.
pub(super) fn loose_config(target: &Target, file: &Path, rel: &str) -> Option<RunConfig> {
    let (test, args) = match target.kind {
        Kind::Main => (false, Vec::new()),
        Kind::Test => (true, vec![target.path.join("::"), "--exact".to_owned()]),
        Kind::Suite if target.path.is_empty() => (true, Vec::new()),
        Kind::Suite => (true, vec![target.path.join("::") + "::"]),
        _ => return None,
    };
    let id = format!("gutter:{rel}:{}", target.name);
    rustc_config(file, id, format!("{} {}", if test { "Test" } else { "Run" }, target.name), test, &args)
}

/// Whether `file` is an existing `.rs` file that no Cargo package owns: none of the folders above it, up to the root
/// of the disk, has a `Cargo.toml` with a `[package]`. A manifest that cannot be read or parsed counts as a package
/// (Cargo keeps the file), a virtual workspace's does not.
pub fn is_loose(file: &Path) -> bool {
    file.extension().is_some_and(|e| e == "rs")
        && file.is_file()
        && file.ancestors().skip(1).all(|dir| match std::fs::read_to_string(dir.join("Cargo.toml")) {
            Ok(text) => toml::from_str::<toml::Value>(&text).is_ok_and(|m| m.get("package").is_none()),
            Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        })
}

/// The target that runs a loose file's tests as a whole (a Suite with no path), for a file with tests and no `main`.
pub fn loose_whole(found: &[Target], file: &Path, loose: bool) -> Option<Target> {
    let tests = found.iter().any(|t| t.kind == Kind::Test);
    let main = found.iter().any(|t| t.kind == Kind::Main);
    let name = file.file_name()?.to_string_lossy().into_owned();
    (tests && !main && loose).then_some(Target { row: 0, kind: Kind::Suite, name, path: Vec::new() })
}

/// `cargo test …` as `cargo nextest run …`, for a project whose Rust tests run with nextest. Doctests stay with
/// `cargo test`, which nextest cannot run.
pub fn with_rust_test_runner(mut config: RunConfig, nextest: bool) -> RunConfig {
    if !nextest || config.kind != "cargo" || config.args.iter().any(|a| a == "--doc") {
        return config;
    }
    let at = usize::from(config.args.first().is_some_and(|a| a.starts_with('+')));
    if config.args.get(at).is_some_and(|a| a == "test") {
        config.args.splice(at..=at, ["nextest".to_owned(), "run".to_owned()]);
    }
    config
}

/// Whether `config` is one the IDE made (gutter, detected, Cargo tool window) rather than one the user wrote: the
/// features and profile chosen in the Cargo tool window apply to these only.
pub fn takes_cargo_options(config: &RunConfig) -> bool {
    config.kind == "cargo"
        && (config.detected
            || config.id.starts_with("gutter:")
            || config.id.starts_with(crate::lang::rust::packages::cargo::TARGET_ID))
}

/// `config` with the Cargo tool window's choices: the chosen `package/feature`s of the packages it selects added to
/// its `--features` (unless it has `--all-features`), and `--release` for the release profile when it names no
/// profile. `defaults` are the packages a command without `-p` selects (the root package, or the workspace's
/// `default-members`); none for every member.
pub fn with_cargo_options(mut config: RunConfig, features: &[String], profile: &str, defaults: &[String]) -> RunConfig {
    let at = usize::from(config.args.first().is_some_and(|a| a.starts_with('+')));
    let Some(sub) = config.args.get(at).cloned() else { return config };
    let mut insert = at + 1;
    if sub == "nextest" {
        if config.args.get(insert).is_none_or(|a| a != "run") {
            return config;
        }
        insert += 1;
    } else if !matches!(sub.as_str(), "run" | "build" | "test" | "bench" | "check" | "clippy" | "doc") {
        return config;
    }
    let end = config.args.iter().position(|a| a == "--").unwrap_or(config.args.len());
    let own = &config.args[..end];
    let flag_value = |names: &[&str]| {
        own.iter().enumerate().find_map(|(i, a)| {
            names.iter().find_map(|n| {
                if a == n {
                    own.get(i + 1).map(|v| (i + 1, v.clone()))
                } else {
                    a.strip_prefix(&format!("{n}=")).map(|v| (i, v.to_owned()))
                }
            })
        })
    };
    let mut specs: Vec<&str> = own
        .iter()
        .enumerate()
        .filter_map(|(i, a)| match a.as_str() {
            "-p" | "--package" => own.get(i + 1).map(String::as_str),
            _ => a.strip_prefix("--package="),
        })
        .collect();
    let workspace = own.iter().any(|a| a == "--workspace" || a == "--all");
    if specs.is_empty() && !workspace {
        specs.extend(defaults.iter().map(String::as_str));
    }
    // Nothing named but `--workspace`, or a virtual workspace: every member is selected.
    let owner = |f: &String| f.split_once('/').map(|(owner, _)| owner.to_owned());
    let mut chosen: Vec<String> = features
        .iter()
        .filter(|f| owner(f).is_some_and(|o| specs.is_empty() || specs.iter().any(|s| package_spec_matches(s, &o))))
        .cloned()
        .collect();
    chosen.dedup();
    let excluded: Vec<&str> = own
        .iter()
        .enumerate()
        .filter_map(|(i, a)| match a.as_str() {
            "--exclude" => own.get(i + 1).map(String::as_str),
            _ => a.strip_prefix("--exclude="),
        })
        .collect();
    chosen.retain(|f| owner(f).is_none_or(|o| !excluded.iter().any(|s| package_spec_matches(s, &o))));
    if !chosen.is_empty() && !own.iter().any(|a| a == "--all-features") {
        match flag_value(&["--features", "-F"]) {
            Some((i, given)) => {
                let mut all: Vec<String> =
                    given.split([',', ' ']).filter(|f| !f.is_empty()).map(str::to_owned).collect();
                let missing: Vec<String> = chosen
                    .into_iter()
                    .filter(|f| {
                        let bare = f.split_once('/').map_or(f.as_str(), |(_, n)| n);
                        !all.iter().any(|g| g == f || g == bare)
                    })
                    .collect();
                all.extend(missing);
                let joined = all.join(",");
                let arg = &mut config.args[i];
                *arg = match arg.split_once('=') {
                    Some((flag, _)) if flag.starts_with('-') => format!("{flag}={joined}"),
                    _ => joined,
                };
            }
            None => {
                config.args.splice(insert..insert, ["--features".to_owned(), chosen.join(",")]);
            }
        }
    }
    let own = &config.args[..config.args.iter().position(|a| a == "--").unwrap_or(config.args.len())];
    // `--profile` of nextest is one of its own, for retries and timeouts.
    let option = if sub == "nextest" { "--cargo-profile" } else { "--profile" };
    let named = own.iter().any(|a| {
        a == "--release"
            || a == "-r"
            || a.strip_prefix(option).is_some_and(|rest| rest.is_empty() || rest.starts_with('='))
    });
    if profile == "release" && sub != "bench" && !named {
        config.args.insert(insert, "--release".into());
    }
    config
}

/// `config` with the test options after `--` of the Cargo `template` (`--nocapture`), when both run tests the same
/// way: what a test run says itself stays, its template's test names are left out.
pub(super) fn with_test_template(mut config: RunConfig, template: &RunConfig) -> RunConfig {
    let command = |c: &RunConfig| {
        let at = usize::from(c.args.first().is_some_and(|a| a.starts_with('+')));
        match c.args.get(at).map(String::as_str) {
            Some("test" | "t") => Some("test"),
            Some("nextest") => Some("nextest"),
            _ => None,
        }
    };
    if command(&config).is_none() || command(&config) != command(template) {
        return config;
    }
    let split = |c: &RunConfig| c.args.iter().position(|a| a == "--");
    let options = |args: &[String]| {
        const VALUES: [&str; 7] =
            ["--test-threads", "--skip", "--color", "--format", "--logfile", "--shuffle-seed", "-Z"];
        let mut out: Vec<Vec<String>> = Vec::new();
        let mut rest = args.iter().peekable();
        while let Some(a) = rest.next() {
            if !a.starts_with('-') || a == "--exact" {
                continue;
            }
            match VALUES.contains(&a.as_str()) {
                true => out.extend(rest.next_if(|v| !v.starts_with('-')).map(|v| vec![a.clone(), v.clone()])),
                false => out.push(vec![a.clone()]),
            }
        }
        out
    };
    // Each value of `--skip` counts, any other option once.
    let key = |option: &[String]| {
        let name = option[0].split('=').next().unwrap_or_default();
        if name == "--skip" { option.join("=") } else { name.to_owned() }
    };
    let Some(from) = split(template) else { return config };
    let own = split(&config).map_or(&[][..], |at| &config.args[at + 1..]);
    let mut seen: Vec<String> = options(own).iter().map(|o| key(o)).collect();
    let mut added = Vec::new();
    for option in options(&template.args[from + 1..]) {
        let key = key(&option);
        if !seen.contains(&key) {
            seen.push(key);
            added.extend(option);
        }
    }
    if !added.is_empty() && split(&config).is_none() {
        config.args.push("--".into());
    }
    config.args.extend(added);
    config
}

/// [`with_cargo_options`] with the project's Rust settings, and the test options of its Cargo template, for a
/// configuration the IDE made.
pub fn with_project_cargo_options(config: RunConfig, host: &ide_host::Host, window: &str) -> RunConfig {
    if !takes_cargo_options(&config) {
        return config;
    }
    let rust = crate::backend::effective_settings(host, window).languages.rust;
    let root = host.project_root(window).ok();
    let defaults = root.as_deref().map(default_packages).unwrap_or_default();
    let config = with_cargo_options(config, &rust.features, &rust.profile, &defaults);
    match root {
        Some(root) => with_saved_test_template(config, &root),
        None => config,
    }
}

/// [`with_test_template`] with the Cargo template of the project at `root`.
pub(super) fn with_saved_test_template(config: RunConfig, root: &Path) -> RunConfig {
    let templates = ide_run::load_templates(root).unwrap_or_default();
    match templates.iter().find(|t| t.kind == "cargo") {
        Some(template) => with_test_template(config, template),
        None => config,
    }
}

/// Whether the package spec `spec` of `-p` / `--exclude` (`name`, `name@version`, a glob of names) names `package`.
fn package_spec_matches(spec: &str, package: &str) -> bool {
    let name = spec.split_once('@').map_or(spec, |(name, _)| name);
    glob_matches(name, package)
}

/// Whether `text` matches the glob `pattern` (`*` any run, `?` one character), as cargo's package and member globs.
fn glob_matches(pattern: &str, text: &str) -> bool {
    fn glob(p: &[u8], s: &[u8]) -> bool {
        match (p.first(), s.first()) {
            (None, _) => s.is_empty(),
            (Some(b'*'), _) => glob(&p[1..], s) || (!s.is_empty() && glob(p, &s[1..])),
            (Some(b'?'), Some(_)) => glob(&p[1..], &s[1..]),
            (Some(a), Some(b)) => a == b && glob(&p[1..], &s[1..]),
            (Some(_), None) => false,
        }
    }
    glob(pattern.as_bytes(), text.as_bytes())
}

/// The folders a workspace path of `root` names: the path itself, or for a glob (`crates/*`) every folder it
/// matches, sorted, as cargo expands `members` and `default-members`.
fn member_dirs(root: &Path, pattern: &str) -> Vec<PathBuf> {
    let mut dirs = vec![root.to_path_buf()];
    for segment in pattern.split('/').filter(|s| !s.is_empty() && *s != ".") {
        dirs = if segment.contains(['*', '?']) {
            let matching = |dir: &PathBuf| {
                let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter(|e| e.path().is_dir() && glob_matches(segment, &e.file_name().to_string_lossy()))
                    .map(|e| e.path())
                    .collect();
                found.sort();
                found
            };
            dirs.iter().flat_map(matching).collect()
        } else {
            dirs.into_iter().map(|d| d.join(segment)).collect()
        };
    }
    dirs
}

/// The packages a cargo command without `-p` or `--workspace` selects in the project at `root`: the workspace's
/// `default-members`, else the root package; none for a virtual workspace, which selects every member.
pub fn default_packages(root: &Path) -> Vec<String> {
    let manifest: Option<toml::Value> =
        std::fs::read_to_string(root.join("Cargo.toml")).ok().and_then(|t| toml::from_str(&t).ok());
    let members = manifest.as_ref().and_then(|m| m.get("workspace")?.get("default-members")?.as_array().cloned());
    match members {
        Some(members) => members
            .iter()
            .filter_map(|m| m.as_str())
            .flat_map(|m| member_dirs(root, m))
            .filter_map(|dir| root_package(&dir))
            .collect(),
        None => root_package(root).into_iter().collect(),
    }
}

/// The target of a program or benchmark whose package is not known, by its folder.
pub(super) fn by_folder(
    file: &Path,
    rel: &str,
    kind: Kind,
) -> Option<crate::lang::rust::packages::cargotargets::Selected> {
    let option = match kind {
        Kind::Main if rel.contains("examples/") => "--example",
        Kind::Main if rel.contains("src/bin/") => "--bin",
        Kind::Bench => {
            let args = vec!["--bench".to_owned(), bench_target(rel)?];
            return Some(crate::lang::rust::packages::cargotargets::Selected { args, features: Vec::new() });
        }
        _ => return None,
    };
    let stem = file.file_stem()?.to_string_lossy();
    let folder = file.parent().and_then(Path::file_name).filter(|_| stem == "main");
    let name = folder.map_or(stem, |f| f.to_string_lossy()).into_owned();
    Some(crate::lang::rust::packages::cargotargets::Selected {
        args: vec![option.to_owned(), name],
        features: Vec::new(),
    })
}

/// The package of the project's root `Cargo.toml`, `None` for a virtual manifest (or no Cargo project).
pub fn root_package(root: &Path) -> Option<String> {
    let text = std::fs::read_to_string(root.join("Cargo.toml")).ok()?;
    let manifest: toml::Value = toml::from_str(&text).ok()?;
    Some(manifest.get("package")?.get("name")?.as_str()?.to_owned())
}

/// Whether the project's Rust tests run with `cargo nextest run` (Rust settings, Test runner).
pub fn nextest(host: &ide_host::Host, window: &str) -> bool {
    crate::backend::effective_settings(host, window).languages.rust.test_runner == "nextest"
}
