//! History tabs of the Git tool window: the commits of one file, or of the lines selected in it.

use crate::vcs::git::{Git, LogFilter};
use gpui_kit::*;
use ide_core::RequestId;
use ide_host::ops::vcs::commands as vcs;
use std::path::{Path, PathBuf};

const LIMIT: u32 = 500;

pub struct HistoryRow {
    pub id: String,
    pub author: String,
    pub time_ms: f64,
    pub summary: String,
    /// The repository-relative name the file had in this commit, when the host says.
    pub path: Option<String>,
}

pub struct HistoryTab {
    pub path: PathBuf,
    /// The selected lines (0-based, inclusive) of a selection history.
    pub lines: Option<(u32, u32)>,
    pub rows: Vec<HistoryRow>,
    pub selected: Option<usize>,
    pub loading: bool,
    /// The repository changed since the tab asked: an error may be about the state before.
    outdated: bool,
    pub error: Option<String>,
}

impl HistoryTab {
    /// `History: name`, and `History: name:12-20` for lines (one-based, as the editor counts them).
    pub fn label(&self) -> String {
        let name =
            self.path.file_name().map_or_else(|| self.path.display().to_string(), |n| n.to_string_lossy().into());
        match self.lines {
            Some((a, b)) if a == b => format!("History: {name}:{}", a + 1),
            Some((a, b)) => format!("History: {name}:{}-{}", a + 1, b + 1),
            None => format!("History: {name}"),
        }
    }
}

impl Git {
    /// File history: its own tab listing the commits of `path`, renames followed.
    pub fn show_history(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.open_history(path, None, cx);
    }

    /// History for Selection: the commits that touched `lines` (0-based, inclusive) of `path`.
    pub fn show_selection_history(&mut self, path: &Path, lines: (u32, u32), cx: &mut Context<Self>) {
        self.open_history(path, Some(lines), cx);
    }

    fn open_history(&mut self, path: &Path, lines: Option<(u32, u32)>, cx: &mut Context<Self>) {
        self.worktrees_shown = false;
        if let Some(i) = self.histories.iter().position(|t| t.path == path && t.lines == lines) {
            self.history_shown = Some(i);
            if self.histories[i].error.is_some() {
                self.load_history(i, cx);
            }
            return cx.notify();
        }
        self.histories.push(HistoryTab {
            path: path.to_path_buf(),
            lines,
            rows: Vec::new(),
            selected: None,
            loading: false,
            outdated: false,
            error: None,
        });
        let at = self.histories.len() - 1;
        self.history_shown = Some(at);
        self.load_history(at, cx);
        cx.notify();
    }

    /// The repository changed, or was found only now: the histories that could not be read are asked for again.
    pub(in crate::vcs::git) fn retry_histories(&mut self, cx: &mut Context<Self>) {
        for i in 0..self.histories.len() {
            self.histories[i].outdated = true;
            if self.histories[i].error.is_some() {
                self.load_history(i, cx);
            }
        }
    }

    fn load_history(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.histories.get_mut(i).filter(|t| !t.loading) else { return };
        (tab.loading, tab.outdated, tab.error) = (true, false, None);
        let (path, lines) = (tab.path.clone(), tab.lines);
        let task = self.backend.call(cx, {
            let path = path.clone();
            move |host, w| async move {
                let row = |id: String, author: String, time_ms: f64, summary: String, path: Option<String>| {
                    HistoryRow { id, author, time_ms, summary, path }
                };
                match lines {
                    None => {
                        let filter = LogFilter {
                            path: Some(path.to_string_lossy().into_owned()),
                            follow: true,
                            ..Default::default()
                        };
                        let mut query = filter.query(0);
                        query.limit = LIMIT;
                        let log = vcs::vcs_log(&host, &w, None, query).await?;
                        Ok(log.into_iter().map(|c| row(c.id, c.author, c.time_ms, c.summary, c.history_path)).collect())
                    }
                    Some(lines) => {
                        let found = vcs::vcs_block_history(&host, &w, RequestId::next(), path, None, lines).await?;
                        Ok(found
                            .revisions
                            .into_iter()
                            .map(|r| row(r.id, r.author, r.time_ms, r.summary, Some(r.path)))
                            .collect::<Vec<_>>())
                    }
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Some(i) = this.histories.iter().position(|t| t.path == path && t.lines == lines) {
                    let tab = &mut this.histories[i];
                    tab.loading = false;
                    match result {
                        Ok(rows) => tab.rows = rows,
                        Err(_) if tab.outdated => this.load_history(i, cx),
                        Err(e) => tab.error = Some(e.message),
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn close_history(&mut self, i: usize, cx: &mut Context<Self>) {
        if i < self.histories.len() {
            self.histories.remove(i);
            self.history_shown = match self.history_shown {
                Some(s) if s == i => None,
                Some(s) if s > i => Some(s - 1),
                other => other,
            };
            cx.notify();
        }
    }

    pub fn show_log_tab(&mut self, cx: &mut Context<Self>) {
        (self.history_shown, self.worktrees_shown) = (None, false);
        cx.notify();
    }

    pub fn show_history_tab(&mut self, i: usize, cx: &mut Context<Self>) {
        if i < self.histories.len() {
            (self.history_shown, self.worktrees_shown) = (Some(i), false);
            cx.notify();
        }
    }

    /// Selecting a commit shows what it changed in the file.
    pub fn select_history_row(&mut self, tab: usize, row: usize, cx: &mut Context<Self>) {
        let (Some(root), Some(t)) = (self.key.clone(), self.histories.get_mut(tab)) else { return };
        let Some(r) = t.rows.get(row) else { return };
        t.selected = Some(row);
        let (id, wanted) =
            (r.id.clone(), r.path.clone().or_else(|| Some(t.path.strip_prefix(&root).ok()?.to_str()?.to_owned())));
        let path = t.path.clone();
        let files = self.backend.call(cx, {
            let id = id.clone();
            move |host, w| async move { vcs::vcs_commit_files(&host, &w, None, id).await }
        });
        let workspace = self.workspace.clone();
        cx.spawn(async move |_, cx| {
            let files = files.await.unwrap_or_default();
            let file = match files.as_slice() {
                [only] => Some(only),
                files => files.iter().find(|f| Some(&f.path) == wanted.as_ref()),
            };
            let (new, old) = match file {
                Some(f) => (root.join(&f.path), f.old_path.as_ref().map(|o| root.join(o))),
                None => (path, None),
            };
            workspace.update(cx, |w, cx| w.open_commit_diff(new, old, id, cx)).ok();
        })
        .detach();
        cx.notify();
    }
}
