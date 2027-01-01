//! Python programs, web applications and tests.

use super::{ConfigExt, config, read, read_toml};
use crate::RunConfig;
use std::collections::HashSet;
use std::fs;
use std::path::Path;

// ---------------------------------------------------------------- python

/// How to invoke tools inside the project's Python environment.
pub(super) enum PyEnv {
    /// `uv run …`, `poetry run …`, `pdm run …`
    Runner(&'static str),
    /// A project-local virtualenv directory (relative to root).
    Venv(String),
    /// A pixi environment directory `.pixi/envs/<env>` (relative to root); tools
    /// also run as `pixi run …`, the interpreter directly for the debugger.
    Pixi(String),
    System,
}

impl PyEnv {
    fn detect(root: &Path) -> Self {
        if root.join("uv.lock").is_file() {
            return Self::Runner("uv");
        }
        if root.join("poetry.lock").is_file() {
            return Self::Runner("poetry");
        }
        if root.join("pdm.lock").is_file() {
            return Self::Runner("pdm");
        }
        for venv in [".venv", "venv"] {
            if root.join(venv).join(Self::bin_dir()).join(Self::python_exe()).is_file() {
                return Self::Venv(venv.to_owned());
            }
        }
        if let Some(env) = Self::pixi_env(root) {
            return Self::Pixi(env);
        }
        Self::System
    }

    /// [`PyEnv::detect`] of `dir`, else of the first of its parents up to `top` that has an
    /// environment: a Django project in `src/` uses the virtualenv or lock file next to it.
    /// Paths stay relative to `dir`.
    fn detect_within(top: &Path, dir: &Path) -> Self {
        for (up, base) in dir.ancestors().enumerate() {
            if !base.starts_with(top) {
                break;
            }
            let parent = "../".repeat(up);
            match Self::detect(base) {
                Self::System => {}
                Self::Venv(v) => return Self::Venv(format!("{parent}{v}")),
                Self::Pixi(v) => return Self::Pixi(format!("{parent}{v}")),
                runner => return runner,
            }
        }
        Self::System
    }

    /// The first pixi environment `.pixi/envs/<env>` holding a Python, relative
    /// to the root, in name order.
    fn pixi_env(root: &Path) -> Option<String> {
        let envs = root.join(".pixi/envs");
        let mut dirs: Vec<_> =
            std::fs::read_dir(&envs).into_iter().flatten().flatten().map(|e| e.path()).filter(|d| d.is_dir()).collect();
        dirs.sort_by_key(|d| d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
        dirs.iter()
            .find(|d| d.join(Self::python_exe()).is_file() || d.join("bin").join(Self::python_exe()).is_file())
            .and_then(|d| d.strip_prefix(root).ok())
            .map(|rel| rel.to_string_lossy().replace('\\', "/"))
    }

    pub(super) fn bin_dir() -> &'static str {
        if cfg!(windows) { "Scripts" } else { "bin" }
    }

    pub(super) fn python_exe() -> &'static str {
        if cfg!(windows) { "python.exe" } else { "python" }
    }

    /// `(command, leading args)` to run `tool`, e.g. `("uv", ["run", "pytest"])`.
    fn tool(&self, root: &Path, tool: &str) -> (String, Vec<String>) {
        match self {
            Self::Runner(r) => ((*r).to_owned(), vec!["run".into(), tool.into()]),
            Self::Venv(v) => {
                let exe = if cfg!(windows) { format!("{tool}.exe") } else { tool.to_owned() };
                let rel = format!("{v}/{}/{exe}", Self::bin_dir());
                if root.join(&rel).is_file() {
                    (rel, Vec::new())
                } else {
                    let py = format!("{v}/{}/{}", Self::bin_dir(), Self::python_exe());
                    (py, vec!["-m".into(), tool.into()])
                }
            }
            Self::System => (tool.to_owned(), Vec::new()),
            // A pixi env's executables sit in `bin` (Unix) or `Scripts` (Windows)
            // like a venv's; else `pixi run` finds the tool.
            Self::Pixi(v) => {
                let exe = if cfg!(windows) { format!("{tool}.exe") } else { tool.to_owned() };
                for bin in ["Scripts", "bin"] {
                    let rel = format!("{v}/{bin}/{exe}");
                    if root.join(&rel).is_file() {
                        return (rel, Vec::new());
                    }
                }
                ("pixi".to_owned(), vec!["run".into(), tool.into()])
            }
        }
    }

