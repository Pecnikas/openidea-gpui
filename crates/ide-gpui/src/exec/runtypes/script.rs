//! Node.js, Deno, Go and Python configurations.

use super::*;

const MANAGERS: &[(&str, &str)] = &[("npm", "npm"), ("pnpm", "pnpm"), ("yarn", "yarn"), ("bun", "bun")];
const NPM_COMMANDS: &[(&str, &str)] = &[
    ("run", "run"),
    ("test", "test"),
    ("start", "start"),
    ("install", "install"),
    ("ci", "ci"),
    ("publish", "publish"),
    ("pack", "pack"),
];

pub(super) static NPM: Type = Type {
    id: "npm",
    label: "npm",
    owns_cwd: true,
    defaults: &[("command", "run")],
    fields: &[
        f("packageDir", "package.json directory"),
        sel("command", "Command", NPM_COMMANDS),
        only(req("script", "Script"), |q| p(q, "command") == "run"),
        f("arguments", "Arguments"),
        sel("packageManager", "Package manager", MANAGERS),
        node_interpreter("nodeInterpreter"),
    ],
    line: |q| {
        let command = if p(q, "command").is_empty() { "run" } else { p(q, "command") };
        let script = if command == "run" { vec![p(q, "script").to_owned()] } else { vec![] };
        let args = [vec![command.to_owned()], script, words(q, "arguments")].concat();
        let manager = if p(q, "packageManager").is_empty() { "npm" } else { p(q, "packageManager") };
        let exec = Some(p(q, "executable")).filter(|e| name_of(e) == manager).unwrap_or(manager);
        Line { command: exec.to_owned(), args, cwd: cwd_of(q, "packageDir") }
    },
    from: |c| {
        let manager = name_of(&c.command);
        let (command, rest) = c.args.split_first()?;
        if !MANAGERS.iter().any(|m| m.0 == manager) || !NPM_COMMANDS.iter().any(|m| m.0 == command) {
            return None;
        }
        let (script, rest) = if command == "run" {
            (rest.first().cloned().unwrap_or_default(), rest.get(1..).unwrap_or(&[]))
        } else {
            (String::new(), rest)
        };
        let mut q = params(&[
            ("packageManager", manager.into()),
            ("command", command.clone()),
            ("script", script),
            ("arguments", join_args(rest)),
            ("packageDir", dir(c)),
        ]);
        if c.command != manager {
            q.insert("executable".into(), c.command.clone());
        }
        Some(q)
    },
};

const NODE_VALUE_OPTIONS: &[&str] = &[
    "-r",
    "--require",
    "--import",
    "--loader",
    "--experimental-loader",
    "-C",
    "--conditions",
    "--env-file",
    "-e",
    "--eval",
    "-p",
    "--print",
    "--run",
    "--watch-path",
    "--input-type",
    "--inspect-port",
    "--debug-port",
    "--test-reporter",
    "--test-reporter-destination",
    "--env-file-if-exists",
    "--disable-warning",
];

/// `(node options, file, application arguments)` of a Node command line; no file when only options follow.
pub fn split_node_args(args: &[String]) -> (Vec<String>, Option<String>, Vec<String>) {
    let mut i = 0;
    while args.get(i).is_some_and(|a| a.starts_with('-')) {
        i += if NODE_VALUE_OPTIONS.contains(&args[i].as_str()) { 2 } else { 1 };
    }
    match args.get(i) {
        None => (args.to_vec(), None, vec![]),
        Some(file) => (args[..i].to_vec(), Some(file.clone()), args[i + 1..].to_vec()),
    }
}

