//! Merging revisions and taking them back.

use super::Depth;
use crate::cli::{args, url_target};
use crate::workspace::{Layout, WorkingCopy};
use crate::xml;
use ide_core::{CancellationToken, IdeError, IdeResult};
use std::path::Path;

/// Eligible source revision returned by `svn mergeinfo --show-revs eligible`.
#[derive(Clone, Debug, PartialEq)]
pub struct EligibleRevision {
    pub revision: u64,
    pub author: String,
    pub time_ms: f64,
    pub message: String,
}

/// Paginated response from [`WorkingCopy::eligible_revisions`].
#[derive(Clone, Debug, PartialEq)]
pub struct EligibleRevisionsPage {
    pub items: Vec<EligibleRevision>,
    pub has_more: bool,
    pub total: u32,
}

/// Options for Subversion Merge (`svn merge`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MergeOptions {
    pub source_url: String,
    pub revisions: Option<String>,
    pub reintegrate: bool,
    pub dry_run: bool,
    pub record_only: bool,
    pub ignore_ancestry: bool,
    pub force: bool,
    /// `None` (default), `"change"` (`-x -b`), `"all"` (`-x -w`), or `"eol"` (`-x --ignore-eol-style`).
    pub ignore_whitespace: Option<String>,
    /// Explicit merge depth (`--depth`), or `None` for SVN's default working copy depth.
    pub depth: Option<Depth>,
}

/// Summary counts and streamed output from `svn merge`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MergeResult {
    pub updated: u32,
    pub added: u32,
    pub deleted: u32,
    pub conflicted: u32,
    pub output: Vec<String>,
}

/// Valid Subversion source URL (`scheme://...` or repository-relative `^/...`).
pub(super) fn validate_merge_source(url: &str) -> IdeResult<&str> {
    let trimmed = url.trim();
    if trimmed.is_empty() || !(trimmed.contains("://") || trimmed.starts_with("^/")) {
        return Err(IdeError::invalid("Select or enter a valid Subversion URL"));
    }
    Ok(trimmed)
}

/// Parses comma-separated revisions or ranges (`100:120`, `100-120`, `105,108`) into `-r`/`-c` args.
pub(super) fn merge_revision_args(raw: &str) -> IdeResult<Vec<String>> {
    let mut out = Vec::new();
    for part in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let normalized = part.strip_prefix("-c").unwrap_or(part).trim();
        let range_norm = normalized.replace('-', ":");
        if let Some((a, b)) = range_norm.split_once(':') {
            let a_num: u64 = a
                .trim()
                .trim_start_matches(['r', 'R'])
                .parse()
                .map_err(|_| IdeError::invalid(format!("invalid revision: {part}")))?;
            let b_num: u64 = b
                .trim()
                .trim_start_matches(['r', 'R'])
                .parse()
                .map_err(|_| IdeError::invalid(format!("invalid revision: {part}")))?;
            out.push("-r".to_owned());
            out.push(format!("{a_num}:{b_num}"));
        } else {
            let n: u64 = normalized
                .trim_start_matches(['r', 'R'])
                .parse()
                .map_err(|_| IdeError::invalid(format!("invalid revision: {part}")))?;
            out.push("-c".to_owned());
            out.push(n.to_string());
        }
    }
    if out.is_empty() {
        return Err(IdeError::invalid("Select at least one revision or enter a revision range"));
    }
    Ok(out)
}

/// Strict 5-column parser for `svn update` / `svn merge` output lines, ignoring headers/summaries.
pub(super) fn parse_svn_action_line(line: &str) -> Option<(u8, u8, u8)> {
    let bytes = line.as_bytes();
    if bytes.len() <= 5 || bytes[4] != b' ' {
        return None;
    }
    let valid_col0 = matches!(bytes[0], b' ' | b'U' | b'A' | b'D' | b'G' | b'C' | b'E' | b'R');
    let valid_col1 = matches!(bytes[1], b' ' | b'U' | b'C' | b'G' | b'M');
    let valid_col2 = matches!(bytes[2], b' ' | b'B');
    let valid_col3 = matches!(bytes[3], b' ' | b'C');
    let any_status = bytes[0] != b' ' || bytes[1] != b' ' || bytes[2] != b' ' || bytes[3] != b' ';
    if valid_col0 && valid_col1 && valid_col2 && valid_col3 && any_status && !line[5..].trim().is_empty() {
        Some((bytes[0], bytes[1], bytes[3]))
    } else {
        None
    }
}

