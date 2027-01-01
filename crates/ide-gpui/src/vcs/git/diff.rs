//! The sides of a diff: the working tree, the index, a commit, a revision or the Local History, and staging by hunk.

use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Shown {
    File { path: PathBuf, staged: bool },
}

/// A hunk of the shown patch: where its stage button sits and the backend hunks it covers.
pub struct Hunk {
    pub marker: DiffLinePosition,
    indices: Vec<u32>,
}

pub struct DiffView {
    pub title: String,
    pub state: Entity<DiffState>,
    /// Repository root: diff paths are relative to it.
    pub base: PathBuf,
    /// The file whose hunks can be staged (an unstaged diff).
    stage_path: Option<PathBuf>,
    pub hunks: Vec<Hunk>,
}

impl Git {
    /// Local History of `path`: its snapshots and labels, newest first.
    pub fn read_history(&self, path: PathBuf, cx: &App) -> Task<IdeResult<ide_workspace::DirectoryHistory>> {
        self.backend.call(cx, move |host, w| async move { ops::history::history_list_dir(&host, &w, path).await })
    }

    /// The Local History revisions of `path` in which `lines` of `text`, its text in the editor, were different.
    pub fn read_selection_history(
        &self,
        path: PathBuf,
        text: String,
        lines: (usize, usize),
        cx: &App,
    ) -> Task<IdeResult<Vec<(ide_workspace::HistoryEntry, String)>>> {
        self.backend.call(cx, move |host, w| async move {
            let entries = ops::history::history_list_dir(&host, &w, path).await?.entries;
            let read = |id: String| ops::doc::history_content(&host, &w, id);
            crate::vcs::difftab::block_revisions(&text, lines, entries, read).await
        })
    }

    /// A snapshot of `path` against the text on disk (nothing when the file is gone), or against the snapshot `newer`.
    pub fn read_history_sides(
        &self,
        path: PathBuf,
        id: String,
        newer: Option<String>,
        gone: bool,
        cx: &App,
    ) -> Task<IdeResult<(String, String)>> {
        self.backend.call(cx, move |host, w| async move {
            let old = ops::doc::history_content(&host, &w, id).await?;
            let new = match newer {
                Some(id) => ops::doc::history_content(&host, &w, id).await?,
                None if gone => String::new(),
                None => crate::backend::read_text(&host, &path).unwrap_or_default(),
            };
            Ok((old, new))
        })
    }

    /// Writes snapshots back (Revert, Restore), one after the other.
    pub fn restore_history(&self, files: Vec<(PathBuf, String)>, cx: &App) -> Task<IdeResult<()>> {
        self.backend.call(cx, move |host, w| async move {
            for (path, id) in files {
                ops::history::history_restore(&host, &w, path, id).await?;
            }
            Ok(())
        })
    }

    /// Local History > Put Label: a named point in the history of every file.
    pub fn put_label(&self, label: String, cx: &App) -> Task<IdeResult<()>> {
        self.backend.call(cx, move |host, w| async move { ops::history::history_put_label(&host, &w, label).await })
    }

    /// The text of `path` before and after commit `id` (`old` is the earlier path of a rename).
    pub fn read_commit_sides(
        &self,
        path: PathBuf,
        old: Option<PathBuf>,
        id: String,
        cx: &App,
    ) -> Task<IdeResult<(String, String)>> {
        self.read_rev_sides(path, old, format!("{id}^"), id, cx)
    }

    /// The text of `path` at revision `from` (under its earlier path `old`) and at `to`.
    pub fn read_rev_sides(
        &self,
        path: PathBuf,
        old: Option<PathBuf>,
        from: String,
        to: String,
        cx: &App,
    ) -> Task<IdeResult<(String, String)>> {
        self.backend.call(cx, move |host, w| async move {
            let old_path = old.unwrap_or_else(|| path.clone());
            let before = vcs::vcs_file_at(&host, &w, old_path, Some(from)).await.ok().flatten();
            let after = if to == crate::vcs::difftab::WORKING_TREE {
                ops::blocking(move || match path.try_exists() {
                    Ok(false) => Ok(None),
                    _ => ide_vfs::load_text(&path).map(|f| Some(f.text)),
                })
                .await?
            } else {
                vcs::vcs_file_at(&host, &w, path, Some(to)).await?
            };
            Ok((before.unwrap_or_default(), after.unwrap_or_default()))
        })
    }

