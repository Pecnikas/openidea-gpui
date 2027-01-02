//! The names by which UI tests find elements, across a project: `getByTestId("save")` and the `data-testid="save"` it
//! finds (see `ide_language::test_ids`).

use crate::Project;
use crate::ops::js::string_keys::text_of;
use ide_core::{CancellationToken, IdeError, IdeResult, LanguageId, Location};
use ide_language::{TestId, TestIdKind, test_id_languages, test_id_words, test_ids};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::ops::Range;
use std::path::{Path, PathBuf};

/// Files read at most, and places or names returned at most.
const MAX_FILES: usize = 500;
const MAX_FOUND: usize = 200;

/// What completes the name at a place.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Names {
    /// The bytes the chosen name replaces.
    pub replace: Range<usize>,
    /// Each with the file it is in, relative to the project.
    pub names: Vec<(String, String)>,
}

/// The files with one of `words` in a language that has names of `kind`, without `from`.
fn files(project: &Project, from: &Path, kind: TestIdKind, words: &[&str], cancel: &CancellationToken) -> Vec<PathBuf> {
    let languages: Vec<LanguageId> = test_id_languages(kind).iter().map(|l| LanguageId::new(*l)).collect();
    let mut found = BTreeSet::new();
    for root in crate::project::navigation_roots(project, from) {
        for word in words {
            let query = ide_lsp::CandidateQuery {
                word: (*word).to_owned(),
                root: root.clone(),
                languages: languages.clone(),
                limit: MAX_FILES,
                skip: Vec::new(),
            };
            found.extend(project.reference_candidates(&query, cancel).files);
        }
    }
    found.remove(from);
    found.into_iter().take(MAX_FILES).collect()
}

/// The names of `kind` in `from`, whose current text is `text`, and in `files`.
fn read(
    project: &Project,
    (from, text): (&Path, &str),
    files: Vec<PathBuf>,
    kind: TestIdKind,
    cancel: &CancellationToken,
) -> IdeResult<Vec<(PathBuf, String, Vec<TestId>)>> {
    let of = |path: &Path, text: &str| -> Vec<TestId> {
        let mut ids = test_ids(&project.languages.detect(path, None).0, text);
        ids.retain(|id| id.kind == kind);
        ids
    };
    let mut found = vec![(from.to_path_buf(), text.to_owned(), of(from, text))];
    found.par_extend(files.into_par_iter().filter(|_| !cancel.is_cancelled()).filter_map(|path| {
        let text = text_of(project, &path)?;
        let ids = of(&path, &text);
        Some((path, text, ids))
    }));
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    Ok(found)
}

pub(super) fn counterparts(
    project: &Project,
    from: (&Path, &str),
    id: &TestId,
    cancel: &CancellationToken,
) -> IdeResult<Vec<Location>> {
    let files = files(project, from.0, id.kind, &[&id.name], cancel);
    let mut found = Vec::new();
    for (path, text, ids) in read(project, from, files, id.kind, cancel)? {
        for other in ids.into_iter().filter(|o| o.name == id.name && o.declares != id.declares) {
            let at = |byte| ide_text::pos_of(&text, byte);
            let range = ide_core::Range { start: at(other.range.start), end: at(other.range.end) };
            found.push(Location { path: path.clone().into(), range, uri: None });
        }
    }
    found.truncate(MAX_FOUND);
    Ok(found)
}

pub(super) fn names(
    project: &Project,
    from: (&Path, &str),
    kind: TestIdKind,
    replace: Range<usize>,
    cancel: &CancellationToken,
) -> IdeResult<Names> {
    let files = files(project, from.0, kind, test_id_words(kind), cancel);
    let mut found: Vec<(String, String)> = Vec::new();
    for (path, _, ids) in read(project, from, files, kind, cancel)? {
        let shown = path.strip_prefix(&project.root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
        found.extend(ids.into_iter().filter(|id| id.declares).map(|id| (id.name, shown.clone())));
    }
    found.sort();
    found.dedup_by(|a, b| a.0 == b.0);
    found.truncate(MAX_FOUND);
    Ok(Names { replace, names: found })
}