    /// Whether a project virtualenv has `tool` installed.
    fn has_tool(&self, root: &Path, tool: &str) -> bool {
        let Self::Venv(v) = self else { return false };
        let exe = if cfg!(windows) { format!("{tool}.exe") } else { tool.to_owned() };
        root.join(v).join(Self::bin_dir()).join(exe).is_file()
    }

    fn python(&self) -> (String, Vec<String>) {
        match self {
            Self::Runner(r) => ((*r).to_owned(), vec!["run".into(), "python".into()]),
            Self::Venv(v) => (format!("{v}/{}/{}", Self::bin_dir(), Self::python_exe()), Vec::new()),
            Self::Pixi(v) => (Self::pixi_python(v), Vec::new()),
            Self::System => ((if cfg!(windows) { "python" } else { "python3" }).to_owned(), Vec::new()),
        }
    }

    /// `<env>/python.exe` (Windows) or `<env>/bin/python` of a pixi environment.
    fn pixi_python(env: &str) -> String {
        if cfg!(windows) {
            format!("{env}/{}", Self::python_exe())
        } else {
            format!("{env}/bin/{}", Self::python_exe())
        }
    }
}

/// The interpreter an imported debugger configuration runs with, as `(command, leading args)`:
/// a project virtualenv's `python` (what the debugger launches directly), else the detected
/// environment's (`uv run python`, `python3`). The command is relative to the root.
pub(crate) fn project_python(root: &Path) -> (String, Vec<String>) {
    for venv in [".venv", "venv"] {
        let rel = format!("{venv}/{}/{}", PyEnv::bin_dir(), PyEnv::python_exe());
        if root.join(&rel).is_file() {
            return (rel, Vec::new());
        }
    }
    if let Some(env) = PyEnv::pixi_env(root) {
        return (PyEnv::pixi_python(&env), Vec::new());
    }
    PyEnv::detect(root).python()
}

fn py_config(
    id: String,
    name: String,
    kind: &str,
    (command, mut args): (String, Vec<String>),
    extra: &[&str],
) -> RunConfig {
    args.extend(extra.iter().map(|a| (*a).to_owned()));
    let mut c = config(id, name, kind, &command, &[]);
    c.args = args;
    c.debug("debugpy")
}

/// The variable a module-level `name = Flask(...)` / `name = FastAPI(...)` assigns, if any.
fn web_app(text: &str, class: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let (var, value) = line.split_once('=')?;
        let var = var.trim_end().split(':').next()?.trim_end();
        (is_ident(var) && is_web_app_call(value, class)).then(|| var.to_owned())
    })
}

/// Whether `value` starts with a `Flask(...)` / `FastAPI(...)` or `flask.Flask(...)` / `fastapi.FastAPI(...)` call.
fn is_web_app_call(value: &str, class: &str) -> bool {
    let value = value.trim_start();
    let value = value.strip_prefix(&format!("{}.", class.to_lowercase())).unwrap_or(value);
    value.strip_prefix(class).is_some_and(|call| call.trim_start().starts_with('('))
}

fn is_ident(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// The names Flask CLI and uvicorn call when they are given a module: `module:create_app()` / `--factory`.
const WEB_APP_FACTORIES: [&str; 2] = ["create_app", "make_app"];

/// The module-level `create_app` / `make_app` factory returning a `Flask(...)` / `FastAPI(...)`
/// instance, if any. A factory that also returns something else, or is a method or nested
/// function, is ignored; only straight-line code in the function's own body is examined.
fn web_app_factory(text: &str, class: &str) -> Option<&'static str> {
    let lines = python_code_lines(text);
    for factory in WEB_APP_FACTORIES {
        let prefix = format!("def {factory}(");
        let Some(start) = lines.iter().position(|(indent, code)| *indent == 0 && code.starts_with(prefix.as_str()))
        else {
            continue;
        };
        let mut end = lines.len();
        for (j, (indent, code)) in lines.iter().enumerate().skip(start + 1) {
            if *indent == 0 && !code.is_empty() {
                end = j;
                break;
            }
        }
        let body = &lines[start + 1..end];
        let Some(base) = body.iter().find(|entry| !entry.1.is_empty()).map(|entry| entry.0) else {
            continue;
        };
        if base > 0 && is_factory_body(body, base, class) {
            return Some(factory);
        }
    }
    None
}

