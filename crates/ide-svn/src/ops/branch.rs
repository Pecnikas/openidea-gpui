//! Branches and tags: where they are, creating, switching and comparing them.

use super::{Depth, committed_revision, validate_revision, validate_url};
use crate::cli::{args, is_absent, target, url_target};
use crate::ops::remote::escape_path;
use crate::ops::update::reached_revision;
use crate::workspace::{Layout, Repository, WorkingCopy, unescape_url};
use crate::xml;
use ide_core::{CancellationToken, IdeError, IdeResult};
use std::io::Write;
use std::path::{Path, PathBuf};

impl WorkingCopy {
    /// `svn switch` of the whole working copy to `url` (another branch);
    /// returns the revision reached.
    pub fn switch(&self, url: &str, revision: Option<&str>, cancel: &CancellationToken) -> IdeResult<u64> {
        let mut argv = args(["switch", "--accept", "postpone", "-r", revision.unwrap_or("HEAD")]);
        argv.push("--".into());
        argv.push(url_target(url));
        // `switch`, `merge` and `relocate` take their working-copy path as written: no peg revision.
        argv.push(self.root().into());
        let out = String::from_utf8_lossy(&self.remote(&argv, Some(cancel))?).into_owned();
        self.refresh()?;
        reached_revision(&out).ok_or_else(|| IdeError::internal(format!("unexpected `svn switch` output: {out}")))
    }

    /// `svn relocate`: the same repository moved, `url` being this working copy's
    /// new URL (another host or scheme, the same path in the repository).
    pub fn relocate(&self, url: &str, cancel: &CancellationToken) -> IdeResult<()> {
        let repository = self.current_repository();
        let path = if repository.path == "/" { "" } else { repository.path.as_str() };
        // The whole checkout moves: its URLs change from the old repository root to the new one.
        let new_root = url
            .trim_end_matches('/')
            .strip_suffix(&repository.url[repository.root_url.len()..])
            .ok_or_else(|| IdeError::invalid(format!("the new URL must end with {path}, like the current one")))?;
        let argv =
            [args(["relocate", "--", &repository.root_url, new_root]), vec![self.wc_root().as_os_str().to_owned()]]
                .concat();
        self.remote(&argv, Some(cancel))?;
        self.refresh()
    }

    fn configured_branch_config(&self, repo: &Repository) -> Option<crate::cli::BranchConfig> {
        let configs = self.svn.ctx.settings().branch_configurations;
        if configs.is_empty() {
            return None;
        }
        let root_key = normalize_key(&self.root().to_string_lossy());
        let url_key = normalize_key(&repo.url);
        let repo_root_key = normalize_key(&repo.root_url);
        for candidate in [root_key, url_key, repo_root_key] {
            if candidate.is_empty() {
                continue;
            }
            if let Some((_, cfg)) = configs.iter().find(|(k, _)| normalize_key(k) == candidate) {
                return Some(cfg.clone());
            }
        }
        None
    }

    fn resolve_layout(
        &self,
        repo: &Repository,
        override_cfg: Option<(&str, &[String])>,
    ) -> Option<ResolvedBranchLayout> {
        let cfg_pair = match override_cfg {
            Some((trunk, locs)) => Some((trunk.to_owned(), locs.to_vec())),
            None => self.configured_branch_config(repo).map(|c| (c.trunk_url, c.branch_locations)),
        };
        if let Some((raw_trunk, raw_locs)) = cfg_pair
            && (!raw_trunk.trim().is_empty() || raw_locs.iter().any(|l| !l.trim().is_empty()))
        {
            let trunk_url = Some(normalize_key(&raw_trunk)).filter(|s| !s.is_empty());
            let mut clean_locs = Vec::new();
            for loc in raw_locs {
                let norm = normalize_key(&loc);
                if !norm.is_empty() && !clean_locs.contains(&norm) {
                    clean_locs.push(norm);
                }
            }
            let locations: Vec<BranchLocationEntry> = clean_locs
                .iter()
                .map(|loc| BranchLocationEntry {
                    label: container_label(loc, &repo.root_url, &clean_locs),
                    url: loc.clone(),
                    is_tag: loc.ends_with("/tags") || loc.contains("/tags/"),
                })
                .collect();
            let repo_url = normalize_key(&repo.url);
            let mut current_line = None;
            let mut rest_encoded = String::new();
            if let Some(t) = &trunk_url {
                if repo_url == *t {
                    current_line = Some("trunk".to_owned());
                } else if let Some(rest) = repo_url.strip_prefix(&format!("{t}/")) {
                    current_line = Some("trunk".to_owned());
                    rest_encoded = format!("/{rest}");
                }
            }
            if current_line.is_none() {
                for loc in &locations {
                    if let Some(after) = repo_url.strip_prefix(&format!("{}/", loc.url)) {
                        let (seg, rest) = match after.split_once('/') {
                            Some((s, r)) => (s, format!("/{r}")),
                            None => (after, String::new()),
                        };
                        current_line = Some(format!("{}/{}", loc.label, unescape_url(seg)));
                        rest_encoded = rest;
                        break;
                    }
                }
            }
            let cache_key = format!("cfg|{}|{}", trunk_url.as_deref().unwrap_or(""), clean_locs.join("|"));
            return Some(ResolvedBranchLayout { cache_key, trunk_url, locations, current_line, rest_encoded });
        }

        let layout = Layout::of(&repo.path)?;
        // The layout's folder as svn printed it: unescaped (a project in `my project/`).
        let base = format!("{}{}", normalize_key(&repo.root_url), escape_path(&layout.base));
        Some(ResolvedBranchLayout {
            cache_key: format!("std|{base}"),
            trunk_url: Some(format!("{base}/trunk")),
            locations: vec![
                BranchLocationEntry { label: "branches".into(), url: format!("{base}/branches"), is_tag: false },
                BranchLocationEntry { label: "tags".into(), url: format!("{base}/tags"), is_tag: true },
            ],
            current_line: Some(layout.line),
            rest_encoded: escape_path(&layout.rest),
        })
    }