pub(super) fn parse_merge_output(lines: Vec<String>) -> MergeResult {
    let mut res = MergeResult { output: lines, ..MergeResult::default() };
    for line in &res.output {
        if let Some((col0, col1, col3)) = parse_svn_action_line(line) {
            if col0 == b'C' || col1 == b'C' || col3 == b'C' {
                res.conflicted += 1;
                continue;
            }
            match if col0 != b' ' { col0 } else { col1 } {
                b'U' | b'G' | b'R' => res.updated += 1,
                b'A' => res.added += 1,
                b'D' => res.deleted += 1,
                _ => {}
            }
        }
    }
    res
}

impl WorkingCopy {
    /// `svn merge` of `source` (a URL, `^/branches/x`) into the working copy:
    /// every eligible revision, or `revisions` (`-c` syntax: `5`, `5,7`, `3-9`).
    /// Conflicts are left for [`resolve`](Self::resolve); nothing is committed.
    pub fn merge(&self, source: &str, revisions: Option<&str>, cancel: &CancellationToken) -> IdeResult<()> {
        let mut argv = args(["merge", "--accept", "postpone"]);
        if let Some(revisions) = revisions {
            argv.extend(args(["-c", revisions]));
        }
        argv.push("--".into());
        argv.push(url_target(source));
        argv.push(self.root().into());
        self.remote(&argv, Some(cancel)).map(|_| ())
    }

    /// Eligible unmerged revisions from `source_url` (`svn mergeinfo --show-revs eligible`),
    /// newest first, paginated in chunks of up to 200 entries.
    pub fn eligible_revisions(
        &self,
        source_url: &str,
        limit: usize,
        before_revision: Option<u64>,
        cancel: &CancellationToken,
    ) -> IdeResult<EligibleRevisionsPage> {
        let source_url = validate_merge_source(source_url)?;
        let mut argv = args(["mergeinfo", "--show-revs", "eligible"]);
        argv.push("--".into());
        argv.push(url_target(source_url));
        argv.push(self.root().into());
        let out = self.remote(&argv, Some(cancel))?;
        let mut revs: Vec<u64> = String::from_utf8_lossy(&out)
            .lines()
            .filter_map(|line| line.trim().trim_start_matches(['r', 'R']).parse::<u64>().ok())
            .filter(|&r| r > 0)
            .collect();
        revs.sort_unstable_by(|a, b| b.cmp(a));
        revs.dedup();
        let total = u32::try_from(revs.len()).unwrap_or(u32::MAX);
        let filtered: Vec<u64> = match before_revision {
            Some(before) => revs.into_iter().filter(|&r| r < before).collect(),
            None => revs,
        };
        let take_n = limit.clamp(1, 200);
        let has_more = filtered.len() > take_n;
        let page_revs: Vec<u64> = filtered.into_iter().take(take_n).collect();
        let (Some(max_rev), Some(min_rev)) = (page_revs.first(), page_revs.last()) else {
            return Ok(EligibleRevisionsPage { items: Vec::new(), has_more: false, total });
        };
        let wanted: std::collections::HashSet<u64> = page_revs.iter().copied().collect();
        let range = format!("{max_rev}:{min_rev}");
        let mut log_argv = args(["log", "--xml", "-r", &range, "--"]);
        log_argv.push(url_target(source_url));
        let log_out = self.remote(&log_argv, Some(cancel))?;
        let mut by_rev: std::collections::HashMap<u64, xml::LogEntry> =
            xml::log(&log_out)?.into_iter().filter(|e| wanted.contains(&e.revision)).map(|e| (e.revision, e)).collect();
        let items = page_revs
            .into_iter()
            .map(|rev| match by_rev.remove(&rev) {
                Some(entry) => EligibleRevision {
                    revision: rev,
                    author: entry.author,
                    time_ms: entry.time_ms,
                    message: entry.message,
                },
                None => EligibleRevision { revision: rev, author: String::new(), time_ms: 0.0, message: String::new() },
            })
            .collect();
        Ok(EligibleRevisionsPage { items, has_more, total })
    }