pub(super) static NODE: Type = Type {
    id: "node",
    label: "Node.js",
    owns_cwd: false,
    defaults: &[],
    fields: &[
        node_interpreter("interpreter"),
        f("nodeOptions", "Node options"),
        req("file", "JavaScript file"),
        f("arguments", "Application arguments"),
    ],
    line: |q| {
        let file = p(q, "file").trim();
        let args = [
            words(q, "nodeOptions"),
            if file.is_empty() { vec![] } else { vec![file.to_owned()] },
            words(q, "arguments"),
        ]
        .concat();
        line(if p(q, "interpreter").trim().is_empty() { "node" } else { p(q, "interpreter").trim() }, args)
    },
    from: |c| {
        if c.is_test || !["node", "tsx", "ts-node"].contains(&name_of(&c.command)) {
            return None;
        }
        let (options, file, rest) = split_node_args(&c.args);
        if file.is_none() && (!c.args.is_empty() || c.extras.params.is_empty()) {
            return None;
        }
        let mut q = params(&[
            ("nodeOptions", join_args(&options)),
            ("file", file.unwrap_or_default()),
            ("arguments", join_args(&rest)),
        ]);
        if c.command != "node" {
            q.insert("interpreter".into(), c.command.clone());
        }
        Some(q)
    },
};

/// `-tags=a,b` from the form's build tags (spaces or commas between them), or nothing.
fn go_tags(params: &Params) -> Vec<String> {
    let tags: Vec<&str> =
        p(params, "buildTags").split(|c: char| c.is_whitespace() || c == ',').filter(|t| !t.is_empty()).collect();
    if tags.is_empty() { vec![] } else { vec![format!("-tags={}", tags.join(","))] }
}

/// The Go kinds that build the program (not Go Remote or Go Core Dump).
fn builds(params: &Params) -> bool {
    !matches!(p(params, "goKind"), "remote" | "core")
}

/// `host:port` of a Go Remote configuration's Delve server.
pub fn go_remote_address(params: &Params) -> String {
    let host = p(params, "host").trim();
    format!("{}:{}", if host.is_empty() { "localhost" } else { host }, p(params, "port").trim())
}

pub(super) static GO: Type = Type {
    id: "go",
    label: "Go",
    owns_cwd: false,
    defaults: &[
        ("goKind", "build"),
        ("scope", "package"),
        ("target", "."),
        ("runAfterBuild", "true"),
        ("useTags", "true"),
        ("host", "localhost"),
        ("port", "2345"),
    ],
    fields: &[
        sel(
            "goKind",
            "Go configuration",
            &[
                ("build", "Go Build"),
                ("run", "Go Run"),
                ("test", "Go Test"),
                ("remote", "Go Remote"),
                ("core", "Go Core Dump"),
            ],
        ),
        only(req("host", "Host"), |q| p(q, "goKind") == "remote"),
        only(req("port", "Port"), |q| p(q, "goKind") == "remote"),
        only(req("binary", "Executable"), |q| p(q, "goKind") == "core"),
        only(req("coreFile", "Core dump"), |q| p(q, "goKind") == "core"),
        only(sel("scope", "Run kind", &[("directory", "Directory"), ("file", "File"), ("package", "Package")]), builds),
        only(req("target", "Target"), builds),
        only(f("outputDir", "Output directory"), |q| p(q, "goKind") == "build"),
        only(check("runAfterBuild", "Run after build"), |q| p(q, "goKind") == "build"),
        only(f("workDir", "Working directory"), |q| {
            p(q, "goKind") == "run" || (p(q, "goKind") == "build" && p(q, "runAfterBuild") == "true")
        }),
        only(f("pattern", "Pattern"), |q| p(q, "goKind") == "test"),
        only(f("buildTags", "Build tags"), builds),
        only(f("goos", "GOOS"), builds),
        only(f("goarch", "GOARCH"), builds),
        only(f("toolArgs", "Go tool arguments"), builds),
        only(check("useTags", "Use all custom build tags"), builds),
        only(f("programArgs", "Program arguments"), builds),
        f("module", "Module"),
    ],
    line: |q| {
        let tool = [go_tags(q), words(q, "toolArgs")].concat();
        let target = if p(q, "target").trim().is_empty() { "." } else { p(q, "target").trim() };
        let targets: Vec<String> = if p(q, "scope") == "file" {
            target.split('|').map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()).collect()
        } else {
            vec![target.to_owned()]
        };
        let command = if p(q, "executable").is_empty() { "go" } else { p(q, "executable") };
        // Debug-only kinds: run, they open Delve's own client on the server or the dump.
        match p(q, "goKind") {
            "remote" => return line("dlv", vec!["connect".into(), go_remote_address(q)]),
            "core" => return line("dlv", vec!["core".into(), p(q, "binary").into(), p(q, "coreFile").into()]),
            _ => {}
        }
        let args = match p(q, "goKind") {
            "test" => {
                let pattern = if p(q, "pattern").is_empty() {
                    vec![]
                } else {
                    vec!["-run".to_owned(), p(q, "pattern").to_owned()]
                };
                let program = if p(q, "programArgs").trim().is_empty() {
                    vec![]
                } else {
                    [vec!["-args".to_owned()], words(q, "programArgs")].concat()
                };
                [vec!["test".to_owned()], tool, pattern, targets, program].concat()
            }
            "run" => [vec!["run".to_owned()], tool, targets, words(q, "programArgs")].concat(),
            _ => [vec!["build".to_owned()], tool, targets].concat(),
        };
        line(command, args)
    },
    from: |c| {
        let (op, rest) = c.args.split_first()?;
        if !["run", "build", "test"].contains(&op.as_str()) || rest.len() != 1 || rest[0].starts_with('-') {
            return None;
        }
        Some(params(&[
            ("goKind", if op == "test" { "test" } else { "build" }.into()),
            ("scope", "package".into()),
            ("target", rest[0].clone()),
            ("runAfterBuild", (op == "run").to_string()),
            ("module", dir(c)),
            ("executable", c.command.clone()),
        ]))
    },
};