    /// Current line name (`trunk`, `branches/x`, `custom/x`) from shared per-root layout resolution.
    pub(crate) fn current_line_name(&self, repo: &Repository) -> Option<String> {
        self.resolve_layout(repo, None).and_then(|l| l.current_line)
    }

    /// The lines of development of the working copy's configured or standard layout (`trunk`,
    /// `branches/*`, `tags/*` or configured branch locations), the current one marked. Contacts the server.
    pub fn lines(&self, cancel: &CancellationToken) -> IdeResult<Vec<ide_vcs::Branch>> {
        let repository = self.current_repository();
        let Some(resolved) = self.resolve_layout(&repository, None) else { return Ok(Vec::new()) };
        // Listed again at most once a minute (the current one is marked afresh each time).
        if let Some((at, cache_key, lines)) = self.lines_cache.lock().as_ref()
            && *cache_key == resolved.cache_key
            && at.elapsed() < LINES_FRESH
        {
            return Ok(lines
                .iter()
                .map(|b| ide_vcs::Branch {
                    current: resolved.current_line.as_deref() == Some(b.name.as_str()),
                    ..b.clone()
                })
                .collect());
        }
        let mut lines = Vec::new();
        let make_line = |name: String, rev: Option<u64>, time_ms: f64| ide_vcs::Branch {
            current: resolved.current_line.as_deref() == Some(name.as_str()),
            name,
            remote: false,
            upstream: None,
            tracked_tip: None,
            ahead: 0,
            behind: 0,
            outgoing: None,
            last_commit_ms: time_ms,
            commit: rev.map(|r| r.to_string()).unwrap_or_default(),
        };
        let mut first_err: Option<IdeError> = None;
        if let Some(trunk_url) = resolved.trunk_url.as_deref() {
            match self.remote(&[args(["info", "--xml", "--"]), vec![url_target(trunk_url)]].concat(), Some(cancel)) {
                Ok(out) => {
                    if let Ok(infos) = xml::info(&out)
                        && let Some(entry) = infos.into_iter().find(|e| e.kind == "dir")
                    {
                        lines.push(make_line(
                            "trunk".into(),
                            entry.last_changed_rev.or(entry.revision),
                            entry.last_changed_date_ms,
                        ));
                    }
                }
                Err(e) if is_absent(&e) => {}
                Err(e) if first_err.is_none() => first_err = Some(e),
                Err(_) => {}
            }
        }
        let list =
            |url: &str| self.remote(&[args(["list", "--xml", "--"]), vec![url_target(url)]].concat(), Some(cancel));
        for loc in &resolved.locations {
            match list(&loc.url) {
                Ok(out) => {
                    for (_, entries) in xml::lists(&out)? {
                        for entry in entries.iter().filter(|e| e.kind == "dir") {
                            lines.push(make_line(
                                format!("{}/{}", loc.label, entry.name),
                                entry.revision,
                                entry.time_ms,
                            ));
                        }
                    }
                }
                Err(e) if is_absent(&e) => {}
                Err(e) if first_err.is_none() => first_err = Some(e),
                Err(_) => {}
            }
        }
        if lines.is_empty()
            && let Some(err) = first_err
        {
            return Err(err);
        }
        *self.lines_cache.lock() = Some((std::time::Instant::now(), resolved.cache_key, lines.clone()));
        Ok(lines)
    }

