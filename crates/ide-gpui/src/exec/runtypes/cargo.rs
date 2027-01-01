//! Cargo configurations, with nextest.

use super::*;

const CARGO_COMMANDS: &[(&str, &str)] = &[
    ("run", "run"),
    ("test", "test"),
    ("nextest", "nextest run"),
    ("build", "build"),
    ("check", "check"),
    ("clippy", "clippy"),
    ("bench", "bench"),
    ("doc", "doc"),
];
const CARGO_TARGETS: &[(&str, &str)] = &[
    ("", "Default"),
    ("bin", "Binary (--bin)"),
    ("example", "Example (--example)"),
    ("test", "Integration test (--test)"),
    ("bench", "Benchmark (--bench)"),
    ("lib", "Library (--lib)"),
    ("doc", "Doctests (--doc)"),
];
const CARGO_PROFILES: &[(&str, &str)] = &[("dev", "dev"), ("release", "release")];
/// The options of `cargo nextest run` with a field of their own, in the order the command line has them.
const NEXTEST_OPTIONS: [(&str, &str); 3] =
    [("nextestProfile", "--profile"), ("retries", "--retries"), ("filterset", "-E")];
const BACKTRACES: &[(&str, &str)] =
    &[("", "As in the environment"), ("0", "Off (0)"), ("1", "On (1)"), ("full", "Full")];

fn named_target(q: &Params) -> bool {
    matches!(p(q, "targetKind"), "bin" | "example" | "test" | "bench")
}

fn is_nextest(q: &Params) -> bool {
    p(q, "command") == "nextest"
}

/// The profiles of cargo-nextest that the project at `root` adds to the default one, as `.config/nextest.toml`
/// lists them.
pub fn nextest_profiles(root: &std::path::Path) -> Vec<String> {
    let text = std::fs::read_to_string(root.join(".config/nextest.toml")).unwrap_or_default();
    let Ok(config) = text.parse::<toml::Table>() else { return Vec::new() };
    let profiles = config.get("profile").and_then(toml::Value::as_table);
    profiles.into_iter().flat_map(|p| p.keys()).filter(|name| *name != "default").cloned().collect()
}

/// The fields of a Cargo configuration whose text its command would refuse.
pub fn cargo_errors(q: &Params) -> Vec<(&'static str, &'static str)> {
    let retries = p(q, "retries").trim();
    let wrong = is_nextest(q) && !retries.is_empty() && retries.parse::<u32>().is_err();
    if wrong { vec![("retries", "Retries must be a number")] } else { Vec::new() }
}

/// Features as cargo takes them: one comma-separated list.
pub(super) fn feature_list(text: &str) -> String {
    text.split([',', ' ']).map(str::trim).filter(|f| !f.is_empty()).collect::<Vec<_>>().join(",")
}

