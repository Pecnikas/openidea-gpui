//! Updating, and what the update said it did.

use super::{Depth, targets};
use crate::cli::{args, target};
use crate::ops::merge::parse_svn_action_line;
use crate::workspace::WorkingCopy;
use crate::xml;
use ide_core::{CancellationToken, IdeError, IdeResult};
use std::path::{Path, PathBuf};

/// The lines of `svn update`'s output an [`UpdateResult`] keeps; all of them are streamed.
const UPDATE_OUTPUT_LINES: usize = 1000;

/// One `svn update`'s output, split: the files and folders of the working copy itself and, per
/// external svn fetched in the same run, the external's own (IntelliJ's `UpdateEventHandler` binds
/// those to the external's revision).
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct UpdateOutput {
    pub items: Vec<ide_vcs::UpdatedItem>,
    pub externals: Vec<(PathBuf, Vec<ide_vcs::UpdatedItem>, Option<u64>)>,
}

/// `Fetching external item into '/wc/ext':` starts an external's block.
fn external_start(line: &str) -> Option<&str> {
    line.strip_prefix("Fetching external item into '")?.strip_suffix("':")
}

/// The line that ends an external's block, with the revision it reached: `External at revision 12.`,
/// `Updated external to revision 3.`, `Checked out external at revision 3.`, `External export complete.`
fn external_end(line: &str) -> Option<Option<u64>> {
    let line = line.trim();
    let rev = |n: &str| n.strip_suffix('.').and_then(|n| n.parse().ok());
    if let Some(n) = line
        .strip_prefix("External at revision ")
        .or_else(|| line.strip_prefix("Updated external to revision "))
        .or_else(|| line.strip_prefix("Checked out external at revision "))
    {
        return Some(rev(n));
    }
    line.starts_with("External export complete").then_some(None)
}

/// The path in `Restored 'a b.txt'`, `Skipped 'it's.txt' -- Node remains in conflict`, `Skipped
/// missing target: 'x'`: from the first quote to the last one, a quote inside the name kept.
fn quoted_path(rest: &str) -> Option<&str> {
    let start = rest.find('\'')? + 1;
    let rest = &rest[start..];
    match rest.rfind("' -- ") {
        Some(end) => Some(&rest[..end]),
        None => rest.strip_suffix('\''),
    }
}

/// The files and folders `svn update` printed, with their action (see [`ide_vcs::UpdatedItem`]):
/// its lines of four status columns (contents, properties, lock, tree conflict) and a path, as
/// `U    a.txt`, ` U   dir`, `   C b.txt`, and `Restored 'x'`, `Skipped 'x'`. A relative path is
/// under `root`; a path is kept as svn printed it (a name may start or end with a space).
pub(crate) fn parse_update(output: &str, root: &Path) -> UpdateOutput {
    let path_of = |p: &str| {
        let p = PathBuf::from(p);
        if p.is_absolute() { p } else { root.join(p) }
    };
    let item = |line: &str| -> Option<ide_vcs::UpdatedItem> {
        let item = |path: &str, action: &str| ide_vcs::UpdatedItem {
            path: path_of(path),
            action: action.to_owned(),
            ..Default::default()
        };
        if let Some(rest) = line.strip_prefix("Restored ") {
            return quoted_path(rest).map(|p| item(p, "restored"));
        }
        if line.starts_with("Skipped") {
            return quoted_path(line).map(|p| item(p, "skipped"));
        }
        (updated_items(line) == 1 && !line[5..].trim().is_empty()).then(|| item(&line[5..], &line[..4]))
    };
    let mut out = UpdateOutput::default();
    let mut external: Option<(PathBuf, Vec<ide_vcs::UpdatedItem>)> = None;
    for line in output.lines() {
        if let Some(path) = external_start(line) {
            if let Some((root, items)) = external.take() {
                out.externals.push((root, items, None));
            }
            external = Some((path_of(path), Vec::new()));
        } else if let Some(reached) = external_end(line) {
            if let Some((root, items)) = external.take() {
                out.externals.push((root, items, reached));
            }
        } else if let Some(found) = item(line) {
            match &mut external {
                Some((_, items)) => items.push(found),
                None => out.items.push(found),
            }
        }
    }
    if let Some((root, items)) = external {
        out.externals.push((root, items, None));
    }
    out
}

/// How many files and folders Update Info shows for `items`: each path once (a replaced file is
/// deleted and added), `E` (a file svn found already there, which IntelliJ leaves out) not at all.
pub(super) fn shown_items(items: &[ide_vcs::UpdatedItem]) -> usize {
    items.iter().filter(|i| !i.action.starts_with('E')).map(|i| &i.path).collect::<std::collections::HashSet<_>>().len()
}

/// Gives each item under `root` its path in the repository (`/trunk/src/a.txt`), `root` being at
/// `root_path` (`/trunk`): its diffs read the repository, which still has a deleted file.
pub(super) fn with_repo_paths(items: &mut [ide_vcs::UpdatedItem], root: &Path, root_path: &str) {
    for item in items {
        item.repo_path = item.path.strip_prefix(root).ok().map(|rel| {
            let rel: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
            let base = root_path.trim_end_matches('/');
            if rel.is_empty() {
                if base.is_empty() { "/".to_owned() } else { base.to_owned() }
            } else {
                format!("{base}/{}", rel.join("/"))
            }
        });
    }
}