/// Whether a factory body with its statements at indentation `base` returns a `class` instance:
/// directly (`return Flask(...)`) or through a variable assigned to one (`app = Flask(...)`;
/// `return app`). Every return must match one of those forms.
fn is_factory_body(lines: &[(usize, String)], base: usize, class: &str) -> bool {
    let mut assigned: Option<String> = None;
    let mut returns = 0usize;
    let mut other_return = false;
    let mut skip_indent: Option<usize> = None;
    for (indent, code) in lines {
        if code.is_empty() {
            continue;
        }
        if let Some(skip) = skip_indent {
            if *indent > skip {
                continue;
            }
            skip_indent = None;
        }
        // A nested function or class may have returns of its own; ignore its whole body.
        if code.starts_with("def ") || code.starts_with("async def ") || code.starts_with("class ") {
            skip_indent = Some(*indent);
            continue;
        }
        if let Some(expr) = return_expr(code) {
            returns += 1;
            let factory = if expr.is_empty() {
                false
            } else if is_ident(expr) && assigned.as_deref() == Some(expr) {
                true
            } else {
                is_web_app_call(expr, class)
            };
            if !factory {
                other_return = true;
            }
            continue;
        }
        if *indent == base
            && let Some((var, value)) = assignment_parts(code)
        {
            if is_web_app_call(value, class) {
                assigned = Some(var.to_owned());
            } else if assigned.as_deref() == Some(var) {
                assigned = None;
            }
        }
    }
    returns > 0 && !other_return
}

/// For each of a Python file's `lines`, whether it starts inside a triple-quoted string: its indentation and words are
/// text there, not code.
pub fn python_string_lines<'a>(lines: impl IntoIterator<Item = &'a str>) -> Vec<bool> {
    let mut open: Option<u8> = None;
    let mut out = Vec::new();
    for line in lines {
        out.push(open.is_some());
        let b = line.as_bytes();
        let mut quote: Option<u8> = None;
        let mut i = 0;
        while i < b.len() {
            let c = b[i];
            let triple = b[i..].starts_with(&[c; 3]);
            i += 1;
            match (open, quote) {
                _ if c == b'\\' => i += 1,
                (Some(q), _) if c == q && triple => (open, i) = (None, i + 2),
                (None, Some(q)) if c == q => quote = None,
                (None, None) if c == b'#' => break,
                (None, None) if matches!(c, b'"' | b'\'') => {
                    if triple {
                        (open, i) = (Some(c), i + 2);
                    } else {
                        quote = Some(c);
                    }
                }
                _ => {}
            }
        }
    }
    out
}

/// Lines of Python code with comments removed and string literals blanked, paired with their
/// leading whitespace width. This keeps calls in comments and docstrings out of the scan.
fn python_code_lines(text: &str) -> Vec<(usize, String)> {
    let mut lines = Vec::new();
    let mut triple: Option<char> = None;
    for raw in text.lines() {
        let indent = raw.chars().take_while(|c| *c == ' ' || *c == '\t').count();
        let chars: Vec<char> = raw.chars().collect();
        let mut code = String::new();
        let mut quote: Option<char> = None;
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if let Some(q) = triple {
                if c == '\\' {
                    i += 2;
                } else if c == q && i + 2 < chars.len() && chars[i + 1] == q && chars[i + 2] == q {
                    triple = None;
                    code.push_str("\"\"");
                    i += 3;
                } else {
                    i += 1;
                }
                continue;
            }
            if let Some(q) = quote {
                if c == '\\' {
                    i += 2;
                } else if c == q {
                    quote = None;
                    i += 1;
                } else {
                    i += 1;
                }
                continue;
            }
            match c {
                '#' => break,
                '"' | '\'' => {
                    if i + 2 < chars.len() && chars[i + 1] == c && chars[i + 2] == c {
                        triple = Some(c);
                        code.push_str("\"\"");
                        i += 3;
                    } else {
                        quote = Some(c);
                        code.push_str("\"\"");
                        i += 1;
                    }
                }
                _ => {
                    code.push(c);
                    i += 1;
                }
            }
        }
        lines.push((indent, code.trim().to_owned()));
    }
    lines
}

