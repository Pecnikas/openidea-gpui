//! What the command line and the optional command file ask for: windows with folders, files as tabs.

use crate::workspace::Workspace;
use gpui_kit::{App, AsyncApp, WeakEntity};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const ENV_COMMANDS: &str = "OPENIDEA_GPUI_COMMANDS";

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// One window per folder; a file inside an earlier folder argument becomes a tab there, any other
/// file gets its own window with its repository or folder.
pub fn open_arguments(args: Vec<PathBuf>, cx: &mut App) {
    if args.is_empty() {
        Workspace::open_new(None, cx);
    }
    let mut folders: Vec<(PathBuf, WeakEntity<Workspace>)> = Vec::new();
    for arg in args {
        let file = !arg.is_dir();
        let inside = file.then(|| folders.iter().find(|(root, _)| canonical(&arg).starts_with(root))).flatten();
        if let Some((_, ws)) = inside {
            let arg = arg.clone();
            Workspace::update_in_window(ws, cx, |w, window, cx| w.open_in_project(arg, window, cx));
        } else if let Some(ws) = Workspace::open_target(arg.clone(), cx)
            && !file
        {
            folders.push((canonical(&arg), ws));
        }
    }
}

/// The arguments of a later launch of the binary, in their order: a folder opens as a window, a file becomes a tab
/// in a folder argument before it that holds it, else in an open window that holds it, else as at the start; without
/// arguments the app comes to the front.
pub fn open_forwarded(args: Vec<PathBuf>, cx: &mut App) {
    cx.activate(true);
    if args.is_empty() {
        match Workspace::last_opened(cx) {
            Some(ws) => Workspace::update_in_window(&ws, cx, |_, window, _| window.activate_window()),
            None => {
                Workspace::open_new(None, cx);
            }
        }
    }
    let mut folders: Vec<(PathBuf, WeakEntity<Workspace>)> = Vec::new();
    for arg in args {
        if arg.is_dir() {
            if let Some(ws) = Workspace::open_target(arg.clone(), cx) {
                folders.push((canonical(&arg), ws));
            }
            continue;
        }
        // A folder asked for with the file wins over a window of a folder around it.
        let path = canonical(&arg);
        let asked =
            folders.iter().filter(|(root, _)| path.starts_with(root)).max_by_key(|(root, _)| root.as_os_str().len());
        match asked.map(|(_, ws)| ws.clone()).or_else(|| Workspace::find_containing(&arg, cx)) {
            Some(ws) => Workspace::update_in_window(&ws, cx, |w, window, cx| {
                window.activate_window();
                w.open_in_project(arg, window, cx)
            }),
            None => {
                Workspace::open_target(arg, cx);
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Open(PathBuf),
    CloseAllTabs,
    Project(PathBuf),
}

pub fn parse(line: &str) -> Option<Command> {
    let line = line.trim();
    let absolute = |p: &str| Some(PathBuf::from(p.trim())).filter(|p| p.is_absolute());
    match line.split_once(' ') {
        Some(("open", path)) => absolute(path).map(Command::Open),
        Some(("project", path)) => absolute(path).map(Command::Project),
        None if line == "close-all-tabs" => Some(Command::CloseAllTabs),
        _ => None,
    }
}

fn run(command: Command, last: &mut Option<WeakEntity<Workspace>>, cx: &mut App) {
    match command {
        Command::Open(path) => {
            let target = Workspace::find_containing(&path, cx)
                .or_else(|| last.clone().filter(|w| w.upgrade().is_some()))
                .or_else(|| Workspace::last_opened(cx));
            if let Some(ws) = target {
                Workspace::update_in_window(&ws, cx, |w, window, cx| w.open_in_project(path, window, cx));
                *last = Some(ws);
            }
        }
        Command::CloseAllTabs => {
            let target = last.clone().filter(|w| w.upgrade().is_some()).or_else(|| Workspace::last_opened(cx));
            if let Some(ws) = target {
                Workspace::update_in_window(&ws, cx, |w, window, cx| w.close_all_tabs(window, cx));
            }
        }
        Command::Project(path) => {
            if let Some(ws) = Workspace::open_target(path, cx) {
                *last = Some(ws);
            }
        }
    }
}

/// The complete lines of `bytes` after the first `done` bytes, and the new offset.
fn fresh(bytes: &[u8], done: usize) -> (Vec<String>, usize) {
    let done = if bytes.len() < done { 0 } else { done };
    let fresh = &bytes[done..];
    let end = fresh.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    (String::from_utf8_lossy(&fresh[..end]).lines().map(str::to_owned).collect(), done + end)
}

/// Runs each complete line appended to `file` after the start, polling every 500 ms. Lines of an earlier
/// run are not replayed: a project window closed since stays closed.
pub fn watch(file: PathBuf, cx: &mut App) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let mut done = fresh(&std::fs::read(&file).unwrap_or_default(), 0).1;
        let mut last = None;
        loop {
            let (lines, end) = fresh(&std::fs::read(&file).unwrap_or_default(), done);
            done = end;
            for command in lines.iter().filter_map(|l| parse(l)) {
                cx.update(|cx| run(command, &mut last, cx));
            }
            cx.background_executor().timer(Duration::from_millis(500)).await;
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_run_skips_the_lines_of_the_old_one() {
        let old = b"project /a\nproject /b\npartial";
        let (_, start) = fresh(old, 0);
        let (none, same) = fresh(old, start);
        assert!(none.is_empty() && same == start);
        let grown = b"project /a\nproject /b\npartial /c\n";
        assert_eq!(fresh(grown, start).0, vec!["partial /c".to_string()]);
    }

    #[test]
    fn parses_known_lines_and_ignores_the_rest() {
        assert_eq!(parse("open /a/b.rs"), Some(Command::Open("/a/b.rs".into())));
        assert_eq!(parse("  project /a b \n"), Some(Command::Project("/a b".into())));
        assert_eq!(parse("close-all-tabs"), Some(Command::CloseAllTabs));
        assert_eq!(parse("open relative.rs"), None);
        assert_eq!(parse("frobnicate /a"), None);
        assert_eq!(parse(""), None);
    }
}