pub(super) static PYTHON: Type = Type {
    id: "python",
    label: "Python",
    owns_cwd: false,
    defaults: &[("mode", "script"), ("command", "python3")],
    fields: &[
        sel("mode", "Execute", &[("script", "Script file"), ("module", "Module")]),
        only(req("script", "Script path"), |q| p(q, "mode") != "module"),
        only(req("module", "Module"), |q| p(q, "mode") == "module"),
        f("args", "Arguments"),
        Field { control: Control::Interpreter, ..f("interpreter", "Interpreter") },
        only(req("command", "Command"), crate::lang::py::python::custom_command_visible),
        f("interpreterOptions", "Interpreter options"),
        f("runnerArgs", "Runner arguments"),
    ],
    line: |q| {
        let module = p(q, "mode") == "module";
        let target = p(q, if module { "module" } else { "script" }).trim();
        let program = match (target.is_empty(), module) {
            (true, _) => vec![],
            (false, true) => vec!["-m".to_owned(), target.to_owned()],
            (false, false) => vec![target.to_owned()],
        };
        let command = if p(q, "command").trim().is_empty() { "python3" } else { p(q, "command").trim() };
        line(command, [words(q, "runnerArgs"), words(q, "interpreterOptions"), program, words(q, "args")].concat())
    },
    from: |c| {
        if c.kind != "python" {
            return None;
        }
        let at = c.args.iter().position(|a| a == "-m" || a.ends_with(".py") || a.ends_with(".pyw"))?;
        let module = c.args[at] == "-m";
        let skip = at + if module { 1 } else { 0 };
        let target = c.args.get(skip)?.clone();
        Some(params(&[
            ("mode", if module { "module" } else { "script" }.into()),
            (if module { "module" } else { "script" }, target),
            ("args", join_args(&c.args[skip + 1..])),
            ("command", c.command.clone()),
            ("runnerArgs", join_args(&c.args[..at])),
        ]))
    },
};