/// The expression of a `return` statement (empty for a bare `return`), if `line` is one.
fn return_expr(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("return")?;
    if let Some(c) = rest.chars().next()
        && (c.is_alphanumeric() || c == '_')
    {
        return None;
    }
    Some(rest.trim())
}

/// `name = value` or `name: Type = value` on one line, where `name` is an identifier.
fn assignment_parts(line: &str) -> Option<(&str, &str)> {
    for (i, _) in line.match_indices('=') {
        let prev = line[..i].chars().next_back();
        let next = line[i + 1..].chars().next();
        if next == Some('=')
            || matches!(prev, Some('=' | '!' | '<' | '>' | '+' | '-' | '*' | '/' | '%' | '&' | '|' | '^' | '@' | ':'))
        {
            continue;
        }
        let var = line[..i].trim_end().split(':').next()?.trim_end();
        return is_ident(var).then_some((var, line[i + 1..].trim_start()));
    }
    None
}

/// The `run` configuration for a FastAPI app or factory: `python -m uvicorn module:name [--factory] --reload`.
fn fastapi_config(dir: &str, module: &str, target: &str, factory: bool, python: (String, Vec<String>)) -> RunConfig {
    let app = format!("{module}:{target}");
    let mut args = vec!["-m", "uvicorn", app.as_str()];
    if factory {
        args.push("--factory");
    }
    args.push("--reload");
    if !dir.is_empty() {
        args.extend(["--app-dir", "src"]);
    }
    py_config(format!("fastapi:{dir}{app}"), format!("uvicorn {app}"), "fastapi", python, &args)
}

/// The `flask run` configuration for the given `FLASK_APP` value.
fn flask_config(app: String, python: (String, Vec<String>)) -> RunConfig {
    // `FLASK_APP` / `FLASK_DEBUG`, which every Flask reads (`--app` / `--debug` need 2.2).
    let mut c =
        py_config(format!("flask:{app}"), format!("flask run ({app})"), "flask", python, &["-m", "flask", "run"]);
    c.env.insert("FLASK_APP".into(), app);
    c.env.insert("FLASK_DEBUG".into(), "1".into());
    c
}

/// Whether the Python project at `root` runs its tests with pytest (its configuration, requirements or tests).
pub fn uses_pytest(root: &Path) -> bool {
    if ["pytest.ini", "tox.ini", "conftest.py"].iter().any(|f| root.join(f).is_file()) {
        return true;
    }
    if read(&root.join("setup.cfg")).is_some_and(|s| s.contains("[tool:pytest]")) {
        return true;
    }
    // A `tests` folder alone means pytest unless its tests are the standard library's unittest.
    if read(&root.join("pyproject.toml"))
        .is_some_and(|py| py.contains("pytest") || (root.join("tests").is_dir() && !uses_unittest(root)))
    {
        return true;
    }
    ["requirements.txt", "requirements-dev.txt", "requirements_dev.txt", "dev-requirements.txt"]
        .iter()
        .any(|f| read(&root.join(f)).is_some_and(|s| s.contains("pytest")))
}

/// Whether the project's test modules (`test*.py` at the root and in `tests/` / `test/`) use the
/// standard library's unittest and none of them pytest.
pub(super) fn uses_unittest(root: &Path) -> bool {
    const MAX_TEST_MODULES: usize = 50;
    let mut found = false;
    for dir in [root.to_path_buf(), root.join("tests"), root.join("test")] {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        // Filter to `test*.py` before taking the bounded window, so cache, metadata and data
        // files cannot push the test modules out of it.
        let modules = entries.flatten().filter(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.starts_with("test") && name.ends_with(".py")
        });
        for entry in modules.take(MAX_TEST_MODULES) {
            let Some(text) = read(&entry.path()) else { continue };
            if text
                .lines()
                .any(|l| l.trim_start().starts_with("import pytest") || l.trim_start().starts_with("from pytest"))
            {
                return false;
            }
            found |= text.lines().any(|l| {
                let l = l.trim_start();
                l.starts_with("import unittest") || l.starts_with("from unittest")
            });
        }
    }
    found
}