/// The items an `svn update` changed: its lines of four status columns (contents,
/// properties, lock, tree conflict) and a path, as `U    a.txt`, ` U   dir`, `   C b.txt`.
/// A broken lock alone (`  B  a.txt`) changes nothing in the working copy.
pub(crate) fn updated_items(output: &str) -> usize {
    output
        .lines()
        .filter(|line| match line.as_bytes() {
            [text, props, lock, tree, b' ', _, ..] => {
                b"ADUCGER ".contains(text)
                    && b"UCG ".contains(props)
                    && b" B".contains(lock)
                    && b" C".contains(tree)
                    && (*text != b' ' || *props != b' ' || *tree != b' ')
            }
            _ => false,
        })
        .count()
}

/// Options for Subversion Update Directory (`svn update`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpdateOptions {
    pub revision: Option<String>,
    pub depth: Option<Depth>,
    pub set_depth: bool,
    pub ignore_externals: bool,
}

/// Summary counts and streamed output from `svn update`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpdateResult {
    pub revision: Option<u64>,
    pub updated: u32,
    pub added: u32,
    pub deleted: u32,
    pub merged: u32,
    pub conflicted: u32,
    pub output: Vec<String>,
}

pub(crate) fn parse_update_output(lines: Vec<String>) -> UpdateResult {
    let joined = lines.join("\n");
    let mut res = UpdateResult { revision: reached_revision(&joined), output: lines, ..UpdateResult::default() };
    for line in &res.output {
        if let Some((col0, col1, col3)) = parse_svn_action_line(line) {
            if col0 == b'C' || col1 == b'C' || col3 == b'C' {
                res.conflicted += 1;
                continue;
            }
            match if col0 != b' ' { col0 } else { col1 } {
                b'U' | b'R' => res.updated += 1,
                b'A' => res.added += 1,
                b'D' => res.deleted += 1,
                b'G' => res.merged += 1,
                _ => {}
            }
        }
    }
    res
}

/// The revision `svn update` / `switch` / `checkout` reports reaching: `At revision 7.`, `Updated
/// to revision 7.`, `Checked out revision 7.`, and per target `Updated 'a' to r7.` An external's
/// block (`Fetching external item into …` to `External at revision 12.`) is its own repository's
/// revision, and a file name that holds "revision 9" is not a summary.
pub(crate) fn reached_revision(output: &str) -> Option<u64> {
    let mut in_external = false;
    output
        .lines()
        .filter_map(|line| {
            if external_start(line).is_some() {
                in_external = true;
                return None;
            }
            if external_end(line).is_some() {
                in_external = false;
                return None;
            }
            if in_external {
                return None;
            }
            let line = line.trim().strip_suffix('.')?;
            line.strip_prefix("At revision ")
                .or_else(|| line.strip_prefix("Updated to revision "))
                .or_else(|| line.strip_prefix("Checked out revision "))
                .or_else(|| line.strip_prefix("Updated '").and_then(|r| r.rsplit_once("' to r")).map(|(_, n)| n))
                .and_then(|n| n.parse().ok())
        })
        .max()
}

/// The property conflicts a `.prej` file describes: per property, svn's sentence
/// about it and, where it prints them, the local and incoming values.
pub(crate) fn property_conflicts(report: &str) -> Vec<ide_vcs::ConflictDetail> {
    // svn on Windows writes it in CRLF lines.
    let report = &report.replace("\r\n", "\n");
    let mut starts: Vec<usize> = report
        .match_indices("Trying to ")
        .map(|(i, _)| i)
        .filter(|i| *i == 0 || report[..*i].ends_with('\n'))
        .collect();
    starts.push(report.len());
    starts
        .windows(2)
        .map(|w| {
            let block = &report[w[0]..w[1]];
            let (text, values) = match block.find("<<<<<<< (local property value)\n") {
                Some(i) => (&block[..i], Some(&block[i..])),
                None => (block, None),
            };
            let between = |from: &str, to: &str| {
                let values = values?;
                let start = values.find(from)? + from.len();
                let start = start + values[start..].find('\n')? + 1;
                Some(values[start..start + values[start..].find(to)?].to_owned())
            };
            ide_vcs::ConflictDetail {
                kind: ide_vcs::ConflictKind::Property,
                description: text.split_whitespace().collect::<Vec<_>>().join(" "),
                property: text.split('\'').nth(1).map(str::to_owned),
                mine: between("<<<<<<<", "||||||| "),
                theirs: between("=======", ">>>>>>> "),
                incoming_delete: false,
                left: None,
                right: None,
            }
        })
        .collect()
}

impl WorkingCopy {
    /// `svn update` of `paths` (empty = the whole working copy) to `revision`
    /// (`None` = the newest); returns the revision reached. Conflicts are left
    /// for [`resolve`](Self::resolve).
    pub fn update(&self, paths: &[PathBuf], revision: Option<&str>, cancel: &CancellationToken) -> IdeResult<u64> {
        self.update_counted(paths, revision, cancel).map(|(revision, _)| revision)
    }