    /// The two pictures of an image's diff, each absent where the image is not (added, deleted): between `revs`,
    /// or as `staging` says between HEAD, the index and the working tree.
    #[allow(clippy::type_complexity)]
    pub fn read_image_sides(
        &self,
        path: PathBuf,
        old: Option<PathBuf>,
        revs: Option<(String, String)>,
        staging: Staging,
        cx: &App,
    ) -> Task<IdeResult<(Option<(ImageFormat, Vec<u8>)>, Option<(ImageFormat, Vec<u8>)>)>> {
        self.backend.call(cx, move |host, w| async move {
            let decode = |url: Option<String>| url.as_deref().and_then(crate::vcs::difftab::decode_data_url);
            let (from, to) = match (revs, staging) {
                (Some((from, to)), _) => (from, Some(to).filter(|to| to != crate::vcs::difftab::WORKING_TREE)),
                (None, Staging::Staged) => ("HEAD".into(), Some(":0".into())),
                (None, Staging::Unstaged) => (":0".into(), None),
                (None, Staging::All) => ("HEAD".into(), None),
            };
            let old_path = old.unwrap_or_else(|| path.clone());
            let before = vcs::vcs_image_at(&host, &w, old_path, from).await.ok().flatten();
            let after = match to {
                Some(rev) => vcs::vcs_image_at(&host, &w, path, rev).await?,
                None => match ops::fs::fs_entry_kind(&host, path.clone()).await {
                    Ok(ide_vfs::EntryKind::File) => Some(ops::bytes::fs_read_image(&host, path).await?),
                    _ => None,
                },
            };
            Ok((decode(before), decode(after)))
        })
    }

