//! Expand Macros in File and in Module (Rust): a whole module as `cargo expand` shows it, in a read-only tab. One call
//! or derive is [`crate::lang::rust::macroexp`]. cargo-expand is used when it is installed; nothing is installed or changed.

use crate::shell::workspace::Workspace;
use crate::ui::prompt::Level;
use gpui_kit::*;
use ide_core::{IdeError, IdeEvent, IdeResult, TaskId};
use ide_run::RunConfig;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;

actions!(rust, [ExpandMacrosInFile, ExpandMacrosInModule]);

const TOOL: &str = "cargo-expand";
/// How long an expansion stays in the cache: its tab may come back with the session.
const KEPT: std::time::Duration = std::time::Duration::from_secs(7 * 24 * 60 * 60);

/// What is expanded: the package's folder and the arguments of `cargo expand`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub package: PathBuf,
    pub args: Vec<String>,
    /// The file name of the tab.
    pub name: String,
}

/// The module that cargo makes of `rel`, a path with `/` in its package, from the root of its target.
fn module_of(rel: &str) -> Vec<String> {
    let inner = match rel.strip_prefix("src/").filter(|r| !r.starts_with("bin/")) {
        Some(inner) => inner,
        // `tests/it/cases.rs`: `cases` of the target `it`; `tests/it.rs` is a root.
        None => {
            let rest = ["src/bin/", "tests/", "examples/", "benches/"].iter().find_map(|f| rel.strip_prefix(f));
            rest.and_then(|r| r.split_once('/')).map_or("", |(_, inner)| inner)
        }
    };
    let mut names: Vec<String> = inner.trim_end_matches(".rs").split('/').map(str::to_owned).collect();
    let root = names.len() == 1 && matches!(names[0].as_str(), "" | "lib" | "main");
    if root || names.last().is_some_and(|n| n == "mod") {
        names.pop();
    }
    names
}

/// The request for the Rust file at `path` and the modules `inline` in it around the caret, `tests` when one of them is
/// only there in a test build. `chosen` are the `package/feature`s of the Cargo tool window.
pub fn request(path: &Path, inline: &[String], tests: bool, chosen: &[String]) -> Result<Request, String> {
    let of = |dir: &&Path| {
        let manifest: Option<toml::Table> = std::fs::read_to_string(dir.join("Cargo.toml")).ok()?.parse().ok();
        Some(manifest?.get("package")?.get("name")?.as_str()?.to_owned())
    };
    let Some((dir, package)) = path.ancestors().skip(1).find_map(|dir| Some((dir, of(&dir)?))) else {
        return Err("The file is in no Cargo package".into());
    };
    let rel = path.strip_prefix(dir).unwrap_or(path).to_string_lossy().replace('\\', "/");
    let target = match ide_buildfiles::cargotargets::of_file(dir, &rel) {
        Some(target) => target,
        // A module of the library and of a program.
        None if rel.starts_with("src/") => {
            ide_buildfiles::cargotargets::Selected { args: vec!["--lib".into()], ..Default::default() }
        }
        None => return Err("The file is in no target of its Cargo package".into()),
    };
    let mut module = module_of(&rel);
    module.extend(inline.iter().cloned());
    let mut args = vec!["expand".to_owned(), "--color".into(), "never".into()];
    args.extend(target.args);
    let mut features = target.features;
    for feature in chosen.iter().filter_map(|f| f.split_once('/')).filter(|(p, _)| *p == package).map(|(_, f)| f) {
        if !features.iter().any(|f| f == feature) {
            features.push(feature.to_owned());
        }
    }
    if !features.is_empty() {
        args.extend(["--features".into(), features.join(",")]);
    }
    if tests {
        args.push("--tests".into());
    }
    let mut name = package.replace('-', "_");
    if !module.is_empty() {
        args.push(module.join("::"));
        name = format!("{name}_{}", module.join("_"));
    }
    Ok(Request { package: dir.to_path_buf(), args, name: format!("{name}_expanded.rs") })
}

/// Runs the request and gives what it wrote. Blocking; `cancelled` says that it was stopped.
fn run(request: &Request, config: &RunConfig, started: impl FnOnce(u32)) -> IdeResult<String> {
    let mut command = std::process::Command::new("cargo");
    ide_core::process::prepare(command.current_dir(&request.package).args(&request.args));
    command.envs(&config.env).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = ide_core::process::own_group(&mut command).spawn()?;
    started(child.id());
    let (mut out, mut err) = (child.stdout.take(), child.stderr.take());
    let log = std::thread::spawn(move || {
        let mut text = Vec::new();
        err.as_mut().map(|e| e.read_to_end(&mut text));
        String::from_utf8_lossy(&text).into_owned()
    });
    let mut text = Vec::new();
    if let Some(out) = &mut out {
        out.read_to_end(&mut text)?;
    }
    let status = child.wait()?;
    let log = log.join().unwrap_or_default();
    let text = String::from_utf8_lossy(&text).into_owned();
    if status.success() && !text.trim().is_empty() {
        return Ok(text);
    }
    Err(IdeError::invalid(refusal(&log)))
}