/// The `FLASK_APP` of the project's Flask application, as its detected `flask run` configuration names it.
pub fn flask_app(root: &Path) -> Option<String> {
    let mut found = Vec::new();
    detect_python(root, root, &mut found);
    found.into_iter().filter(|c| c.kind == "flask").find_map(|mut c| c.env.remove("FLASK_APP"))
}

/// Python configurations of the project at `root`, a folder of the opened project `top`.
pub(super) fn detect_python(top: &Path, root: &Path, out: &mut Vec<RunConfig>) {
    let markers = ["pyproject.toml", "setup.py", "setup.cfg", "requirements.txt", "pytest.ini", "tox.ini", "manage.py"];
    let env = PyEnv::detect_within(top, root);
    // A project virtualenv or pixi environment marks a Python project too
    // (scripts + tests without packaging files).
    let venv = matches!(env, PyEnv::Venv(_) | PyEnv::Pixi(_));
    if !venv && !markers.iter().any(|m| root.join(m).is_file()) {
        return;
    }
    if root.join("manage.py").is_file() {
        out.push(py_config(
            "django:runserver".into(),
            "manage.py runserver".into(),
            "django",
            env.python(),
            &["manage.py", "runserver"],
        ));
    }
    // `src/main.py` runs as `main` with `src` on the path (uvicorn `--app-dir`, a file path for `FLASK_APP`).
    let apps = [
        ("app.py", "app"),
        ("wsgi.py", "wsgi"),
        ("main.py", "main"),
        ("app/main.py", "app.main"),
        // The other places `fastapi dev` looks for an app.
        ("api.py", "api"),
        ("app/app.py", "app.app"),
        ("app/api.py", "app.api"),
    ];
    let candidates: Vec<(&str, &str, &str, String)> = ["", "src/"]
        .into_iter()
        .flat_map(|dir| apps.map(|(file, module)| (dir, file, module)))
        .filter_map(|(dir, file, module)| {
            read(&root.join(format!("{dir}{file}"))).map(|text| (dir, file, module, text))
        })
        .collect();
    // A module-level assignment wins over a factory, even one in another candidate file.
    let mut explicit = false;
    for (dir, file, module, text) in &candidates {
        let (dir, file, module, text) = (*dir, *file, *module, text.as_str());
        if let Some(var) = web_app(text, "FastAPI").or_else(|| web_app(text, "Starlette")) {
            explicit = true;
            out.push(fastapi_config(dir, module, var.as_str(), false, env.python()));
        } else if let Some(var) = web_app(text, "Flask") {
            explicit = true;
            let target = if dir.is_empty() { module.to_owned() } else { format!("{dir}{file}") };
            let app = if var == "app" { target } else { format!("{target}:{var}") };
            out.push(flask_config(app, env.python()));
        }
    }
    if !explicit {
        for (dir, file, module, text) in &candidates {
            let (dir, file, module, text) = (*dir, *file, *module, text.as_str());
            if let Some(factory) = web_app_factory(text, "FastAPI") {
                out.push(fastapi_config(dir, module, factory, true, env.python()));
            } else if let Some(factory) = web_app_factory(text, "Flask") {
                let target = if dir.is_empty() { module.to_owned() } else { format!("{dir}{file}") };
                out.push(flask_config(format!("{target}:{factory}()"), env.python()));
            }
        }
    }
    // `[tool.fastapi] entrypoint = "shop.web:app"`, which `fastapi dev` runs.
    let entry = read_toml(&root.join("pyproject.toml"))
        .and_then(|t| Some(t.get("tool")?.get("fastapi")?.get("entrypoint")?.as_str()?.to_owned()));
    if let Some((module, app)) = entry.as_deref().and_then(|e| e.split_once(':')) {
        let named = module.split('.').all(is_ident) && is_ident(app);
        let file = format!("{}.py", module.replace('.', "/"));
        let src = !root.join(&file).is_file() && root.join("src").join(&file).is_file();
        let config = fastapi_config(if src { "src/" } else { "" }, module, app, false, env.python());
        if named && !out.iter().any(|c| c.id == config.id) {
            out.push(config);
        }
    }
    let mut modules = Vec::new();
    for base in [root.to_path_buf(), root.join("src")] {
        for dir in ide_core::project_roots::children(&base) {
            let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let ident = !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_');
            if ident && !matches!(name.as_str(), "venv" | "tests" | "test") && dir.join("__main__.py").is_file() {
                modules.push(name);
            }
        }
    }
    modules.sort();
    modules.dedup();
    for m in modules {
        out.push(py_config(
            format!("python:module:{m}"),
            format!("python -m {m}"),
            "python",
            env.python(),
            &["-m", &m],
        ));
    }
    // `[project.scripts]` and Poetry's: each entry point runs as its console script would, `sys.exit(func())`, on the
    // project interpreter; a src layout's package is found without installing the project.
    let scripts = read_toml(&root.join("pyproject.toml"));
    let table = |path: &[&str]| {
        let (first, rest) = path.split_first()?;
        let start = scripts.as_ref()?.get(*first)?;
        rest.iter().try_fold(start, |value, key| value.get(key))?.as_table()
    };
    let mut seen = HashSet::new();
    let listed = [table(&["project", "scripts"]), table(&["tool", "poetry", "scripts"])];
    for (name, entry) in listed.into_iter().flatten().flatten() {
        // Poetry also takes `{ reference = "a:b", type = "console" }`; other types are no Python entry points.
        let console = entry.get("type").is_none_or(|t| t.as_str() == Some("console"));
        let entry = entry.as_str().or_else(|| entry.get("reference").filter(|_| console)?.as_str());
        let Some((module, func)) = entry.and_then(|e| e.split_once(':')) else { continue };
        let (module, func) = (module.trim(), func.trim());
        if !seen.insert(name) {
            continue;
        }
        let ident = |s: &str| {
            !s.is_empty() && s.split('.').all(|p| !p.is_empty() && p.chars().all(|c| c.is_alphanumeric() || c == '_'))
        };
        if !ident(module) || !ident(func) {
            continue;
        }
        let top = module.split('.').next().unwrap_or(module);
        let src = !root.join(top).exists() && root.join("src").join(top).exists();
        let (head, attr) = func.split_once('.').unwrap_or((func, ""));
        let call = if attr.is_empty() { format!("{head}()") } else { format!("{head}.{attr}()") };
        let code = format!(
            "import sys; {}from {module} import {head}; sys.exit({call})",
            if src { "sys.path[:0] = ['src']; " } else { "" }
        );
        out.push(py_config(format!("python:script:{name}"), name.clone(), "python", env.python(), &["-c", &code]));
    }
    // Only an environment of the folder itself makes it a pytest project: one borrowed from a
    // parent would give every folder with a `requirements.txt` its own pytest run. Runner
    // environments (uv, poetry, pdm) are recognized when pytest is declared, via `uses_pytest`,
    // since `has_tool` only inspects a local virtualenv.
    let own_pytest = matches!(env, PyEnv::Venv(ref v) if !v.starts_with("../")) && env.has_tool(root, "pytest");
    if uses_pytest(root) || own_pytest {
        out.push(py_config("pytest".into(), "pytest".into(), "pytest", env.tool(root, "pytest"), &[]).test());
    } else if !root.join("manage.py").is_file() && uses_unittest(root) {
        out.push(
            py_config("unittest".into(), "python -m unittest".into(), "unittest", env.python(), &["-m", "unittest"])
                .test(),
        );
    }
    // After pytest: a project set up for pytest (pytest-django) keeps it as the default test runner.
    if root.join("manage.py").is_file() {
        out.push(
            py_config(
                "django:test".into(),
                "manage.py test".into(),
                "django-test",
                env.python(),
                &["manage.py", "test"],
            )
            .test(),
        );
    }
}