    /// The two texts of the working tree diff of `path`: the committed one (under its earlier name `old` after a
    /// rename) and the working tree, or the index on one side as `staging` says. Read off the UI thread.
    pub fn read_sides(
        &self,
        path: PathBuf,
        old: Option<PathBuf>,
        staging: Staging,
        cx: &App,
    ) -> Task<IdeResult<(String, String)>> {
        let is_new = self.changes.iter().any(|c| {
            c.path.0 == path && matches!(c.unstaged.or(c.staged), Some(ChangeKind::Untracked | ChangeKind::Added))
        });
        self.backend.call(cx, move |host, w| async move {
            let at = |p: PathBuf, rev: &'static str| {
                let (host, w) = (&host, &w);
                async move { vcs::vcs_file_at(host, w, p, Some(rev.into())).await }
            };
            let committed = || async {
                match at(old.clone().unwrap_or_else(|| path.clone()), "HEAD").await {
                    Ok(text) => Ok(text.unwrap_or_default()),
                    Err(_) if is_new => Ok(String::new()),
                    Err(e) => Err(e),
                }
            };
            let disk = || match std::fs::read(&path) {
                _ if host.remote_link().is_some() => match crate::backend::read_text(&host, &path) {
                    Err(e) if e.kind != ErrorKind::NotFound => Err(e),
                    text => Ok(text.unwrap_or_default()),
                },
                Ok(bytes) => String::from_utf8(bytes)
                    .map_err(|_| ide_core::IdeError::new(ErrorKind::Unavailable, "Binary file: there is no text diff")),
                Err(_) => Ok(String::new()),
            };
            match staging {
                Staging::All => Ok((committed().await?, disk()?)),
                Staging::Staged => Ok((committed().await?, at(path.clone(), ":0").await?.unwrap_or_default())),
                Staging::Unstaged => Ok((at(path.clone(), ":0").await?.unwrap_or_default(), disk()?)),
            }
        })
    }

    /// Takes change `k` between the two texts of a diff into the index: from `to` on top of `base` when staging
    /// (`base` is what the index held), back to `base` when unstaging (`to` is what the index held). The diff the user
    /// saw is checked against the index first, so a change made meanwhile is never overwritten.
    pub fn change_index(
        &mut self,
        path: PathBuf,
        (base, to): (String, String),
        k: usize,
        unstage: bool,
        cx: &mut Context<Self>,
    ) {
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let Some(staged) = vcs::vcs_staged_text(&host, &w, path.clone()).await? else {
                return Err(ide_core::IdeError::new(
                    ErrorKind::Unavailable,
                    "The file is not in the index: stage the whole file",
                ));
            };
            let text = if unstage {
                (staged.text == to).then(|| crate::vcs::difftab::pick(&base, &to, |i| i != k))
            } else {
                (staged.text == base).then(|| crate::vcs::difftab::pick(&base, &to, |i| i == k))
            };
            let text = text.ok_or_else(|| {
                ide_core::IdeError::new(ErrorKind::Unavailable, "The index changed: the diff was reloaded")
            })?;
            vcs::vcs_save_staged_text(&host, &w, path, staged.version, text).await.map(|_| ())
        });
        let label = if unstage { "Unstaging the change\u{2026}" } else { "Staging the change\u{2026}" };
        self.exec(label, task, cx, |_, (), _| {});
    }

    pub fn show_file(&mut self, path: PathBuf, staged: bool, cx: &mut Context<Self>) {
        let shown = Shown::File { path: path.clone(), staged };
        self.shown = Some(shown.clone());
        let Some(status) = self.changes.iter().find(|c| c.path.0 == path) else { return };
        let rel = status.rel_path.clone();
        let depth = Path::new(&rel).components().count();
        let base = path.ancestors().nth(depth).unwrap_or(&path).to_path_buf();
        let target = path.clone();
        let task = self.backend.call(cx, move |host, w| async move {
            let patch = vcs::vcs_diff_text(&host, &w, target.clone(), staged).await?;
            let hunks = if staged {
                Vec::new()
            } else {
                let old = vcs::vcs_file_at(&host, &w, target.clone(), Some(":0".into())).await?.unwrap_or_default();
                let new = crate::backend::read_text(&host, &target).unwrap_or_default();
                vcs::vcs_diff_hunks(old, new).await
            };
            Ok((patch, hunks))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.shown.as_ref() != Some(&shown) {
                    return;
                }
                match result {
                    Ok((patch, hunks)) => {
                        let stage_path = (!staged).then_some(path);
                        this.set_diff(rel, &patch, base, stage_path, &hunks, cx);
                    }
                    Err(e) => this.output = e.message,
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn reload_diff(&mut self, cx: &mut Context<Self>) {
        if let Some(Shown::File { path, staged }) = self.shown.clone() {
            let listed = self
                .changes
                .iter()
                .any(|c| c.path.0 == path && if staged { c.staged.is_some() } else { c.unstaged.is_some() });
            if listed {
                self.show_file(path, staged, cx);
            } else {
                (self.diff, self.shown) = (None, None);
            }
        }
    }

    fn set_diff(
        &mut self,
        title: String,
        patch: &str,
        base: PathBuf,
        stage_path: Option<PathBuf>,
        line_hunks: &[LineHunk],
        cx: &mut Context<Self>,
    ) {
        let files = DiffFile::parse(patch).unwrap_or_else(|e| {
            self.output = format!("Cannot show the diff: {e}");
            Vec::new()
        });
        let hunks = match (files.first(), &stage_path) {
            (Some(file), Some(_)) => hunk_map(patch, line_hunks, file.path().as_ref()),
            _ => Vec::new(),
        };
        let mode = self.mode;
        let state = cx.new(|cx| DiffState::new(files, cx).with_mode(mode));
        self.diff = Some(DiffView { title, state, base, stage_path, hunks });
    }

    /// Stages the changes of the saved file `path` that touch lines `start..start + lines` (a gutter change).
    pub fn stage_lines(&mut self, path: PathBuf, start: u32, lines: u32, cx: &mut Context<Self>) {
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let index = vcs::vcs_file_at(&host, &w, path.clone(), Some(":0".into())).await?.unwrap_or_default();
            let disk = crate::backend::read_text(&host, &path).unwrap_or_default();
            let hunks = vcs::vcs_diff_hunks(index, disk).await;
            let end = start + lines.max(1);
            let indices: Vec<u32> = (0..hunks.len() as u32)
                .filter(|&i| {
                    let h = &hunks[i as usize];
                    h.start < end && start < h.start + h.lines.max(1)
                })
                .collect();
            if indices.is_empty() {
                return Err(ide_core::IdeError::new(ErrorKind::Unavailable, "Nothing to stage for this change"));
            }
            vcs::vcs_stage_hunks(&host, &w, path, indices).await
        });
        self.exec("Staging the change\u{2026}", task, cx, |_, (), _| {});
    }

    pub fn stage_hunk(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some((path, indices)) =
            self.diff.as_ref().and_then(|d| Some((d.stage_path.clone()?, d.hunks.get(index)?.indices.clone())))
        else {
            return;
        };
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { vcs::vcs_stage_hunks(&host, &w, path, indices).await });
        self.exec("Staging the hunk\u{2026}", task, cx, |_, (), _| {});
    }
}