    /// The URL of line `line` (`trunk`, `branches/x`, or `<container>/x`) for this working copy:
    /// the same subfolder when it is one.
    pub fn line_url(&self, line: &str) -> IdeResult<String> {
        let repository = self.current_repository();
        let resolved = self
            .resolve_layout(&repository, None)
            .ok_or_else(|| IdeError::invalid("the working copy is not in a trunk / branches / tags layout"))?;
        let base = resolved.line_base_url(line)?;
        Ok(format!("{base}{}", resolved.rest_encoded))
    }

    /// `svn switch` to line `line` (`trunk`, `branches/x`, `tags/x`).
    pub fn switch_line(&self, line: &str, cancel: &CancellationToken) -> IdeResult<u64> {
        let url = self.line_url(line)?;
        self.switch(&url, None, cancel)
    }

    /// Create Branch or Tag: a server-side `svn copy` of the working copy's line at
    /// its newest revision to `line` (`branches/x`, `tags/x`, or `<container>/x`); returns the new revision.
    pub fn create_line(&self, line: &str, message: &str, cancel: &CancellationToken) -> IdeResult<u64> {
        // A new line: the list is read again next time.
        *self.lines_cache.lock() = None;
        let repository = self.current_repository();
        let resolved = self
            .resolve_layout(&repository, None)
            .ok_or_else(|| IdeError::invalid("the working copy is not in a trunk / branches / tags layout"))?;
        let current_line = resolved
            .current_line
            .as_deref()
            .ok_or_else(|| IdeError::invalid("the working copy is not in trunk or a configured branch/tag location"))?;
        // `.` and `..` would name another folder; `trunk` or the current line cannot be created again.
        if line == "trunk" || line == current_line || line.split('/').any(|s| matches!(s, "" | "." | "..")) {
            return Err(IdeError::invalid(format!("{line} is not a new branch or tag")));
        }
        let source = resolved.line_base_url(current_line)?;
        let to = resolved.line_base_url(line)?;
        // `svn copy` into a folder that exists copies into it (`branches/x/trunk`) and succeeds.
        let exists = self.remote(&[args(["info", "--xml", "--"]), vec![url_target(&to)]].concat(), Some(cancel));
        match exists {
            Ok(_) => return Err(IdeError::invalid(format!("{line} already exists"))),
            Err(e) if is_absent(&e) => {}
            Err(e) => return Err(e),
        }
        let mut text = tempfile::NamedTempFile::new()?;
        text.write_all(message.as_bytes())?;
        text.flush()?;
        let mut argv = args(["copy", "--parents", "--encoding", "UTF-8", "-F"]);
        argv.push(text.path().into());
        argv.extend(["--".into(), format!("{source}@HEAD").into(), url_target(&to)]);
        let out = String::from_utf8_lossy(&self.remote(&argv, Some(cancel))?).into_owned();
        committed_revision(&out).ok_or_else(|| IdeError::internal(format!("unexpected `svn copy` output: {out}")))
    }

    /// Resolves trunk and branch/tag folders from explicit configuration or shared per-root layout
    /// and lists their subdirectories (`svn list --xml`).
    pub fn branch_layout(
        &self,
        configured: Option<(&str, &[String])>,
        cancel: &CancellationToken,
    ) -> IdeResult<BranchLayout> {
        let repo = self.current_repository();
        let (trunk_url, locations) = match self.resolve_layout(&repo, configured) {
            Some(resolved) => (resolved.trunk_url, resolved.locations),
            None => {
                let root_url = normalize_key(&repo.root_url);
                let all_locs = vec![format!("{root_url}/branches"), format!("{root_url}/tags")];
                let locations = all_locs
                    .iter()
                    .map(|loc| BranchLocationEntry {
                        label: container_label(loc, &repo.root_url, &all_locs),
                        url: loc.clone(),
                        is_tag: loc.ends_with("/tags"),
                    })
                    .collect();
                (Some(format!("{root_url}/trunk")), locations)
            }
        };
        let branch_locations: Vec<String> = locations.iter().map(|l| l.url.clone()).collect();

        let mut branches = Vec::new();
        for loc in &locations {
            let Ok(out) =
                self.remote(&[args(["list", "--xml", "--"]), vec![url_target(&loc.url)]].concat(), Some(cancel))
            else {
                // Standard locations like `tags` may not exist yet in every repository.
                continue;
            };
            let kind = if loc.is_tag { "tag" } else { "branch" };
            for (_, entries) in xml::lists(&out)? {
                for entry in entries.into_iter().filter(|e| e.kind == "dir") {
                    branches.push(BranchEntry {
                        url: format!("{}/{}", loc.url, escape_path(&entry.name)),
                        name: entry.name,
                        kind: kind.into(),
                        revision: entry.revision,
                        time_ms: entry.time_ms,
                    });
                }
            }
        }

        Ok(BranchLayout {
            current_url: repo.url,
            repository_root: repo.root_url,
            trunk_url,
            branch_locations,
            branches,
        })
    }

