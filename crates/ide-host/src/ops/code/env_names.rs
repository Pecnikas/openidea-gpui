//! Environment variables across a project: `process.env.API_URL` in the code and `API_URL=` in the `.env` files beside
//! it or above it (see `ide_language::env_names`). Values never leave this module.

use super::test_ids::Names;
use crate::Project;
use crate::ops::js::string_keys::text_of;
use ide_core::{CancellationToken, IdeError, IdeResult, LanguageId, Location, Range};
use ide_language::{DOTENV, ENV_LANGUAGES, EnvName, env_names, is_env_file};
use rayon::prelude::*;
use std::path::{Path, PathBuf};

/// Files read at most, and places returned at most.
const MAX_FILES: usize = 500;
const MAX_FOUND: usize = 200;

/// The files with variables in the folder of `file` and the ones above it, up to the project's: the nearest first.
fn env_files(project: &Project, file: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for dir in file.ancestors().skip(1).take_while(|dir| dir.starts_with(&project.root)) {
        let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
        let mut own: Vec<PathBuf> = entries
            .filter(|e| is_env_file(&e.file_name().to_string_lossy()))
            .map(|e| e.path())
            .filter(|p| p != file && p.is_file())
            .collect();
        own.sort();
        found.append(&mut own);
    }
    found
}

fn place(path: PathBuf, text: &str, name: &EnvName) -> Location {
    let at = |byte| ide_text::pos_of(text, byte);
    Location { path: path.into(), range: Range { start: at(name.range.start), end: at(name.range.end) }, uri: None }
}

/// From a name in code to the files that set it, and from a file to the code that reads it.
pub(super) fn counterparts(
    project: &Project,
    from: &Path,
    language: &str,
    name: &str,
    cancel: &CancellationToken,
) -> IdeResult<Vec<Location>> {
    let files = if language == DOTENV {
        let mut files = Vec::new();
        for root in crate::project::navigation_roots(project, from) {
            let query = ide_lsp::CandidateQuery {
                word: name.to_owned(),
                root,
                languages: ENV_LANGUAGES.iter().map(|l| LanguageId::new(*l)).collect(),
                limit: MAX_FILES,
                skip: Vec::new(),
            };
            files.extend(project.reference_candidates(&query, cancel).files);
        }
        files.sort();
        files.dedup();
        files
    } else {
        env_files(project, from)
    };
    let mut found: Vec<Location> = files
        .into_par_iter()
        .filter(|_| !cancel.is_cancelled())
        .flat_map_iter(|path| {
            let text = text_of(project, &path).unwrap_or_default();
            let of = if is_env_file(&path.file_name().unwrap_or_default().to_string_lossy()) {
                DOTENV.to_owned()
            } else {
                project.languages.detect(&path, None).0
            };
            let names = env_names(&of, &text).into_iter().filter(|n| n.name == name);
            names.map(|n| place(path.clone(), &text, &n)).collect::<Vec<_>>()
        })
        .collect();
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    found.truncate(MAX_FOUND);
    Ok(found)
}

/// The names that the files around `from` set, each with the first file that does.
pub(super) fn names(project: &Project, from: &Path, replace: std::ops::Range<usize>) -> Names {
    let mut names: Vec<(String, String)> = Vec::new();
    for path in env_files(project, from) {
        let text = text_of(project, &path).unwrap_or_default();
        let shown = path.strip_prefix(&project.root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
        for own in env_names(DOTENV, &text) {
            if !names.iter().any(|(name, _)| *name == own.name) {
                names.push((own.name, shown.clone()));
            }
        }
    }
    names.sort();
    Names { replace, names }
}