/// A typed Cargo configuration (RustRover's Cargo command form): `cargo [+toolchain] <command> [-p pkg]
/// [--bin x] [--features a,b] [--all-features] [--no-default-features] [--release] [args] [-- program args]`, with
/// nextest's profile, retries and filter before the other arguments.
pub(super) static CARGO: Type = Type {
    id: "cargo",
    label: "Cargo",
    owns_cwd: false,
    defaults: &[("command", "run"), ("profile", "dev")],
    fields: &[
        sel("command", "Command", CARGO_COMMANDS),
        f("package", "Package (-p)"),
        sel("targetKind", "Target", CARGO_TARGETS),
        only(req("target", "Target name"), named_target),
        f("features", "Features"),
        check("allFeatures", "All features"),
        check("noDefaultFeatures", "No default features"),
        sel("profile", "Profile", CARGO_PROFILES),
        only(Field { control: Control::NextestProfile, ..f("nextestProfile", "Nextest profile") }, is_nextest),
        only(f("retries", "Retries"), is_nextest),
        only(f("filterset", "Test filter (-E)"), is_nextest),
        f("toolchain", "Toolchain (+toolchain)"),
        f("arguments", "Cargo arguments"),
        f("programArgs", "Program arguments (after --)"),
        sel("backtrace", "RUST_BACKTRACE", BACKTRACES),
    ],
    line: |q| {
        let mut args = Vec::new();
        let toolchain = p(q, "toolchain").trim().trim_start_matches('+');
        if !toolchain.is_empty() {
            args.push(format!("+{toolchain}"));
        }
        match p(q, "command") {
            "" => args.push("run".into()),
            "nextest" => args.extend(["nextest".into(), "run".into()]),
            other => args.push(other.into()),
        }
        let package = p(q, "package").trim();
        if !package.is_empty() {
            args.extend(["-p".into(), package.into()]);
        }
        match p(q, "targetKind") {
            "lib" => args.push("--lib".into()),
            "doc" => args.push("--doc".into()),
            kind if named_target(q) => args.extend([format!("--{kind}"), p(q, "target").trim().to_owned()]),
            _ => {}
        }
        let features = feature_list(p(q, "features"));
        if !features.is_empty() {
            args.extend(["--features".into(), features]);
        }
        if p(q, "allFeatures") == "true" {
            args.push("--all-features".into());
        }
        if p(q, "noDefaultFeatures") == "true" {
            args.push("--no-default-features".into());
        }
        if p(q, "profile") == "release" {
            args.push("--release".into());
        }
        if is_nextest(q) {
            // `--profile` is nextest's own here: retries, timeouts and the like.
            for (key, option) in NEXTEST_OPTIONS {
                let value = p(q, key).trim();
                if !value.is_empty() {
                    args.extend([option.to_owned(), value.to_owned()]);
                }
            }
        }
        args.extend(words(q, "arguments"));
        let program = words(q, "programArgs");
        if !program.is_empty() {
            args.push("--".into());
            args.extend(program);
        }
        line("cargo", args)
    },
    from: |c| {
        if name_of(&c.command) != "cargo" {
            return None;
        }
        let (cargo, program) = match c.args.iter().position(|a| a == "--") {
            Some(i) => (&c.args[..i], Some(&c.args[i + 1..])),
            None => (&c.args[..], None),
        };
        let mut q = params(&[("profile", "dev".into())]);
        let mut rest = cargo.iter().peekable();
        if let Some(toolchain) = rest.peek().and_then(|a| a.strip_prefix('+')) {
            q.insert("toolchain".into(), toolchain.to_owned());
            rest.next();
        }
        let command = rest.next()?;
        let command = match command.as_str() {
            "nextest" if rest.next_if(|a| *a == "run").is_some() => "nextest",
            other if CARGO_COMMANDS.iter().any(|(id, _)| *id == other && other != "nextest") => other,
            _ => return None,
        };
        q.insert("command".into(), command.into());
        let mut extra = Vec::new();
        let mut nextest = if command == "nextest" { &NEXTEST_OPTIONS[..] } else { &[] };
        while let Some(a) = rest.next() {
            // In the form's order only: another one is kept as it is written, in the arguments.
            let option = nextest.iter().position(|(_, option)| a == option).filter(|_| extra.is_empty());
            let mut value = |key: &str, q: &mut Params| rest.next().map(|v| q.insert(key.into(), v.clone())).is_some();
            let known = match a.as_str() {
                _ if option.is_some() => {
                    let at = option.unwrap_or_default();
                    let key = nextest[at].0;
                    nextest = &nextest[at + 1..];
                    value(key, &mut q)
                }
                "-p" | "--package" if !q.contains_key("package") => value("package", &mut q),
                "--bin" | "--example" | "--test" | "--bench" if !q.contains_key("targetKind") => {
                    q.insert("targetKind".into(), a[2..].to_owned());
                    value("target", &mut q)
                }
                "--lib" | "--doc" if !q.contains_key("targetKind") => {
                    q.insert("targetKind".into(), a[2..].to_owned());
                    true
                }
                "--features" | "-F" if !q.contains_key("features") => value("features", &mut q),
                "--all-features" => q.insert("allFeatures".into(), "true".into()).is_none(),
                "--no-default-features" => q.insert("noDefaultFeatures".into(), "true".into()).is_none(),
                "--release" | "-r" => {
                    q.insert("profile".into(), "release".into());
                    true
                }
                _ => false,
            };
            if !known {
                extra.push(a.clone());
            }
        }
        q.insert("arguments".into(), join_args(&extra));
        q.insert("programArgs".into(), program.map(join_args).unwrap_or_default());
        let backtrace = c.env.get("RUST_BACKTRACE").map_or("", String::as_str);
        if BACKTRACES.iter().any(|(v, _)| *v == backtrace) {
            q.insert("backtrace".into(), backtrace.to_owned());
        }
        Some(q)
    },
};
