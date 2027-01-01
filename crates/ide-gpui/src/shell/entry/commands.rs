//! What the command line and the optional command file ask for: windows with folders, files as tabs.

use crate::shell::workspace::Workspace;
use gpui_kit::{App, AsyncApp, WeakEntity};
use ide_core::Pos;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const ENV_COMMANDS: &str = "OPENIDEA_GPUI_COMMANDS";

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// What `--help` prints, and a usage error after its message.
pub const USAGE: &str = "\
Usage: openidea-gpui [OPTIONS] [PATH[:LINE[:COLUMN]]]...
       openidea-gpui diff LEFT [ORIGINAL] RIGHT

Opens folders as projects and files as tabs. Without a path, starts the app or brings it to the front.

Options:
      --file <PATH>      A file to open; a relative path is taken from the folder given with it
      --line <N>         The line to go to in that file, counted from 1
      --column <N>       The column to go to in that line, counted from 1
      --new-window       Open the files in windows of their own
      --mcp-stdio [--project <PATH>]
                         Connect an agent to the running app over standard input and output
  -h, --help             Print this help
  -V, --version          Print the version and the build";

/// The command line as the app and the instance socket take it, or what is wrong with it. Paths become absolute, so
/// relative entries are free for the rest: `--diff`, [`NEW_WINDOW`] and the position of the file before it
/// (`:<line>:<column>`, as in [`position`]).
pub fn arguments(args: impl Iterator<Item = PathBuf>) -> Result<Vec<PathBuf>, String> {
    let absolute = |p: PathBuf| std::path::absolute(&p).unwrap_or(p);
    let mut args = args.peekable();
    if args.next_if(|p| p == Path::new("diff") || p == Path::new("--diff")).is_some() {
        return Ok(std::iter::once(PathBuf::from("--diff")).chain(args.map(absolute)).collect());
    }
    let mut out = Vec::new();
    let (mut file, mut line, mut column) = (None, None, None);
    while let Some(arg) = args.next() {
        let text = arg.to_str().unwrap_or_default();
        let (name, value) = text.split_once('=').map_or((text, None), |(name, value)| (name, Some(value.into())));
        if matches!(name, "--file" | "--line" | "--column") {
            let value: PathBuf = value.or_else(|| args.next()).ok_or_else(|| format!("{name} needs a value"))?;
            match name {
                "--file" => file = Some(value),
                "--line" => line = Some(number(name, &value)?),
                _ => column = Some(number(name, &value)?),
            }
        } else if arg == Path::new(NEW_WINDOW) {
            out.push(arg);
        } else if text.starts_with('-') && !arg.exists() {
            return Err(format!("Unknown option: {text}"));
        } else if let Some((path, position)) = with_position(&arg) {
            out.extend([absolute(path), position]);
        } else if !arg.as_os_str().is_empty() {
            let p = absolute(arg);
            out.push(match p.parent() {
                // An Unreal project file stands for the folder it is in.
                Some(folder) if p.is_file() && ide_workspace::unreal::is_project_file(&p) => folder.into(),
                _ => p,
            });
        }
    }
    let Some(file) = file else {
        return if line.or(column).is_some() { Err("--line and --column need --file".into()) } else { Ok(out) };
    };
    // Unity has no file to name when it opens the whole project.
    if file.as_os_str().is_empty() {
        return Ok(out);
    }
    let file = absolute(out.iter().find(|p| p.is_dir()).map_or(file.clone(), |folder| folder.join(&file)));
    if !file.is_file() {
        return Err(format!("Cannot open {}: not a file", file.display()));
    }
    out.push(file);
    if let Some(line) = line.flatten() {
        out.push(position(line, column.flatten().unwrap_or(1)));
    }
    Ok(out)
}

/// The value of `--line` or `--column`. Zero and below mean "unknown": Unity sends -1 without a position.
fn number(name: &str, value: &Path) -> Result<Option<u32>, String> {
    let number: i64 = value
        .to_str()
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| format!("{name}: not a number: {}", value.display()))?;
    Ok(u32::try_from(number).ok().filter(|n| *n > 0))
}

/// `path:line[:column]` as compilers and `grep` print it, when there is no file of that whole name. Some tools
/// (Pylint) count columns from 0.
fn with_position(arg: &Path) -> Option<(PathBuf, PathBuf)> {
    if arg.exists() {
        return None;
    }
    let split = |text: &str| {
        let (path, number) = text.rsplit_once(':')?;
        Some((path.to_owned(), number.parse::<u32>().ok()?))
    };
    let (path, last) = split(arg.to_str()?)?;
    let (path, line, column) = if Path::new(&path).is_file() {
        (path, last, 1)
    } else {
        let (path, line) = split(&path)?;
        (path, line, last.max(1))
    };
    (line > 0 && Path::new(&path).is_file()).then(|| (path.into(), position(line, column)))
}

