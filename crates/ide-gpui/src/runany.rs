//! Run Anything (`features/run-anything`, double Ctrl): the command lines run before, newest first, then the run
//! configurations of the project. A typed line that matches nothing runs through the shell in a Run tab.

use crate::chooser::Item;
use gpui_kit::actions;
use ide_run::RunConfig;
use std::path::{Path, PathBuf};

actions!(run_anything, [RunAnything]);

pub const MAX_HISTORY: usize = 30;
/// Rows per group.
pub const GROUP_LIMIT: usize = 8;

/// What a row of the popup does.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Line(String),
    Config(String),
}

/// The file of the command history of one project, in the app's data folder.
pub fn history_file(data: &Path, root: &Path) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    root.hash(&mut h);
    data.join("run-anything").join(format!("{:016x}.json", h.finish()))
}

pub fn read_history(file: &Path) -> Vec<String> {
    std::fs::read(file)
        .ok()
        .and_then(|b| serde_json::from_slice::<Vec<String>>(&b).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|l| !l.trim().is_empty())
        .take(MAX_HISTORY)
        .collect()
}

/// Puts `line` first (once) in the history and saves it.
pub fn push_history(file: &Path, line: &str) -> Vec<String> {
    let line = line.trim();
    let mut history = read_history(file);
    if line.is_empty() {
        return history;
    }
    history.retain(|h| h != line);
    history.insert(0, line.to_owned());
    history.truncate(MAX_HISTORY);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).ok();
    }
    if let Ok(bytes) = serde_json::to_vec(&history) {
        ide_vfs::write_atomic(file, &bytes).ok();
    }
    history
}

/// The rows of the popup: recent command lines, then the run configurations (the chooser filters them).
pub fn rows(history: &[String], configs: &[RunConfig]) -> (Vec<Item>, Vec<Target>) {
    let mut items = Vec::new();
    let mut targets = Vec::new();
    for line in history.iter().take(MAX_HISTORY) {
        items.push(Item::new(line.clone()).icon("undo").section("Recent"));
        targets.push(Target::Line(line.clone()));
    }
    for c in configs {
        items.push(Item::new(c.name.clone()).detail(c.kind.clone()).icon("run").section("Run Configurations"));
        targets.push(Target::Config(c.id.clone()));
    }
    (items, targets)
}

/// A temporary run configuration that runs `line` through the shell in `cwd`.
pub fn shell_config(line: &str, cwd: &Path) -> RunConfig {
    let name = if line.chars().count() > 60 {
        format!("{}\u{2026}", line.chars().take(57).collect::<String>())
    } else {
        line.to_owned()
    };
    RunConfig {
        id: format!("runAnything:{line}"),
        name,
        kind: "shell".into(),
        command: "/bin/sh".into(),
        args: vec!["-c".into(), line.to_owned()],
        cwd: Some(cwd.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: true,
        extras: Default::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_keeps_the_newest_first_once() {
        let t = tempfile::tempdir().unwrap();
        let file = history_file(t.path(), Path::new("/p"));
        push_history(&file, "ls");
        push_history(&file, "pwd");
        assert_eq!(push_history(&file, " ls "), ["ls", "pwd"]);
        assert_eq!(read_history(&file), ["ls", "pwd"]);
        assert_ne!(file, history_file(t.path(), Path::new("/q")), "each project has its own history");
    }

    #[test]
    fn recent_lines_come_before_the_configurations() {
        let cwd = Path::new("/p");
        let (items, targets) = rows(&["echo hi".into()], &[shell_config("make", cwd)]);
        assert_eq!(items[0].section.as_deref(), Some("Recent"));
        assert_eq!(targets, [Target::Line("echo hi".into()), Target::Config("runAnything:make".into())]);
    }

    #[test]
    fn a_shell_line_runs_in_the_project_folder() {
        let c = shell_config("cargo test", Path::new("/p"));
        assert_eq!(
            (c.command.as_str(), c.args.as_slice()),
            ("/bin/sh", &["-c".to_owned(), "cargo test".to_owned()][..])
        );
        assert_eq!(c.cwd.unwrap().into_path_buf(), PathBuf::from("/p"));
        assert!(shell_config(&"x".repeat(80), Path::new("/p")).name.ends_with('\u{2026}'));
    }
}