/// The host and port of an address `runserver` takes: `host:port`, `[ipv6]:port` or `port`.
fn django_address(value: &str) -> Option<(&str, &str)> {
    let (host, port) = value.rsplit_once(':').unwrap_or(("", value));
    let bracketed = host.starts_with('[') && host.ends_with(']');
    let port_ok = !port.is_empty() && port.chars().all(|c| c.is_ascii_digit());
    let host_ok = bracketed || !host.contains(':') && (!host.is_empty() || port == value);
    (port_ok && host_ok).then_some((host, port))
}

pub(super) static DJANGO: Type = Type {
    id: "django",
    label: "Django server",
    owns_cwd: false,
    defaults: &[("command", "python3"), ("manage", "manage.py"), ("host", "127.0.0.1"), ("port", "8000")],
    fields: &[
        f("manage", "Manage script"),
        f("host", "Host"),
        f("port", "Port"),
        f("options", "Additional options"),
        Field { control: Control::Interpreter, ..f("interpreter", "Interpreter") },
        only(req("command", "Command"), crate::lang::py::python::custom_command_visible),
        f("runnerArgs", "Runner arguments"),
    ],
    line: |q| {
        let or = |key, other: &str| Some(p(q, key).trim()).filter(|v| !v.is_empty()).unwrap_or(other).to_owned();
        let address = match (p(q, "host").trim(), p(q, "port").trim()) {
            ("", port) => port.to_owned(),
            (host, "") => format!("{host}:8000"),
            (host, port) => format!("{host}:{port}"),
        };
        let own = vec![or("manage", "manage.py"), "runserver".into()];
        let address = if address.is_empty() { vec![] } else { vec![address] };
        line(or("command", "python3"), [words(q, "runnerArgs"), own, address, words(q, "options")].concat())
    },
    from: |c| {
        if c.kind != "django" {
            return None;
        }
        let at = c.args.windows(2).position(|w| w[1] == "runserver" && name_of(&w[0]) == "manage.py")?;
        let rest = &c.args[at + 2..];
        let (address, options) = match rest.split_first() {
            // Django takes nothing but an address there.
            Some((first, options)) if !first.starts_with('-') => (django_address(first)?, options),
            _ => (("", ""), rest),
        };
        Some(params(&[
            ("command", c.command.clone()),
            ("runnerArgs", join_args(&c.args[..at])),
            ("manage", c.args[at].clone()),
            ("host", address.0.into()),
            ("port", address.1.into()),
            ("options", join_args(options)),
        ]))
    },
};

/// Sphinx options with a value of their own, which is no folder.
const SPHINX_VALUE_OPTIONS: &[&str] = &["-d", "-D", "-t", "-A", "-w", "-j", "-c"];

pub(super) static SPHINX: Type = Type {
    id: "sphinx",
    label: "Sphinx task",
    owns_cwd: false,
    defaults: &[("command", "python3"), ("input", "docs"), ("output", "docs/_build"), ("builder", "html")],
    fields: &[
        f("input", "Input directory"),
        f("output", "Output directory"),
        f("builder", "Builder"),
        f("options", "Additional options"),
        Field { control: Control::Interpreter, ..f("interpreter", "Interpreter") },
        only(req("command", "Command"), crate::lang::py::python::custom_command_visible),
        f("runnerArgs", "Runner arguments"),
    ],
    line: |q| {
        let or = |key, other: &str| Some(p(q, key).trim()).filter(|v| !v.is_empty()).unwrap_or(other).to_owned();
        let own = ["-m", "sphinx", "-b"].map(str::to_owned).to_vec();
        let folders = vec![or("builder", "html"), or("input", "docs"), or("output", "docs/_build")];
        line(or("command", "python3"), [words(q, "runnerArgs"), own, folders, words(q, "options")].concat())
    },
    from: |c| {
        if c.kind != "sphinx" {
            return None;
        }
        let at = c.args.windows(2).position(|w| w[0] == "-m" && w[1] == "sphinx")?;
        let mut builder = "html".to_owned();
        let (mut folders, mut options) = (Vec::new(), Vec::new());
        let mut rest = c.args[at + 2..].iter();
        while let Some(arg) = rest.next() {
            if arg == "-b" || arg == "--builder" {
                builder = rest.next()?.clone();
            } else if let Some(own) = arg.strip_prefix("--builder=") {
                builder = own.to_owned();
            } else if SPHINX_VALUE_OPTIONS.contains(&arg.as_str()) {
                options.extend([arg.clone()].into_iter().chain(rest.next().cloned()));
            } else if !arg.starts_with('-') && folders.len() < 2 {
                folders.push(arg.clone());
            } else {
                options.push(arg.clone());
            }
        }
        let [input, output] = <[String; 2]>::try_from(folders).ok()?;
        Some(params(&[
            ("command", c.command.clone()),
            ("runnerArgs", join_args(&c.args[..at])),
            ("builder", builder),
            ("input", input),
            ("output", output),
            ("options", join_args(&options)),
        ]))
    },
};