/// The entry after a file that names a place in it, both counted from 1.
fn position(line: u32, column: u32) -> PathBuf {
    format!(":{line}:{column}").into()
}

/// The entries of [`arguments`] that are paths, each with the place to go to in it.
fn with_places(args: Vec<PathBuf>) -> Targets {
    let place = |arg: &Path| {
        let (line, column) = arg.to_str()?.strip_prefix(':')?.split_once(':')?;
        Some(Pos::new(line.parse::<u32>().ok()?.checked_sub(1)?, column.parse::<u32>().ok()?.checked_sub(1)?))
    };
    let mut out = Targets::new();
    for arg in args {
        match (place(&arg), out.last_mut()) {
            (Some(pos), Some(last)) => last.1 = Some(pos),
            _ => out.push((arg, None)),
        }
    }
    out
}

/// The files after it open in a window of their own instead of a tab; folders open as usual.
const NEW_WINDOW: &str = "--new-window";

/// What `--version` prints.
pub fn version() -> String {
    format!("OpenIDEA {}\nBuild #{}", env!("CARGO_PKG_VERSION"), option_env!("OPENIDEA_BUILD").unwrap_or("dev"))
}

type Targets = Vec<(PathBuf, Option<Pos>)>;

/// The arguments without [`NEW_WINDOW`]; with it, the files are opened here and only the folders are left. `None`
/// when that was all there was to open.
fn new_windows(args: Vec<PathBuf>, cx: &mut App) -> Option<Targets> {
    let args = with_places(args);
    if !args.iter().any(|(a, _)| a == Path::new(NEW_WINDOW)) {
        return Some(args);
    }
    let (folders, files): (Vec<_>, Vec<_>) =
        args.into_iter().filter(|(a, _)| a != Path::new(NEW_WINDOW)).partition(|(a, _)| a.is_dir());
    let opened = !files.is_empty();
    for (file, pos) in files {
        let ws = Workspace::open_sharing(file.clone(), cx);
        go_to(ws, file, pos, cx);
    }
    (!opened || !folders.is_empty()).then_some(folders)
}

/// Puts the caret at `pos` in `file`, which `ws` was just asked to open.
fn go_to(ws: Option<WeakEntity<Workspace>>, file: PathBuf, pos: Option<Pos>, cx: &mut App) {
    if let Some((ws, pos)) = ws.zip(pos) {
        Workspace::update_in_window(&ws, cx, |w, window, cx| w.go_to_opened(file, pos, window, cx));
    }
}

fn comparison(args: &[PathBuf], cx: &mut App) -> bool {
    if args.first().is_none_or(|p| p != Path::new("--diff")) {
        return false;
    }
    // Comparing loose files must not open, index or request trust in their enclosing folder.
    if let Some(ws) = Workspace::open_new(None, cx) {
        Workspace::update_in_window(&ws, cx, |w, window, cx| w.compare_files(args[1..].to_vec(), window, cx));
    }
    true
}

/// One window per folder; a file inside an earlier folder argument becomes a tab there, any other
/// file gets its own window with its repository or folder.
pub fn open_arguments(args: Vec<PathBuf>, cx: &mut App) {
    if comparison(&args, cx) {
        return;
    }
    let Some(args) = new_windows(args, cx) else { return };
    if args.is_empty() {
        Workspace::open_new(None, cx);
    }
    let mut folders: Vec<(PathBuf, WeakEntity<Workspace>)> = Vec::new();
    for (arg, pos) in args {
        let file = !arg.is_dir();
        let inside = file.then(|| folders.iter().find(|(root, _)| canonical(&arg).starts_with(root))).flatten();
        if let Some((_, ws)) = inside {
            let arg = arg.clone();
            Workspace::update_in_window(ws, cx, |w, window, cx| w.open_in_project(arg, pos, window, cx));
        } else if let Some(ws) = Workspace::open_target(arg.clone(), cx) {
            if file {
                go_to(Some(ws), arg, pos, cx);
            } else {
                folders.push((canonical(&arg), ws));
            }
        }
    }
}