    /// Merges `opts.source_url` into the working copy with full IDEA Merge dialog options.
    pub fn merge_with_options(
        &self,
        opts: &MergeOptions,
        cancel: &CancellationToken,
        on_line: &dyn Fn(String),
    ) -> IdeResult<MergeResult> {
        let source_url = validate_merge_source(&opts.source_url)?;
        let mut argv = args(["merge", "--accept", "postpone"]);
        if let Some(depth) = opts.depth {
            argv.extend(args(["--depth", depth.arg()]));
        }
        if opts.dry_run {
            argv.push("--dry-run".into());
        }
        if opts.reintegrate {
            argv.push("--reintegrate".into());
        }
        if opts.record_only {
            argv.push("--record-only".into());
        }
        if opts.ignore_ancestry {
            argv.push("--ignore-ancestry".into());
        }
        if opts.force {
            argv.push("--force".into());
        }
        if let Some(ws) = opts.ignore_whitespace.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            match ws {
                "all" => argv.extend(args(["-x", "-w"])),
                "change" => argv.extend(args(["-x", "-b"])),
                "eol" => argv.extend(args(["-x", "--ignore-eol-style"])),
                other => return Err(IdeError::invalid(format!("unsupported whitespace mode: {other}"))),
            }
        }
        if let Some(revs) = opts.revisions.as_deref().map(str::trim).filter(|r| !r.is_empty()) {
            argv.extend(args(merge_revision_args(revs)?));
        }
        argv.push("--".into());
        argv.push(url_target(source_url));
        argv.push(self.root().into());
        let collected = parking_lot::Mutex::new(Vec::new());
        let tee = |line: String| {
            on_line(line.clone());
            collected.lock().push(line);
        };
        self.remote_streaming(&argv, Some(cancel), &tee)?;
        if !opts.dry_run {
            let _ = self.refresh();
        }
        Ok(parse_merge_output(collected.into_inner()))
    }

    /// Reverse-merges a single revision (`svn merge -c -REV`) from the working copy's own URL.
    pub fn revert_revision(
        &self,
        revision: u64,
        cancel: &CancellationToken,
        on_line: &dyn Fn(String),
    ) -> IdeResult<MergeResult> {
        if revision == 0 {
            return Err(IdeError::invalid("revision must be positive"));
        }
        let repo_url = self.current_repository().url;
        let change = format!("-{revision}");
        let mut argv = args(["merge", "--accept", "postpone", "-c", &change]);
        argv.push("--".into());
        argv.push(url_target(&repo_url));
        argv.push(self.root().into());
        let collected = parking_lot::Mutex::new(Vec::new());
        let tee = |line: String| {
            on_line(line.clone());
            collected.lock().push(line);
        };
        self.remote_streaming(&argv, Some(cancel), &tee)?;
        let _ = self.refresh();
        Ok(parse_merge_output(collected.into_inner()))
    }

    /// The merge editor's versions of conflicted `path`, from the files svn
    /// left and names in `svn info`: base (`.rOLD`, a merge's left side), yours
    /// (`.mine`, `.working`) and theirs (`.rNEW`, a merge's right side), and the
    /// working file with svn's conflict markers as the merge to start from.
    pub fn merge_versions(&self, path: &Path, encoding: ide_vcs::TextEncoding) -> IdeResult<ide_vcs::MergeVersions> {
        let conflict = self
            .conflicts_of(path)?
            .into_iter()
            .find(|c| c.kind == "text")
            .ok_or_else(|| IdeError::invalid(format!("{} has no text conflict", path.display())))?;
        let read = |file: &Option<String>| file.as_ref().and_then(|f| std::fs::read(self.abs(f)).ok());
        let blobs = [
            read(&conflict.base_file),
            read(&conflict.mine_file),
            read(&conflict.theirs_file),
            std::fs::read(path).ok(),
        ];
        // "Server version r5" after an update; "Merged from branches/x@6" after a merge.
        let incoming = conflict.right.as_ref();
        let sides = ide_vcs::MergeSides {
            operation: Some(conflict.operation.clone()),
            reversed: false,
            branch: ide_vcs::Backend::head_label(self),
            commit: incoming.and_then(|v| v.revision).map(|r| format!("r{r}")),
            other_branch: incoming
                .filter(|_| conflict.operation == "merge")
                .and_then(|v| Layout::of(&v.path))
                .map(|layout| layout.line),
        };
        if blobs.iter().flatten().any(|b| b.contains(&0)) {
            return Ok(ide_vcs::MergeVersions {
                binary: true,
                base: None,
                ours: None,
                theirs: None,
                sides,
                merged: None,
            });
        }
        let [base, ours, theirs, merged] = blobs.map(|b| b.map(|b| crate::workspace::decode(&b, encoding)));
        Ok(ide_vcs::MergeVersions { binary: false, base, ours, theirs, sides, merged })
    }
}
