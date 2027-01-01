//! Erlang, Elixir and Gleam projects.

use super::{ConfigExt, config, read, read_toml, wrapper};
use crate::RunConfig;
use std::fs;
use std::path::Path;

// ---------------------------------------------------------------- rebar3 / mix / gleam

/// rebar3 (Erlang): the shell with the applications started, the EUnit tests and, with
/// `*_SUITE.erl` suites, Common Test. A `rebar3` script in the project wins over the PATH.
pub(super) fn detect_rebar(root: &Path, out: &mut Vec<RunConfig>) {
    let rebar = wrapper(root, "rebar3", "rebar3.cmd", "rebar3");
    out.push(config("rebar3:shell", "rebar3 shell", "rebar3", &rebar, &["shell"]));
    out.push(config("rebar3:eunit", "rebar3 eunit", "rebar3", &rebar, &["eunit"]).test());
    let suites = |dir: &Path| {
        fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().ends_with("_SUITE.erl"))
    };
    let mut apps = ide_core::project_roots::children(&root.join("apps"))
        .into_iter()
        .chain(ide_core::project_roots::children(&root.join("lib")));
    if suites(&root.join("test")) || apps.any(|app| suites(&app.join("test"))) {
        out.push(config("rebar3:ct", "rebar3 ct", "rebar3", &rebar, &["ct"]).test());
    }
}

/// Mix (Elixir): the application in IEx (`phx.server` for Phoenix) and its ExUnit tests.
pub(super) fn detect_mix(root: &Path, out: &mut Vec<RunConfig>) {
    let phoenix = read(&root.join("mix.exs")).is_some_and(|src| src.contains("{:phoenix,"));
    if phoenix {
        out.push(config("mix:phx.server", "iex -S mix phx.server", "mix", "iex", &["-S", "mix", "phx.server"]));
    } else {
        out.push(config("mix:iex", "iex -S mix", "mix", "iex", &["-S", "mix"]));
    }
    out.push(config("mix:test", "mix test", "mix", "mix", &["test"]).test());
}

/// Gleam: `gleam run` when the main module (`src/<name>.gleam`) defines `pub fn main`, and
/// `gleam test`.
pub(super) fn detect_gleam(root: &Path, out: &mut Vec<RunConfig>) {
    static MAIN: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?m)^pub\s+fn\s+main\s*\(").unwrap());
    let name = read_toml(&root.join("gleam.toml")).and_then(|t| t.get("name")?.as_str().map(str::to_owned));
    if let Some(name) = name {
        let source = format!("src/{name}.gleam");
        if read(&root.join(&source)).is_some_and(|src| MAIN.is_match(&src)) {
            let mut run = config("gleam:run", "gleam run", "gleam", "gleam", &["run"]);
            run.extras.params.insert("source".into(), source);
            out.push(run);
        }
    }
    out.push(config("gleam:test", "gleam test", "gleam", "gleam", &["test"]).test());
}
