//! Loading the log: its pages and graph, and the filter by text, branch, author, path and date.

use crate::vcs::git::*;

const PAGE: u32 = 50;

impl Git {
    /// Loads the first page of the log the first time it is shown.
    pub fn ensure_log(&mut self, cx: &mut Context<Self>) {
        if !self.log_wanted && self.repo == RepoState::Repo {
            self.load_log(true, cx);
        }
    }

    /// Loads the first page of the log, or the next one. A page from before the latest reset is
    /// dropped, and a "load more" asked during a reset runs after it.
    pub fn load_log(&mut self, reset: bool, cx: &mut Context<Self>) {
        self.load_log_sized(reset, PAGE, cx);
    }

    /// Starts over like `load_log(true)` but as far down as the log was already loaded.
    pub(in crate::vcs::git) fn reload_log(&mut self, cx: &mut Context<Self>) {
        self.load_log_sized(true, (self.log.len() as u32).max(PAGE), cx);
    }

    fn load_log_sized(&mut self, reset: bool, limit: u32, cx: &mut Context<Self>) {
        self.log_wanted = true;
        let Some((generation, skip)) = self.log_gate.begin(reset, self.log.len() as u32) else { return };
        let mut query = self.filter.query(skip);
        query.limit = limit;
        query.branch = query.branch.map(|name| branch_ref(&self.branches, name));
        query.branches = query.branches.into_iter().map(|name| branch_ref(&self.branches, name)).collect();
        let picked = self.filter.authors();
        if !picked.is_empty() {
            let identities = self.identities();
            // Each picked person stands for all their identities.
            for other in picked.iter().flat_map(|p| people::others(p, identities.iter().map(String::as_str))) {
                if !picked.contains(&other) && !query.authors.contains(&other) {
                    query.authors.push(other);
                }
            }
        }
        let task = self.backend.call(cx, move |host, w| async move { vcs::vcs_log(&host, &w, None, query).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                let (landed, more_now) = this.log_gate.finish(generation, reset);
                match (result, landed) {
                    (Ok(page), Landed::Replace) => {
                        this.log_more = page.len() as u32 == limit;
                        this.log = page;
                        this.graph.clear();
                        this.graph_state = graph::GraphState::default();
                        this.graph_epoch += 1;
                    }
                    (Ok(page), Landed::Append) => {
                        this.log_more = page.len() as u32 == PAGE;
                        this.log.extend(page);
                    }
                    (Err(e), Landed::Replace | Landed::Append) => this.output = e.message,
                    (_, Landed::Drop) => {}
                }
                if more_now {
                    this.load_log(false, cx);
                }
                this.pump_graph(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Lays out the commits that have no graph row yet on a background thread, one batch at a time.
    fn pump_graph(&mut self, cx: &mut Context<Self>) {
        if self.graph_busy || self.graph.len() >= self.log.len() {
            return;
        }
        self.graph_busy = true;
        let epoch = self.graph_epoch;
        let state = self.graph_state.clone();
        let tail: Vec<_> = self.log[self.graph.len()..]
            .iter()
            .map(|c| {
                (
                    c.id.clone(),
                    c.graph_parents.clone().unwrap_or_else(|| c.parents.clone()),
                    c.graph_dashed.clone(),
                    c.containing_branches.first().cloned(),
                )
            })
            .collect();
        let work = cx.background_spawn(async move {
            let nodes: Vec<graph::Node> = tail
                .iter()
                .map(|(id, parents, dashed, branch)| graph::Node { id, parents, dashed, branch: branch.as_deref() })
                .collect();
            graph::compute(&nodes, state)
        });
        cx.spawn(async move |this, cx| {
            let (rows, state) = work.await;
            this.update(cx, |this, cx| {
                this.graph_busy = false;
                if this.graph_epoch == epoch {
                    this.graph.extend(rows);
                    this.graph_state = state;
                }
                this.pump_graph(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Replaces the filters and reloads the log from the top.
    pub fn set_filter(&mut self, filter: LogFilter, cx: &mut Context<Self>) {
        if filter == self.filter {
            return;
        }
        self.filter = filter;
        if let Some(root) = &self.key {
            for path in self.filter.path.iter_mut().chain(&mut self.filter.more_paths) {
                *path = ide_core::host_path::join(root, path.as_str()).to_string_lossy().into_owned();
            }
        }
        self.load_log(true, cx);
        cx.notify();
    }

    /// The author identities known so far, those of the loaded commits first (newest first).
    fn identities(&self) -> Vec<String> {
        let mut commits: Vec<&Commit> = self.log.iter().collect();
        commits.sort_by(|a, b| b.time_ms.total_cmp(&a.time_ms));
        let loaded = commits.into_iter().map(|c| format!("{} <{}>", c.author, c.email));
        loaded.chain(self.users.iter().cloned()).collect()
    }

    /// The people the User filter offers.
    pub fn people(&self) -> Vec<String> {
        people::labels(self.identities().iter().map(String::as_str))
    }

    /// The authors of the repository, for the User filter.
    /// Loads the authors when none are known yet, as before the first commit.
    pub fn want_users(&mut self, cx: &mut Context<Self>) {
        if self.users.is_empty() {
            self.load_users(cx);
        }
    }

    pub fn load_users(&mut self, cx: &mut Context<Self>) {
        let task = self.backend.call(cx, move |host, w| async move { vcs::vcs_log_users(&host, &w, None).await });
        cx.spawn(async move |this, cx| {
            let users = task.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                this.users = users;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Copy Commit Message: the whole messages of `ids`, the newest first, with an empty line between them.
    pub fn copy_messages(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        let known: Vec<(String, Option<String>)> = self
            .log
            .iter()
            .filter(|c| ids.contains(&c.id))
            .map(|c| (c.id.clone(), (!c.message_truncated).then(|| c.message.clone())))
            .collect();
        let task = self.backend.call(cx, move |host, w| async move {
            let mut texts = Vec::new();
            for (id, message) in known {
                let message = match message {
                    Some(message) => message,
                    None => vcs::vcs_log_details(&host, &w, None, id).await?.message,
                };
                texts.push(message.trim().to_owned());
            }
            Ok(texts.join("\n\n"))
        });
        cx.spawn(async move |this, cx| {
            let text = task.await;
            this.update(cx, |this, cx| match text {
                Ok(text) if text.is_empty() => {}
                Ok(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
                Err(e) => this.fail(e.message, cx),
            })
            .ok();
        })
        .detach();
    }

    fn load_containing(&mut self, id: String, cx: &mut Context<Self>) {
        self.containing = None;
        let ask = vec![id.clone()];
        let task = self.backend.call(cx, move |host, w| async move {
            vcs::vcs_log_details_batch(&host, &w, None, ask, RequestId::next()).await
        });
        cx.spawn(async move |this, cx| {
            let found = task.await.ok().and_then(|mut d| d.pop()).map(|d| d.containing_branches);
            this.update(cx, |this, cx| {
                if this.selected.as_ref() == Some(&id) {
                    this.containing = found;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn show_commit(&mut self, id: String, cx: &mut Context<Self>) {
        self.selected = Some(id.clone());
        self.commit_files.clear();
        self.commit_files_error = None;
        self.load_containing(id.clone(), cx);
        let files = self.backend.call(cx, {
            let id = id.clone();
            move |host, w| async move { vcs::vcs_commit_files(&host, &w, None, id).await }
        });
        let wanted = id.clone();
        cx.spawn(async move |this, cx| {
            let files = files.await;
            this.update(cx, |this, cx| {
                if this.selected.as_deref() == Some(wanted.as_str()) {
                    match files {
                        Ok(files) => this.commit_files = files,
                        Err(e) => this.commit_files_error = Some(e.message),
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }
}

/// What the filter bar of the log asks for; `Default` shows everything.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LogFilter {
    pub text: String,
    pub regex: bool,
    pub match_case: bool,
    pub branch: Option<String>,
    /// Branches shown next to `branch`; empty without one.
    pub more_branches: Vec<String>,
    pub author: Option<String>,
    /// More authors next to the first, picked in Select… of the filter.
    pub more_authors: Vec<String>,
    pub since_ms: Option<f64>,
    /// Exclusive: the day after the chosen "To" date.
    pub until_ms: Option<f64>,
    /// What the Date button shows.
    pub date_label: Option<String>,
    pub path: Option<String>,
    /// Paths shown next to `path`; empty without one.
    pub more_paths: Vec<String>,
    /// File history: `path` is one file and the log follows its renames.
    pub follow: bool,
    /// A revision range such as `main..topic` (branch comparison).
    pub range: Option<String>,
    /// The Sort menu of the log: topological, by commit date or incoming commits first.
    pub order: ide_vcs::LogOrder,
    pub first_parent: bool,
    pub no_merges: bool,
}

impl LogFilter {
    /// Replaces the Branch filter; an empty list shows every branch.
    pub fn set_branches(&mut self, branches: Vec<String>) {
        let mut branches = branches.into_iter();
        self.branch = branches.next();
        self.more_branches = branches.collect();
    }

    /// Replaces the Paths filter; an empty list clears it.
    pub fn set_paths(&mut self, paths: Vec<String>) {
        let mut paths = paths.into_iter();
        self.path = paths.next();
        self.more_paths = paths.collect();
        self.follow = false;
    }

    pub fn query(&self, skip: u32) -> LogQuery {
        let text = self.text.trim();
        LogQuery {
            skip,
            limit: PAGE,
            text: (!text.is_empty()).then(|| text.to_owned()),
            text_regex: self.regex,
            text_match_case: self.match_case,
            branch: self.branch.clone(),
            branches: self.more_branches.clone(),
            author: self.author.clone(),
            authors: self.more_authors.clone(),
            authors_exact: true,
            since_ms: self.since_ms,
            until_ms: self.until_ms,
            range: self.range.clone(),
            paths: self.path.iter().chain(&self.more_paths).map(|p| ide_core::IpcPath(PathBuf::from(p))).collect(),
            follow: self.follow,
            order: self.order,
            first_parent: self.first_parent,
            no_merges: self.no_merges,
            ..Default::default()
        }
    }

    /// Every branch the filter names, the first one first.
    pub fn branches(&self) -> Vec<String> {
        self.branch.iter().chain(&self.more_branches).cloned().collect()
    }

    pub fn authors(&self) -> Vec<String> {
        self.author.iter().chain(&self.more_authors).cloned().collect()
    }

    pub fn set_authors(&mut self, mut names: Vec<String>) {
        self.more_authors = names.split_off(names.len().min(1));
        self.author = names.pop();
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// The full ref of the branch `name`, as git reads a bare name that is also a tag as the tag. Anything but a
/// known branch (`HEAD`) stays as it is.
fn branch_ref(branches: &[Branch], name: String) -> String {
    match branches.iter().filter(|b| b.name == name).min_by_key(|b| b.remote) {
        Some(b) => format!("refs/{}/{name}", if b.remote { "remotes" } else { "heads" }),
        None => name,
    }
}

/// `2024-05-17` for a Unix time in milliseconds (UTC).
pub fn date(ms: f64) -> String {
    let days = (ms / DAY_MS).floor() as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

pub(in crate::vcs::git) const DAY_MS: f64 = 86_400_000.;

/// `2024-05-17` to the start of that day, Unix milliseconds (UTC), as the log's date range dialog reads it.
pub fn parse_day(text: &str) -> Option<f64> {
    let mut parts = text.trim().split('-');
    let (y, m, d) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || y.len() != 4 || m.len() != 2 || d.len() != 2 {
        return None;
    }
    let (y, m, d): (i64, i64, i64) = (y.parse().ok()?, m.parse().ok()?, d.parse().ok()?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    // A day the month does not have (2024-02-31) would roll over: reject it.
    (date(days as f64 * DAY_MS).ends_with(&format!("-{m:02}-{d:02}"))).then_some(days as f64 * DAY_MS)
}

/// The range of the date dialog: `after` inclusive, `before` the day after the chosen "To" date.
pub fn day_range(from: &str, to: &str) -> Result<(Option<f64>, Option<f64>), &'static str> {
    let day =
        |text: &str| if text.trim().is_empty() { Ok(None) } else { parse_day(text).map(Some).ok_or("Use YYYY-MM-DD") };
    let (after, before) = (day(from)?, day(to)?.map(|t| t + DAY_MS));
    match (after, before) {
        (None, None) => Err("Choose a start or end date"),
        (Some(a), Some(b)) if a >= b => Err("The start date is after the end date"),
        _ => Ok((after, before)),
    }
}

pub fn range_label(after: Option<f64>, before: Option<f64>) -> String {
    match (after, before) {
        (Some(a), Some(b)) => format!("{} \u{2013} {}", date(a), date(b - DAY_MS)),
        (Some(a), None) => format!("after {}", date(a)),
        (None, Some(b)) => format!("until {}", date(b - DAY_MS)),
        (None, None) => String::new(),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Landed {
    Replace,
    Append,
    Drop,
}

/// Orders the pages of the log: replies arrive in any order, only the latest reset and a page
/// that was asked after it may change the list.
#[derive(Default)]
pub struct LogGate {
    generation: u64,
    resetting: bool,
    loading_more: bool,
    queued_more: bool,
}

impl LogGate {
    /// `(generation, skip)` to request, or `None` when the request waits or is a duplicate.
    pub fn begin(&mut self, reset: bool, len: u32) -> Option<(u64, u32)> {
        if reset {
            self.generation += 1;
            self.resetting = true;
            return Some((self.generation, 0));
        }
        if self.resetting {
            self.queued_more = true;
            return None;
        }
        if self.loading_more {
            return None;
        }
        self.loading_more = true;
        Some((self.generation, len))
    }

    /// What to do with the reply, and whether a waiting "load more" can start now.
    pub fn finish(&mut self, generation: u64, reset: bool) -> (Landed, bool) {
        if reset {
            if generation != self.generation {
                return (Landed::Drop, false);
            }
            self.resetting = false;
            return (Landed::Replace, std::mem::take(&mut self.queued_more));
        }
        self.loading_more = false;
        if generation != self.generation {
            // The list was reset while this page was on its way: ask again once it is current.
            self.queued_more |= self.resetting;
            return (Landed::Drop, !self.resetting);
        }
        (Landed::Append, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn day_ranges_follow_the_web_dialog() {
        assert_eq!(parse_day("1970-01-02"), Some(DAY_MS));
        assert_eq!(parse_day("2024-02-31"), None);
        assert_eq!(parse_day("24-1-1"), None);
        let (a, b) = day_range("2024-05-01", "2024-05-17").unwrap();
        assert_eq!(range_label(a, b), "2024-05-01 \u{2013} 2024-05-17");
        assert_eq!(b.unwrap() - parse_day("2024-05-17").unwrap(), DAY_MS);
        assert_eq!(day_range("", ""), Err("Choose a start or end date"));
        assert_eq!(day_range("2024-05-17", "2024-05-01"), Err("The start date is after the end date"));
        assert_eq!(range_label(day_range("2024-05-01", "").unwrap().0, None), "after 2024-05-01");
        assert_eq!(range_label(None, day_range("", "2024-05-01").unwrap().1), "until 2024-05-01");
    }

    #[test]
    fn dates_are_civil_utc() {
        assert_eq!(date(0.0), "1970-01-01");
        assert_eq!(date(1_715_904_000_000.0), "2024-05-17");
        assert_eq!(date(951_782_400_000.0), "2000-02-29");
    }

    #[test]
    fn a_page_asked_before_a_reset_never_lands_after_it() {
        let mut gate = LogGate::default();
        let (g1, _) = gate.begin(true, 0).unwrap();
        assert_eq!(gate.finish(g1, true), (Landed::Replace, false));
        let (gm, skip) = gate.begin(false, 50).unwrap();
        assert_eq!(skip, 50);
        let (g2, _) = gate.begin(true, 50).unwrap();
        // the old page overtakes the reset: dropped, and asked again after the reset
        assert_eq!(gate.finish(gm, false), (Landed::Drop, false));
        assert_eq!(gate.finish(g2, true), (Landed::Replace, true));
        let (_, skip) = gate.begin(false, 50).unwrap();
        assert_eq!(skip, 50);
    }

    #[test]
    fn a_reset_that_finishes_first_still_gets_its_page() {
        let mut gate = LogGate::default();
        let (g1, _) = gate.begin(true, 0).unwrap();
        gate.finish(g1, true);
        let (gm, _) = gate.begin(false, 50).unwrap();
        let (g2, _) = gate.begin(true, 50).unwrap();
        assert_eq!(gate.finish(g2, true), (Landed::Replace, false));
        assert_eq!(gate.finish(gm, false), (Landed::Drop, true));
    }

    #[test]
    fn more_asked_during_a_reset_waits_and_a_stale_reset_is_dropped() {
        let mut gate = LogGate::default();
        let (g1, _) = gate.begin(true, 0).unwrap();
        let (g2, _) = gate.begin(true, 0).unwrap();
        assert_eq!(gate.begin(false, 0), None);
        assert_eq!(gate.finish(g2, true), (Landed::Replace, true));
        assert_eq!(gate.finish(g1, true), (Landed::Drop, false));
        assert!(gate.begin(false, 50).is_some());
        assert_eq!(gate.begin(false, 50), None);
    }
}
