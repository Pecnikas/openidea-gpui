//! Ruby, Rake and RSpec configurations.

use super::*;

const RUBY_TOOLS: [&str; 4] = ["ruby", "bundle", "rake", "rspec"];

/// The launcher for `want` (`bundle` or the tool) from the Launcher field: the other Ruby tool of the same
/// interpreter (`/v/bin/ruby` with Bundler ticked) means its sibling; anything else (a binstub) stays.
fn ruby_launcher(given: &str, want: &str) -> String {
    let given = given.trim();
    if given.is_empty() {
        return want.to_owned();
    }
    let current = name_of(given);
    if current == want || !RUBY_TOOLS.contains(&current) {
        return given.to_owned();
    }
    let dir = given.rfind(['/', '\\']).map_or("", |i| &given[..=i]);
    let exe = if given.to_ascii_lowercase().ends_with(".exe") { ".exe" } else { "" };
    format!("{dir}{want}{exe}")
}

/// `bundle exec <tool>` or `<tool>`, through the Launcher when one is set.
fn ruby_tool(q: &Params, name: &str) -> (String, Vec<String>) {
    if p(q, "bundler") == "true" {
        (ruby_launcher(p(q, "command"), "bundle"), vec!["exec".into(), name.into()])
    } else {
        (ruby_launcher(p(q, "command"), name), Vec::new())
    }
}

/// `bundle exec <tool> rest…` / `<tool> rest…`: the launcher (empty when bare), the Bundler flag and the rest.
fn ruby_unwrap<'a>(c: &'a RunConfig, name: &str) -> Option<(String, &'static str, &'a [String])> {
    let cmd = name_of(&c.command);
    let launcher = if c.command == cmd { String::new() } else { c.command.clone() };
    if cmd == "bundle" && c.args.first().is_some_and(|a| a == "exec") && c.args.get(1).is_some_and(|a| a == name) {
        return Some((launcher, "true", &c.args[2..]));
    }
    (cmd == name).then_some((launcher, "", &c.args[..]))
}

/// The first operand (script, spec target or task): not an option, nor the value of the option before it.
fn operand_index(args: &[String], value_options: &[&str], operand: fn(&str) -> bool) -> Option<usize> {
    for (i, a) in args.iter().enumerate() {
        if a == "--" {
            return (i + 1 < args.len()).then_some(i + 1);
        }
        if a.starts_with('-') {
            continue;
        }
        let prev = if i > 0 { args[i - 1].as_str() } else { "" };
        let value = prev.starts_with('-') && !prev.contains('=') && (value_options.contains(&prev) || !operand(a));
        if !value {
            return Some(i);
        }
    }
    None
}

const RUBY_VALUE_OPTIONS: &[&str] = &[
    "-I",
    "-r",
    "-C",
    "-E",
    "-e",
    "-F",
    "--encoding",
    "--external-encoding",
    "--internal-encoding",
    "--enable",
    "--disable",
    "--dump",
];
const RSPEC_VALUE_OPTIONS: &[&str] = &[
    "-I",
    "-r",
    "--require",
    "-O",
    "--options",
    "-P",
    "--pattern",
    "--exclude-pattern",
    "--default-path",
    "-o",
    "--out",
    "--deprecation-out",
    "-f",
    "--format",
    "-e",
    "--example",
    "-E",
    "--example-matches",
    "-t",
    "--tag",
    "--seed",
    "--order",
];
const RAKE_VALUE_OPTIONS: &[&str] = &[
    "-f",
    "--rakefile",
    "-I",
    "--libdir",
    "-r",
    "--require",
    "-R",
    "--rakelibdir",
    "-j",
    "--jobs",
    "-C",
    "--directory",
    "-e",
    "--execute",
    "-E",
    "--execute-continue",
    "-p",
    "--execute-print",
];

fn looks_like_script(a: &str) -> bool {
    a.contains(['/', '\\']) || a.ends_with(".rb")
}

/// `spec`, `.`, a path, `a_spec.rb`, `a_spec.rb:12`, `a_spec.rb[1:2]`.
fn looks_like_spec_target(a: &str) -> bool {
    let base = a.split_once(['[', ':']).map_or(a, |(b, _)| b);
    a.contains(['/', '\\']) || base.ends_with(".rb") || a == "spec" || a == "."
}

pub(super) static RUBY: Type = Type {
    id: "ruby",
    label: "Ruby",
    owns_cwd: false,
    defaults: &[],
    fields: &[
        req("script", "Ruby script"),
        f("scriptArgs", "Script arguments"),
        f("rubyArgs", "Ruby arguments"),
        BUNDLER,
        LAUNCHER,
    ],
    line: |q| {
        let (command, mut args) = ruby_tool(q, "ruby");
        args.extend([words(q, "rubyArgs"), words(q, "script"), words(q, "scriptArgs")].concat());
        line(command, args)
    },
    from: |c| {
        if c.kind != "ruby" {
            return None;
        }
        let (command, bundler, rest) = ruby_unwrap(c, "ruby")?;
        let Some(at) = operand_index(rest, RUBY_VALUE_OPTIONS, looks_like_script) else {
            // `ruby` alone is a new configuration; options without a script (`ruby -e …`) stay a command.
            return rest.is_empty().then(|| params(&[("command", command), ("bundler", bundler.into())]));
        };
        Some(params(&[
            ("command", command),
            ("bundler", bundler.into()),
            ("rubyArgs", join_args(&rest[..at])),
            ("script", join_args(&rest[at..=at])),
            ("scriptArgs", join_args(&rest[at + 1..])),
        ]))
    },
};

pub(super) static RAKE: Type = Type {
    id: "rake",
    label: "Rake",
    owns_cwd: false,
    defaults: &[("bundler", "true")],
    fields: &[f("task", "Task"), f("options", "Rake options"), BUNDLER, LAUNCHER],
    line: |q| {
        let (command, mut args) = ruby_tool(q, "rake");
        args.extend([words(q, "options"), words(q, "task")].concat());
        line(command, args)
    },
    from: |c| {
        if c.kind != "rake" {
            return None;
        }
        let (command, bundler, rest) = ruby_unwrap(c, "rake")?;
        let at = operand_index(rest, RAKE_VALUE_OPTIONS, |_| true).unwrap_or(rest.len());
        Some(params(&[
            ("command", command),
            ("bundler", bundler.into()),
            ("options", join_args(&rest[..at])),
            ("task", join_args(&rest[at..])),
        ]))
    },
};

pub(super) static RSPEC: Type = Type {
    id: "rspec",
    label: "RSpec",
    owns_cwd: false,
    defaults: &[("bundler", "true")],
    fields: &[f("target", "Target"), f("options", "RSpec options"), BUNDLER, LAUNCHER],
    line: |q| {
        let (command, mut args) = ruby_tool(q, "rspec");
        args.extend([words(q, "options"), words(q, "target")].concat());
        line(command, args)
    },
    from: |c| {
        if c.kind != "rspec" {
            return None;
        }
        let (command, bundler, rest) = ruby_unwrap(c, "rspec")?;
        let at = operand_index(rest, RSPEC_VALUE_OPTIONS, looks_like_spec_target).unwrap_or(rest.len());
        Some(params(&[
            ("command", command),
            ("bundler", bundler.into()),
            ("options", join_args(&rest[..at])),
            ("target", join_args(&rest[at..])),
        ]))
    },
};