/// What cargo says went wrong.
fn refusal(log: &str) -> String {
    let lines = || log.lines().map(str::trim).filter(|l| !l.is_empty());
    let error = lines().find(|l| l.starts_with("error")).or_else(|| lines().next_back());
    error.unwrap_or("cargo expand wrote nothing").to_owned()
}

/// A file with the expansion in the folder `cache`, which stays read-only after a restart too. The same expansion is the
/// same file, so that its tab is shown again.
fn stored(cache: &Path, request: &Request, text: &str) -> IdeResult<PathBuf> {
    use std::hash::{Hash as _, Hasher as _};
    for old in std::fs::read_dir(cache).into_iter().flatten().flatten() {
        let aged = old.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age > KEPT));
        if aged {
            for file in std::fs::read_dir(old.path()).into_iter().flatten().flatten() {
                writable(&file.path(), true);
            }
            std::fs::remove_dir_all(old.path()).ok();
        }
    }
    let text = format!("// cargo {}\n\n{}\n", request.args.join(" "), text.trim());
    let mut hash = std::hash::DefaultHasher::new();
    (&request.package, &text).hash(&mut hash);
    let dir = cache.join(format!("{:016x}", hash.finish()));
    let path = dir.join(&request.name);
    if !path.is_file() {
        std::fs::create_dir_all(&dir)?;
        std::fs::write(&path, text)?;
        writable(&path, false);
    }
    Ok(path)
}

fn writable(path: &Path, on: bool) {
    let Ok(mut permissions) = std::fs::metadata(path).map(|m| m.permissions()) else { return };
    // The file is the cache's own, in the user's folder.
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(!on);
    std::fs::set_permissions(path, permissions).ok();
}

fn installed(config: &RunConfig, root: &Path) -> bool {
    let path = config.env.get("PATH").map(|p| std::env::split_paths(p).collect::<Vec<_>>()).unwrap_or_default();
    let home = std::env::var_os("CARGO_HOME").map(PathBuf::from).or_else(|| Some(dirs::home_dir()?.join(".cargo")));
    let file = if cfg!(windows) { format!("{TOOL}.exe") } else { TOOL.to_owned() };
    ide_dap::adapter::resolve_binary(TOOL, root).is_some()
        || path.into_iter().chain(home.map(|h| h.join("bin"))).any(|dir| dir.join(&file).is_file())
}

/// Expands the file of the active editor, or the innermost `mod … { }` around its caret.
pub fn expand(ws: &mut Workspace, module: bool, cx: &mut Context<Workspace>) {
    let Some(view) = ws.active_editor(cx).filter(|v| v.read(cx).language == "rust") else { return };
    let Some(root) = ws.project().map(|p| p.root.clone()) else { return };
    let backend = ws.backend().clone();
    if let Err(e) = crate::backend::here(&backend.host) {
        return ws.notify(Level::Info, e.message, cx);
    }
    let (path, text, caret) = {
        let view = view.read(cx);
        (view.path.clone(), view.text(cx), view.state.read(cx).cursor())
    };
    let (inline, tests) = match module {
        true => backend.host.syntax().rust_modules_at(&text, caret),
        false => Default::default(),
    };
    let features = crate::lang::rust::packages::cargofeatures::chosen(&backend);
    let request = match request(&path, &inline, tests, &features) {
        Ok(request) => request,
        Err(why) => return ws.notify(Level::Error, crate::app::locale::text(&why).to_string(), cx),
    };
    let config = crate::lang::rust::evcxr::console_config(&request.package, Path::new("cargo"));
    let config = crate::lang::rust::evcxr::with_toolchain(config, &backend.host, &backend.window);
    if !installed(&config, &root) {
        let text = "Not installed: {tools}. Install with: cargo install --locked {tools}";
        return ws.notify(Level::Info, crate::app::locale::message(text, "tools", TOOL), cx);
    }
    // cargo reads the files on disk.
    let editors = ws.editors().clone();
    if editors.read(cx).to_save(cx).is_empty() {
        return start(backend, request, config, cx);
    }
    let this = cx.weak_entity();
    let start = move |_: &mut Window, cx: &mut App| {
        this.update(cx, |_, cx| start(backend, request, config, cx)).ok();
    };
    cx.defer(move |cx| editors.update(cx, |e, cx| e.save_all_then(start, cx)));
}

