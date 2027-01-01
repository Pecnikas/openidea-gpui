//! C, C++ and Gleam programs and tests.

use super::*;

pub(super) fn cpp(text: &str) -> Vec<Target> {
    let mut out: Vec<Target> = text
        .lines()
        .enumerate()
        .filter(|(_, l)| is_c_main(l))
        .map(|(row, _)| Target { row: row as u32, kind: Kind::Main, name: "main".into(), path: Vec::new() })
        .collect();
    out.extend(crate::lang::native::cpptests::declarations(text).into_iter().map(|t| Target {
        row: t.line,
        kind: Kind::Test,
        name: t.path.join("."),
        path: t.path,
    }));
    out.sort_by_key(|t| t.row);
    out
}

/// `int main(` / `void main(` at the start of a line (web: `standaloneTargets`).
fn is_c_main(line: &str) -> bool {
    let t = line.trim_start();
    let Some(after) = t.strip_prefix("int").or_else(|| t.strip_prefix("void")) else { return false };
    let rest = after.trim_start();
    rest.len() < after.len() && rest.strip_prefix("main").is_some_and(|r| r.trim_start().starts_with('('))
}

/// A C or C++ source file, whose targets run through the CMake target that builds it.
pub fn is_native(path: &Path) -> bool {
    matches!(path.extension().and_then(|e| e.to_str()), Some("c" | "cc" | "cpp" | "cxx" | "c++"))
}

/// Whether a CMake target's `cmakeSources` (canonical absolute paths, one per line) list `file`.
fn builds(config: &RunConfig, file: &Path, canonical: &Option<std::path::PathBuf>) -> bool {
    let Some(sources) = config.extras.params.get("cmakeSources") else { return false };
    let file = file.to_string_lossy().replace('\\', "/");
    let canonical = canonical.as_ref().map(|c| c.to_string_lossy().replace('\\', "/"));
    sources.lines().any(|s| s == file || canonical.as_deref() == Some(s))
}

/// The CMake target that runs a C / C++ `kind` of `file` (web: `cmakeTargets`, `cppTestExecutable`): for a test, the
/// GoogleTest, Catch2 or doctest executable built from it; for `main`, its application.
pub fn native_owner<'a>(kind: Kind, file: &Path, configs: &'a [RunConfig]) -> Option<&'a RunConfig> {
    let canonical = file.canonicalize().ok().filter(|c| c != file);
    let mut owners = configs.iter().filter(|c| builds(c, file, &canonical));
    match kind {
        Kind::Test => owners.find(|c| {
            c.extras
                .test_runner
                .as_deref()
                .and_then(crate::lang::native::cpptests::CppFramework::from_runner)
                .is_some_and(|f| f != crate::lang::native::cpptests::CppFramework::Ctest)
        }),
        _ => {
            let owners: Vec<&RunConfig> = owners.collect();
            owners.iter().find(|c| !c.is_test).or(owners.first()).copied()
        }
    }
}

/// The configuration that runs a C / C++ target (web: `cppTestProduction`): the CMake target, for a test with its
/// framework's filter for the declaration that `line` starts with (its arguments may be wrapped into the next lines).
pub fn native_config(target: &Target, file: &Path, rel: &str, line: &str, configs: &[RunConfig]) -> Option<RunConfig> {
    let owner = native_owner(target.kind, file, configs)?;
    if target.kind != Kind::Test {
        return Some(owner.clone());
    }
    let framework = crate::lang::native::cpptests::CppFramework::from_runner(owner.extras.test_runner.as_deref()?)?;
    let test = crate::lang::native::cpptests::declarations(line).into_iter().next().filter(|t| t.line == 0)?;
    let mut config = owner.clone();
    config.id = format!("context:target:{}:{rel}:{}", owner.id, test.path.join("/"));
    config.name = target.name.clone();
    config.args.extend(crate::lang::native::cpptests::filter(framework, &test));
    config.detected = true;
    Some(config)
}

pub fn is_gleam(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "gleam")
}

/// The configuration of the nearest `gleam.toml` project that runs the file at `rel`: `gleam test` for any file under
/// its `test/`, `gleam run` for its main module.
pub fn gleam_config(rel: &str, configs: &[RunConfig]) -> Option<RunConfig> {
    let rel = slashes(rel);
    let nearest = configs
        .iter()
        .filter(|c| c.kind == "gleam" && c.detected)
        .filter_map(|c| {
            let module = c.extras.module.as_deref().unwrap_or_default();
            let inner = if module.is_empty() { &*rel } else { rel.strip_prefix(module)?.strip_prefix('/')? };
            Some((module.len(), inner, c))
        })
        .collect::<Vec<_>>();
    let depth = nearest.iter().map(|(depth, ..)| *depth).max()?;
    let runs = |inner: &str, c: &RunConfig| {
        if inner.starts_with("test/") { c.is_test } else { c.extras.params.get("source").is_some_and(|s| s == inner) }
    };
    nearest.into_iter().find(|(d, inner, c)| *d == depth && runs(inner, c)).map(|(.., c)| c.clone())
}

/// A Gleam file's `pub fn main`; a file below a `test/` folder without one runs as a whole.
pub(super) fn gleam(text: &str, rel: &str) -> Vec<Target> {
    let main = text.lines().position(|l| {
        let mut words = l.split_whitespace();
        l.starts_with("pub")
            && (words.next(), words.next()) == (Some("pub"), Some("fn"))
            && words.collect::<String>().starts_with("main(")
    });
    let test = rel.starts_with("test/") || rel.contains("/test/");
    let name = if test { "gleam test" } else { "gleam run" };
    let row = main.or(test.then_some(0));
    row.map(|row| Target { row: row as u32, kind: Kind::Main, name: name.into(), path: Vec::new() })
        .into_iter()
        .collect()
}

/// The configuration that runs the `main` of a C or C++ file no CMake target builds (web: `compiled`): the file is
/// compiled on its own into the run cache by a before launch step, so Debug launches the same binary.
pub fn single_file_config(file: &Path, rel: &str) -> Option<RunConfig> {
    let c = file.extension().and_then(|e| e.to_str()) == Some("c");
    let tools: &[&str] = if c { &["clang", "gcc", "cc"] } else { &["clang++", "g++", "c++"] };
    let search = ide_core::tool_path::search_path();
    let compiler =
        tools.iter().copied().find(|t| ide_core::process::find_executable(t, &search).is_some()).unwrap_or(tools[2]);
    let params = [
        ("file", file.to_string_lossy().into_owned()),
        ("compiler", compiler.to_owned()),
        ("flags", if c { "" } else { "-std=c++17" }.to_owned()),
    ];
    let config = RunConfig {
        id: format!("context:file:{rel}"),
        name: file.file_name()?.to_string_lossy().into_owned(),
        kind: "cc".into(),
        command: String::new(),
        args: Vec::new(),
        cwd: Some(file.parent()?.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: Some("lldb-dap".into()),
        allow_parallel: false,
        extras: Default::default(),
    };
    let ty = crate::exec::runtypes::type_for("cc")?;
    Some(ty.apply(config, params.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect()))
}
