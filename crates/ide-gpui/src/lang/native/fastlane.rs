//! The run icons of a `Fastfile`: its lanes and the configuration that runs one of them, the one that run detection
//! lists too.

use crate::exec::targets::{Kind, Target};
use ide_buildfiles::compose::Item;
use ide_language::apple::fastlane::{Lane, parse};
use ide_run::RunConfig;
use std::ops::Range;
use std::path::{Path, PathBuf};

/// What `path` of a lane's target starts with.
pub const BY: &str = "fastlane";

pub fn is_fastfile(rel: &str) -> bool {
    rel.rsplit(['/', '\\']).next() == Some("Fastfile")
}

/// The lanes the command line can run: a private one has no icon.
pub fn targets(text: &str) -> Vec<Target> {
    let lanes = parse(text).lanes.into_iter().filter(|l| !l.private);
    lanes.map(|l| Target { row: l.row, kind: Kind::Entry, name: l.path(), path: vec![BY.to_owned()] }).collect()
}

/// The folder that fastlane runs in for the lanes of `file`: above its `fastlane` folder. A file that another one
/// imports runs from where that one does.
fn folder(file: &Path, project: &Path) -> Option<PathBuf> {
    let own = file.parent()?;
    let is_folder = |dir: &Path| dir.file_name().is_some_and(|n| n == "fastlane" || n == ".fastlane");
    if is_folder(own) {
        return Some(own.parent()?.to_path_buf());
    }
    let has = |d: &&Path| d.join("fastlane/Fastfile").is_file();
    let above = own.ancestors().take_while(|d| d.starts_with(project)).find(has);
    Some(above.unwrap_or(own).to_path_buf())
}

pub fn config(path: &str, file: &Path, project: &Path) -> Option<RunConfig> {
    let dir = folder(file, project)?;
    let (platform, name) = path.split_once(' ').map_or((None, path), |(platform, name)| (Some(platform), name));
    let lane = Lane { name: name.to_owned(), platform: platform.map(str::to_owned), ..Default::default() };
    let bundler = ide_run::ios::bundled(&dir, project, "fastlane");
    let mut config = ide_run::ios::lane_config(&dir, bundler, &lane, &[]);
    let rel = ide_core::ipc_path::to_ipc(dir.strip_prefix(project).ok()?);
    if !rel.is_empty() {
        config.id = format!("{}:{rel}", config.id);
        config.name = format!("{rel}: {}", config.name);
    }
    Some(config)
}

/// What a `Fastfile` offers at `offset`: actions and the file's own lanes where a statement starts, and the options of an
/// action between its brackets.
pub fn complete(text: &str, offset: usize) -> Option<(Range<usize>, Vec<Item>)> {
    use ide_language::apple::fastlane::actions;
    let before = text.get(..offset)?;
    let word = before
        .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .map_or(0, |i| i + before[i..].chars().next().map_or(1, char::len_utf8));
    let range = word..offset;
    let lead = before[..word].trim_end_matches([' ', '\t']);
    if lead.is_empty() || lead.ends_with('\n') {
        // A keyword needs no list of its own: the actions alone are many.
        if range.is_empty() {
            return None;
        }
        let lanes =
            parse(text).lanes.into_iter().map(|l| Item { insert: l.name.clone(), label: l.name, detail: "lane" });
        let actions = actions().iter().map(|(name, options)| Item {
            label: (*name).to_owned(),
            insert: if options.is_empty() { (*name).to_owned() } else { format!("{name}(") },
            detail: "fastlane action",
        });
        return Some((range, lanes.chain(actions).collect()));
    }
    if !lead.trim_end().ends_with(['(', ',']) {
        return None;
    }
    let call = open_call(before)?;
    let options = actions().get(call)?;
    let given = &before[before.rfind(&format!("{call}("))?..];
    let new = options.iter().filter(|o| !given.contains(&format!("{o}:")));
    let item = |o: &&str| Item { label: (*o).to_owned(), insert: format!("{o}: "), detail: "option" };
    Some((range, new.map(item).collect()))
}

/// The name of the call whose bracket is open at the end of `before`.
fn open_call(before: &str) -> Option<&str> {
    /// An action with more text than this between its brackets is not completed.
    const MOST: usize = 4000;
    let mut depth = 0;
    let at = before.char_indices().rev().take(MOST).find_map(|(i, c)| {
        match c {
            ')' | ']' | '}' => depth += 1,
            '(' | '[' | '{' if depth > 0 => depth -= 1,
            '(' => return Some(Some(i)),
            '[' | '{' => return Some(None),
            _ => {}
        }
        None
    })??;
    let name = &before[..at];
    let start = name.rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).map_or(0, |i| i + 1);
    Some(&name[start..]).filter(|n| !n.is_empty())
}
