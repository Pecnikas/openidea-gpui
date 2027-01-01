//! Unreal and Godot projects.

use super::{ConfigExt, Search, config, detect_projects_matching, relative};
use crate::RunConfig;
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------- godot

// ---------------------------------------------------------------- unreal

/// Unreal Engine projects (`.uproject`) run through the engine's editor executable, which reads
/// its start-up mode from the command line: no flag is the editor, `-game` the game and `-server`
/// a dedicated server. All three exist for every project, blueprint-only ones included, because
/// the mode is decided at start-up rather than built.
pub(super) fn detect_unreal(root: &Path, search: &Search, out: &mut Vec<RunConfig>) {
    detect_projects_matching(
        root,
        |dir| ide_workspace::unreal::project_file(dir).is_some(),
        detect_one_unreal,
        search,
        out,
    );
}

/// One Unreal project: the editor, the game and a dedicated server, all run by the same
/// `UnrealEditor.exe` and differing only in the flag.
fn detect_one_unreal(root: &Path, out: &mut Vec<RunConfig>) {
    let Some(info) = ide_workspace::unreal::detect(root) else { return };
    // Detection already resolved the engine; a project without one offers nothing to run.
    let Some(found) = info.engine.as_ref() else {
        tracing::debug!("no Unreal Engine installation for {}", root.display());
        return;
    };
    let engine =
        ide_workspace::unreal::engine::EngineInstall { id: found.id.clone(), root: PathBuf::from(&found.root) };
    let Some(project) = ide_workspace::unreal::project_file(root) else { return };
    let editor = engine.editor();
    // The editor's path is the Windows one: an engine found elsewhere has no such file.
    if !cfg!(windows) && !editor.is_file() {
        return;
    }
    let editor = editor.to_string_lossy().into_owned();
    out.extend(unreal_configs(&project, &editor));
}

/// The editor, the game and a dedicated server: the three start-up modes the engine documents,
/// all run by `UnrealEditor.exe` and differing only in the flag.
pub(super) fn unreal_configs(project: &Path, editor: &str) -> Vec<RunConfig> {
    let project = project.to_string_lossy().into_owned();
    [
        ("unreal:editor", "Unreal Editor", None),
        ("unreal:game", "Unreal Game", Some("-game")),
        ("unreal:server", "Unreal Server", Some("-server")),
    ]
    .into_iter()
    .map(|(id, name, flag)| {
        let args: Vec<&str> = std::iter::once(project.as_str()).chain(flag).collect();
        config(id.to_owned(), name, "unreal", editor, &args).debug("lldb-dap")
    })
    .collect()
}

/// Godot projects (`project.godot`) at the root or one level down: "Godot Project"
/// runs the main scene (`godot --path .`), debuggable through the editor's adapter.
pub(super) fn detect_godot(root: &Path, search: &Search, out: &mut Vec<RunConfig>) {
    let dirs = search.projects(root, false, |dir| dir.join("project.godot").is_file());
    for dir in dirs {
        let rel = relative(root, &dir);
        let (id, name, cwd) = if rel.as_os_str().is_empty() {
            ("godot:project".to_owned(), "Godot Project".to_owned(), None)
        } else {
            let r = rel.to_string_lossy();
            (format!("godot:project:{r}"), format!("Godot Project ({r})"), Some(rel.clone()))
        };
        out.push(config(id, name, "godot", "godot", &["--path", "."]).debug("godot").in_dir(cwd));
    }
}