/// The arguments of a later launch of the binary, in their order: a folder opens as a window, a file becomes a tab
/// in a folder argument before it that holds it, else in an open window that holds it, else as at the start; without
/// arguments the app comes to the front.
pub fn open_forwarded(args: Vec<PathBuf>, cx: &mut App) {
    cx.activate(true);
    if comparison(&args, cx) {
        return;
    }
    let Some(args) = new_windows(args, cx) else { return };
    if args.is_empty() {
        match Workspace::last_opened(cx) {
            Some(ws) => Workspace::update_in_window(&ws, cx, |_, window, _| window.activate_window()),
            None => {
                Workspace::open_new(None, cx);
            }
        }
    }
    let mut folders: Vec<(PathBuf, WeakEntity<Workspace>)> = Vec::new();
    for (arg, pos) in args {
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
                w.open_in_project(arg, pos, window, cx)
            }),
            None => {
                let ws = Workspace::open_target(arg.clone(), cx);
                go_to(ws, arg, pos, cx);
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
                Workspace::update_in_window(&ws, cx, |w, window, cx| w.open_in_project(path, None, window, cx));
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

const POLL: Duration = Duration::from_millis(500);

/// Runs each complete line appended to `file` after the start. Lines of an earlier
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
            cx.background_executor().timer(POLL).await;
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(args: &[&str]) -> Result<Vec<PathBuf>, String> {
        arguments(args.iter().map(PathBuf::from))
    }

    #[test]
    fn options_and_suffixes_name_a_place_in_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::path::absolute(dir.path()).unwrap();
        let (file, odd) = (root.join("a b.cs"), root.join("odd.txt:3"));
        std::fs::write(&file, "").unwrap();
        let (project, path) = (root.to_str().unwrap(), file.to_str().unwrap());
        let at = |place: &str| Ok(vec![root.clone(), file.clone(), place.into()]);
        // What Unity and Godot start.
        assert_eq!(parsed(&[project, "--file", path, "--line", "12", "--column", "5"]), at(":12:5"));
        assert_eq!(parsed(&["--line=12", project, "--file=a b.cs"]), at(":12:1"), "in the project, in any order");
        for unknown in ["0", "-1"] {
            let args = parsed(&[project, "--file", path, "--line", unknown, "--column", unknown]);
            assert_eq!(args, Ok(vec![root.clone(), file.clone()]));
        }
        assert_eq!(parsed(&[project, "--file", "", "--line", "-1"]), Ok(vec![root.clone()]));
        // What compilers print.
        assert_eq!(parsed(&[project, &format!("{path}:12")]), at(":12:1"));
        assert_eq!(parsed(&[project, &format!("{path}:12:5")]), at(":12:5"));
        assert_eq!(parsed(&[project, &format!("{path}:12:0")]), at(":12:1"), "a column counted from 0");
        for no_line in [format!("{path}:0"), format!("{path}:0:5")] {
            assert_eq!(parsed(&[&no_line]), Ok(vec![PathBuf::from(&no_line)]));
        }
        let missing = format!("{project}/none.cs:12");
        assert_eq!(parsed(&[&missing]), Ok(vec![PathBuf::from(&missing)]));
        if !cfg!(windows) {
            std::fs::write(&odd, "").unwrap();
            std::fs::write(root.join("odd.txt"), "").unwrap();
            assert_eq!(parsed(&[odd.to_str().unwrap()]), Ok(vec![odd.clone()]), "a file of that name");
        }
        let places = with_places(vec![root.clone(), file.clone(), ":12:5".into(), odd.clone()]);
        assert_eq!(places, [(root, None), (file, Some(Pos::new(11, 4))), (odd, None)]);
    }

    #[test]
    fn wrong_options_are_reported() {
        for (args, error) in [
            (&["--frob"][..], "Unknown option: --frob"),
            (&["--file"], "--file needs a value"),
            (&["--file", "a", "--line", "x"], "--line: not a number: x"),
            (&["--line", "3"], "--line and --column need --file"),
        ] {
            assert_eq!(parsed(args).unwrap_err(), error);
        }
        assert!(parsed(&["--file", "no/such.cs"]).unwrap_err().ends_with("not a file"));
    }

    #[test]
    fn diff_mode_preserves_order_and_only_the_leading_marker_is_special() {
        for flag in ["diff", "--diff"] {
            let files = arguments([flag, "left", "original", "right"].into_iter().map(PathBuf::from)).unwrap();
            assert_eq!(files[0], Path::new("--diff"));
            assert!(files[1..].iter().all(|p| p.is_absolute()));
            assert!(files[1].ends_with("left") && files[2].ends_with("original") && files[3].ends_with("right"));
        }
        assert!(arguments(["./diff", "diff"].into_iter().map(PathBuf::from)).unwrap().iter().all(|p| p.is_absolute()));
    }

    #[test]
    fn an_unreal_project_file_opens_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Game.uproject");
        std::fs::write(&file, "{}").unwrap();
        assert_eq!(arguments([file.clone()].into_iter()).unwrap(), [dir.path()]);
        let compared = arguments([PathBuf::from("diff"), file.clone(), file.clone()].into_iter()).unwrap();
        assert_eq!(compared[1..], [file.clone(), file], "a comparison is about the file");
    }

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
        let (file, folder) = if cfg!(windows) { (r"C:\a\b.rs", r"C:\a b") } else { ("/a/b.rs", "/a b") };
        assert_eq!(parse(&format!("open {file}")), Some(Command::Open(file.into())));
        assert_eq!(parse(&format!("  project {folder} \n")), Some(Command::Project(folder.into())));
        assert_eq!(parse("close-all-tabs"), Some(Command::CloseAllTabs));
        assert_eq!(parse("open relative.rs"), None);
        assert_eq!(parse("frobnicate /a"), None);
        assert_eq!(parse(""), None);
    }
}