    pub(super) fn resolve_wc_target(&self, local_path: Option<&Path>) -> IdeResult<PathBuf> {
        let Some(path) = local_path else {
            return Ok(self.root().to_path_buf());
        };
        let joined = if path.is_absolute() { path.to_path_buf() } else { self.root().join(path) };
        let resolved = dunce::canonicalize(&joined).unwrap_or_else(|_| crate::workspace::normalize(&joined));
        if !resolved.starts_with(self.root()) {
            return Err(IdeError::invalid("selected path is outside this Subversion working copy"));
        }
        Ok(resolved)
    }

    /// Summarized differences between the selected working-copy item (or the whole working copy)
    /// and its counterpart under `target_url`.
    pub fn compare_with_url(
        &self,
        target_url: &str,
        local_path: Option<&Path>,
        cancel: &CancellationToken,
    ) -> IdeResult<Vec<BranchCompareEntry>> {
        let target_url = validate_url(target_url)?;
        let target_base = normalize_key(target_url);
        let selected = self.resolve_wc_target(local_path)?;
        let rel_selected = self.rel(&selected);
        let counterpart_url = if rel_selected.is_empty() {
            target_base.clone()
        } else {
            format!("{target_base}/{}", escape_path(&rel_selected))
        };
        let out = self.remote(
            &[
                args(["diff", "--summarize", "--xml"]),
                vec![format!("--old={}", url_target(&counterpart_url).to_string_lossy()).into()],
                vec![format!("--new={}", target(&selected).to_string_lossy()).into()],
            ]
            .concat(),
            Some(cancel),
        )?;
        let wc_root_slash = normalize_key(&self.root().to_string_lossy());
        let selected_slash = normalize_key(&selected.to_string_lossy());
        let prefix_target = format!("{target_base}/");
        let prefix_counterpart = format!("{}/", normalize_key(&counterpart_url));
        let prefix_wc = format!("{wc_root_slash}/");
        let prefix_selected = format!("{selected_slash}/");
        let mut entries: Vec<BranchCompareEntry> = xml::summarize(&out)?
            .into_iter()
            .filter(|s| s.item != "none" || s.props != "none")
            .map(|s| {
                let raw = normalize_key(&s.path);
                let rel = if raw == counterpart_url || raw == selected_slash {
                    if rel_selected.is_empty() { raw } else { rel_selected.clone() }
                } else if let Some(rest) = raw.strip_prefix(&prefix_target) {
                    unescape_url(rest)
                } else if let Some(rest) = raw.strip_prefix(&prefix_counterpart) {
                    let sub = unescape_url(rest);
                    if rel_selected.is_empty() { sub } else { format!("{rel_selected}/{sub}") }
                } else if let Some(rest) = raw.strip_prefix(&prefix_wc) {
                    rest.to_owned()
                } else if let Some(rest) = raw.strip_prefix(&prefix_selected) {
                    if rel_selected.is_empty() { rest.to_owned() } else { format!("{rel_selected}/{rest}") }
                } else {
                    let clean = raw.trim_start_matches('/');
                    if !rel_selected.is_empty()
                        && clean != rel_selected
                        && !clean.starts_with(&format!("{rel_selected}/"))
                        && !clean.contains("://")
                    {
                        format!("{rel_selected}/{clean}")
                    } else {
                        clean.to_owned()
                    }
                };
                BranchCompareEntry {
                    path: rel.trim_start_matches('/').to_owned(),
                    item: s.item,
                    props: s.props,
                    kind: s.kind,
                }
            })
            .filter(|s| !s.path.is_empty())
            .collect();
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(entries)
    }