    /// [`update`](Self::update), also returning how many files and folders it changed.
    pub fn update_counted(
        &self,
        paths: &[PathBuf],
        revision: Option<&str>,
        cancel: &CancellationToken,
    ) -> IdeResult<(u64, usize)> {
        self.update_reporting(paths, revision, cancel, &|_| {}).map(|(revision, summary)| (revision, summary.changed))
    }

    /// [`update_counted`](Self::update_counted), with each line svn prints (`Updating '.':`,
    /// `U    src/a.rs`, `Updated to revision 7.`) passed to `on_line` as it comes.
    pub fn update_reporting(
        &self,
        paths: &[PathBuf],
        revision: Option<&str>,
        cancel: &CancellationToken,
        on_line: &dyn Fn(String),
    ) -> IdeResult<(u64, ide_vcs::UpdateSummary)> {
        let from = self.current_repository().revision;
        let targets_of = self.paths_or_root(paths)?;
        // Update File / Update Directory: each target's own BASE (`svn info`, no server), which in
        // a mixed-revision working copy is not the root's. Update Info's "Before update" side.
        let bases: Vec<(PathBuf, u64)> = if paths.is_empty() {
            Vec::new()
        } else {
            let out = self.run(&[args(["info", "--xml", "--"]), targets(&targets_of)].concat())?;
            xml::info(&out)?.into_iter().filter_map(|i| Some((self.abs(&i.path), i.revision?))).collect()
        };
        let mut argv = args(["update", "--accept", "postpone", "-r", revision.unwrap_or("HEAD"), "--"]);
        argv.extend(targets(&targets_of));
        let out = String::from_utf8_lossy(&self.remote_streaming(&argv, Some(cancel), on_line)?).into_owned();
        let _ = self.refresh();
        let reached = reached_revision(&out)
            .ok_or_else(|| IdeError::internal(format!("unexpected `svn update` output: {out}")))?;
        let parsed = parse_update(&out, self.root());
        let externals: Vec<ide_vcs::ExternalUpdate> = parsed
            .externals
            .into_iter()
            .filter(|(_, items, _)| !items.is_empty())
            .map(|(root, mut items, reached)| {
                // The external's own repository location, read from its working copy (no server).
                let info = self.run(&[args(["info", "--xml", "--"]), vec![target(&root)]].concat()).ok();
                let repo = info.and_then(|out| xml::info(&out).ok()?.first().map(crate::workspace::repository));
                if let Some(repo) = repo {
                    with_repo_paths(&mut items, &root, &repo.path);
                }
                ide_vcs::ExternalUpdate { root, items, to_revision: reached.map(|r| r.to_string()) }
            })
            .collect();
        let mut items = parsed.items;
        with_repo_paths(&mut items, self.root(), &self.repository().path);
        for item in &mut items {
            // The innermost target holding it.
            let base = bases.iter().filter(|(t, _)| item.path.starts_with(t)).max_by_key(|(t, _)| t.as_os_str().len());
            item.from_revision = base.map(|(_, r)| *r).filter(|r| Some(*r) != from).map(|r| r.to_string());
        }
        let summary = ide_vcs::UpdateSummary {
            changed: shown_items(&items) + externals.iter().map(|e| shown_items(&e.items)).sum::<usize>(),
            items,
            from_revision: from.map(|r| r.to_string()),
            to_revision: Some(reached.to_string()),
            externals,
        };
        Ok((reached, summary))
    }

    /// `svn update` with IDEA Update Directory options (revision, depth, set-depth, ignore-externals)
    /// and streaming output.
    pub fn update_with_options(
        &self,
        paths: &[PathBuf],
        opts: &UpdateOptions,
        cancel: &CancellationToken,
        on_line: &dyn Fn(String),
    ) -> IdeResult<UpdateResult> {
        let rev = opts.revision.as_deref().map(str::trim).filter(|r| !r.is_empty()).unwrap_or("HEAD");
        if rev != "HEAD" && !rev.chars().all(|c| c.is_ascii_digit()) {
            return Err(IdeError::invalid("Revision must be HEAD or a positive number"));
        }
        let mut argv = args(["update", "--accept", "postpone", "-r", rev]);
        if let Some(depth) = opts.depth {
            let flag = if opts.set_depth { "--set-depth" } else { "--depth" };
            argv.extend(args([flag, depth.arg()]));
        }
        if opts.ignore_externals {
            argv.push("--ignore-externals".into());
        }
        argv.push("--".into());
        argv.extend(targets(&self.paths_or_root(paths)?));
        let collected = parking_lot::Mutex::new(Vec::new());
        let tee = |line: String| {
            on_line(line.clone());
            collected.lock().push(line);
        };
        self.remote_streaming(&argv, Some(cancel), &tee)?;
        let _ = self.refresh();
        let mut result = parse_update_output(collected.into_inner());
        // Each line already went to `on_line` (the console); the result keeps the first ones only.
        result.output.truncate(UPDATE_OUTPUT_LINES);
        Ok(result)
    }
}