/// `-a,b +c,d` of a hunk header: the first old line and the new range.
pub(super) fn parse_header(header: &str) -> Option<(usize, usize, usize)> {
    let mut parts = header.split_whitespace();
    let range = |s: &str| {
        let (start, len) = s.split_once(',').unwrap_or((s, "1"));
        Some((start.parse::<usize>().ok()?, len.parse::<usize>().ok()?))
    };
    let (old, _) = range(parts.next()?.strip_prefix('-')?)?;
    let (new, len) = range(parts.next()?.strip_prefix('+')?)?;
    Some((old, new, len))
}

/// One entry per hunk of `patch` with the backend hunks (which are never merged the way git's
/// context merges them) whose new-side lines fall inside it.
pub(super) fn hunk_map(patch: &str, line_hunks: &[LineHunk], path: &str) -> Vec<Hunk> {
    patch
        .lines()
        .filter_map(|l| l.strip_prefix("@@ ").and_then(parse_header))
        .map(|(old, new, len)| {
            let (from, to) = (new.saturating_sub(1) as u32, (new.saturating_sub(1) + len) as u32);
            let indices =
                (0..line_hunks.len() as u32).filter(|&i| (from..=to).contains(&line_hunks[i as usize].start)).collect();
            let marker = if len > 0 {
                DiffLinePosition::new(path.to_owned(), DiffSide::Modified, new)
            } else {
                DiffLinePosition::new(path.to_owned(), DiffSide::Original, old)
            };
            Hunk { marker, indices }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn line(start: u32) -> LineHunk {
        LineHunk {
            kind: ide_vcs::HunkKind::Modified,
            start,
            lines: 1,
            old_start: start,
            old_lines: 1,
            old_text: String::new(),
        }
    }

    #[test]
    fn header_numbers_default_to_one_line() {
        assert_eq!(parse_header("-3,5 +4 @@ fn x"), Some((3, 4, 1)));
        assert_eq!(parse_header("-0,0 +1,3 @@"), Some((0, 1, 3)));
        assert_eq!(parse_header("nonsense"), None);
    }

    #[test]
    fn backend_hunks_land_in_the_git_hunk_that_covers_them() {
        let patch = "diff --git a/f b/f\n@@ -1,6 +1,6 @@\n x\n@@ -30,5 +30,5 @@\n y\n";
        let hunks = hunk_map(patch, &[line(1), line(3), line(31)], "f");
        assert_eq!(hunks.len(), 2);
        assert_eq!(hunks[0].indices, vec![0, 1]);
        assert_eq!(hunks[1].indices, vec![2]);
    }
}