    /// Switches the working copy (or `target_path` subtree inside it) to an arbitrary repository `url`
    /// with optional revision, sticky depth, and `--ignore-ancestry`.
    pub fn switch_with_options(
        &self,
        url: &str,
        revision: Option<&str>,
        depth: Option<Depth>,
        ignore_ancestry: bool,
        cancel: &CancellationToken,
    ) -> IdeResult<Option<u64>> {
        self.switch_path_with_options(None, url, revision, depth, ignore_ancestry, cancel)
    }

    /// Switches `target_path` inside the working copy (or `self.root()` when `None`) to `url`.
    pub fn switch_path_with_options(
        &self,
        target_path: Option<&Path>,
        url: &str,
        revision: Option<&str>,
        depth: Option<Depth>,
        ignore_ancestry: bool,
        cancel: &CancellationToken,
    ) -> IdeResult<Option<u64>> {
        let url = validate_url(url)?;
        let rev = validate_revision(revision)?;
        let wc_target = self.resolve_wc_target(target_path)?;
        let mut argv = args(["switch", "--accept", "postpone", "-r", rev]);
        if let Some(d) = depth {
            argv.extend(args(["--set-depth", d.arg()]));
        }
        if ignore_ancestry {
            argv.push("--ignore-ancestry".into());
        }
        argv.push("--".into());
        argv.push(url_target(url));
        // `switch` takes its working-copy path as written: no peg revision.
        argv.push(wc_target.as_os_str().to_owned());
        let out = String::from_utf8_lossy(&self.remote(&argv, Some(cancel))?).into_owned();
        self.refresh()?;
        Ok(reached_revision(&out))
    }
}

/// One discovered branch or tag folder returned inside [`BranchLayout`].
#[derive(Clone, Debug, PartialEq)]
pub struct BranchEntry {
    pub name: String,
    pub url: String,
    pub kind: String,
    pub revision: Option<u64>,
    pub time_ms: f64,
}

/// Repository trunk and branch/tag layout returned by [`WorkingCopy::branch_layout`].
#[derive(Clone, Debug, PartialEq)]
pub struct BranchLayout {
    pub current_url: String,
    pub repository_root: String,
    pub trunk_url: Option<String>,
    pub branch_locations: Vec<String>,
    pub branches: Vec<BranchEntry>,
}

/// One summarized entry returned by [`WorkingCopy::compare_with_url`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchCompareEntry {
    pub path: String,
    pub item: String,
    pub props: String,
    pub kind: String,
}

/// How long a listing of the lines of development is used again.
const LINES_FRESH: std::time::Duration = std::time::Duration::from_secs(60);

struct BranchLocationEntry {
    label: String,
    url: String,
    is_tag: bool,
}

struct ResolvedBranchLayout {
    cache_key: String,
    trunk_url: Option<String>,
    locations: Vec<BranchLocationEntry>,
    current_line: Option<String>,
    rest_encoded: String,
}

impl ResolvedBranchLayout {
    fn line_base_url(&self, line: &str) -> IdeResult<String> {
        if line == "trunk" {
            return self.trunk_url.clone().ok_or_else(|| IdeError::invalid("no Subversion trunk URL is configured"));
        }
        for loc in &self.locations {
            let prefix = format!("{}/", loc.label);
            if let Some(name) = line.strip_prefix(&prefix)
                && !name.trim().is_empty()
            {
                return Ok(format!("{}/{}", loc.url, escape_path(name)));
            }
        }
        Err(IdeError::invalid(format!("{line} is not trunk or a configured branch/tag location")))
    }
}

pub(super) fn normalize_key(s: &str) -> String {
    let s = s.trim().replace('\\', "/");
    let min = if s.starts_with("file:///") {
        8
    } else if let Some(pos) = s.find("://") {
        pos + 3
    } else if s.starts_with('/') {
        1
    } else {
        0
    };
    let mut end = s.len();
    while end > min && s.as_bytes()[end - 1] == b'/' {
        end -= 1;
    }
    s[..end].to_owned()
}

fn container_label(loc: &str, root_url: &str, all_locs: &[String]) -> String {
    let norm_loc = normalize_key(loc);
    let norm_root = normalize_key(root_url);
    let last = norm_loc.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or("branches");
    let duplicates = all_locs.iter().filter(|other| normalize_key(other).rsplit('/').next() == Some(last)).count();
    if duplicates <= 1 {
        return last.to_owned();
    }
    norm_loc
        .strip_prefix(&norm_root)
        .map(|s| s.trim_start_matches('/').to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| last.to_owned())
}