fn start(backend: crate::backend::Backend, request: Request, config: RunConfig, cx: &mut Context<Workspace>) {
    let task = backend.call_trusted(cx, move |host, window| async move {
        let sink = host.window_sink(&window);
        let id = TaskId::next();
        let title = crate::app::locale::message("Expanding {name}", "name", &request.name);
        let report = move |done| {
            let (message, fraction) = (None, None);
            sink.emit(IdeEvent::Task { id, title: title.clone(), message, fraction, done, cancellable: true });
        };
        report(false);
        let cache = host.local_data_dir.join("cache").join("expanded");
        let ran = tokio::task::spawn_blocking(move || {
            let stopped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let mut handle = None;
            let text = run(&request, &config, |pid| {
                let stopped = stopped.clone();
                handle = Some(ide_core::task::on_cancel(id, move || {
                    stopped.store(true, std::sync::atomic::Ordering::SeqCst);
                    ide_core::process::kill_tree_of(pid);
                }));
            });
            drop(handle);
            if stopped.load(std::sync::atomic::Ordering::SeqCst) {
                return Ok(None);
            }
            stored(&cache, &request, &text?).map(Some)
        })
        .await;
        report(true);
        ran.map_err(|e| IdeError::unavailable(e.to_string()))?
    });
    cx.spawn(async move |this, cx| {
        let result = task.await;
        this.update(cx, |ws, cx| match result {
            Ok(Some(path)) => ws.intel().clone().update(cx, |i, cx| i.open_read_only(path, None, cx)),
            Ok(None) => {}
            Err(e) => ws.notify(Level::Error, e.message, cx),
        })
        .ok();
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_file_is_a_module_of_its_target() {
        for (rel, expected) in [
            ("src/lib.rs", ""),
            ("src/main.rs", ""),
            ("src/a.rs", "a"),
            ("src/a/mod.rs", "a"),
            ("src/a/b.rs", "a::b"),
            ("src/a/main.rs", "a::main"),
            ("src/bin/tool.rs", ""),
            ("src/bin/tool/main.rs", ""),
            ("src/bin/tool/part/deep.rs", "part::deep"),
            ("tests/it.rs", ""),
            ("tests/it/cases.rs", "cases"),
        ] {
            assert_eq!(module_of(rel).join("::"), expected, "{rel}");
        }
    }

    #[test]
    fn a_request_names_the_target_the_features_and_the_module() {
        let dir = tempfile::tempdir().unwrap();
        let write = |rel: &str, text: &str| {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            path
        };
        let manifest = "[package]\nname = \"my-app\"\n[[example]]\nname = \"show\"\nrequired-features = [\"ui\"]\n";
        write("Cargo.toml", manifest);
        write("src/lib.rs", "pub mod shop;\n");
        let features = ["my-app/net".to_owned(), "other/x".to_owned(), "my-app/ui".to_owned()];
        let of = |rel: &str, inline: &[&str], tests: bool, features: &[String]| {
            let inline: Vec<String> = inline.iter().map(|m| (*m).to_owned()).collect();
            request(&write(rel, ""), &inline, tests, features).map(|r| (r.args[3..].join(" "), r.name))
        };
        let all = |args: &str, name: &str| Ok((args.to_owned(), name.to_owned()));
        assert_eq!(of("src/shop/cart.rs", &[], false, &[]), all("--lib shop::cart", "my_app_shop_cart_expanded.rs"));
        assert_eq!(
            of("src/shop.rs", &["tests"], true, &features),
            all("--lib --features net,ui --tests shop::tests", "my_app_shop_tests_expanded.rs")
        );
        assert_eq!(
            of("examples/show.rs", &[], false, &features),
            all("--example show --features ui,net", "my_app_expanded.rs")
        );
        assert!(of("build.rs", &[], false, &[]).is_err());
    }

    #[test]
    fn an_expansion_is_kept_read_only_and_only_once() {
        let dir = tempfile::tempdir().unwrap();
        let request = Request {
            package: "/p".into(),
            args: vec!["expand".into(), "--lib".into()],
            name: "app_expanded.rs".into(),
        };
        let path = stored(dir.path(), &request, "fn a() {}\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "// cargo expand --lib\n\nfn a() {}\n");
        assert!(std::fs::metadata(&path).unwrap().permissions().readonly());
        assert_eq!(stored(dir.path(), &request, "fn a() {}\n").unwrap(), path);
        assert_ne!(stored(dir.path(), &request, "fn b() {}\n").unwrap(), path);
        assert_eq!(refusal("warning: a\nerror[E0425]: no `x`\nerror: could not compile\n"), "error[E0425]: no `x`");
        assert_eq!(refusal("WARNING: no such item: a::b\n"), "WARNING: no such item: a::b");
    }
}