pub(super) static PYTEST: Type = Type {
    id: "pytest",
    label: "pytest",
    owns_cwd: false,
    defaults: &[("command", "pytest")],
    fields: &[
        req("command", "Command"),
        f("runnerArgs", "Runner arguments"),
        f("target", "Target"),
        f("options", "pytest options"),
    ],
    line: |q| {
        let mut args = words(q, "runnerArgs");
        args.extend(words(q, "target"));
        args.extend(words(q, "options"));
        line(if p(q, "command").trim().is_empty() { "pytest" } else { p(q, "command").trim() }, args)
    },
    from: |c| {
        if c.kind != "pytest" {
            return None;
        }
        let m = c.args.iter().position(|a| a == "-m");
        let runner = if c.args.starts_with(&["run".into(), "pytest".into()]) {
            2
        } else if let Some(m) = m.filter(|m| c.args.get(m + 1).is_some_and(|a| a == "pytest")) {
            m + 2
        } else if name_of(&c.command) == "pytest" {
            0
        } else {
            return None;
        };
        let rest = &c.args[runner..];
        let (target, options) = match rest.split_first() {
            Some((t, o)) if !t.starts_with('-') => (join_args(std::slice::from_ref(t)), join_args(o)),
            _ => (String::new(), join_args(rest)),
        };
        Some(params(&[
            ("command", c.command.clone()),
            ("runnerArgs", join_args(&c.args[..runner])),
            ("target", target),
            ("options", options),
        ]))
    },
};

/// Where `node --inspect` listens unless it is told a port.
pub const NODE_INSPECTOR_PORT: &str = "9229";

/// WebStorm's Attach to Node.js/Chrome: the JavaScript debugger attaches to the inspector of a process started with
/// `--inspect`. Run attaches too: there is nothing to start.
pub(super) static NODE_ATTACH: Type = Type {
    id: "node-attach",
    label: "Attach to Node.js",
    owns_cwd: false,
    defaults: &[("host", "localhost"), ("port", NODE_INSPECTOR_PORT)],
    fields: &[
        req("host", "Host"),
        req("port", "Port"),
        f("localRoot", "Local directory"),
        f("remoteRoot", "Remote directory"),
        check("reconnect", "Reconnect automatically"),
    ],
    line: |q| line("node-inspector", vec![node_inspector_address(q)]),
    from: |_| None,
};

/// `host:port` of an Attach to Node.js configuration.
pub fn node_inspector_address(q: &Params) -> String {
    let host = Some(p(q, "host").trim()).filter(|h| !h.is_empty()).unwrap_or("localhost");
    let port = Some(p(q, "port").trim()).filter(|h| !h.is_empty()).unwrap_or(NODE_INSPECTOR_PORT);
    format!("{host}:{port}")
}
