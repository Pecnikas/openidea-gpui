//! The commits a query selects.

use crate::api::Repo;
use crate::log::history::decorations::decorations;
use crate::model::history::{LogOrder, LogQuery};
use crate::repo::{gx, resolve};
use gix::ObjectId;

use ide_core::{CancellationToken, IdeError, IdeResult};
use std::collections::{HashMap, HashSet};

/// Log "Text or hash" filter: the message (substring or regex), or a hash prefix.
pub(super) enum TextFilter {
    /// Commits `git log --grep` selected, or whose id starts with `hash`.
    Selected {
        ids: HashSet<ObjectId>,
        hash: Option<String>,
    },
    /// Case-insensitive non-ASCII text: git folds case only for ASCII under the C locale.
    Folded(String),
    Regex(regex_lite::Regex),
}

impl TextFilter {
    pub(super) fn new(
        r: &Repo,
        scopes: &[String],
        q: &LogQuery,
        text: &str,
        cancel: &CancellationToken,
    ) -> IdeResult<Option<Self>> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(None);
        }
        if q.text_regex {
            let re = regex_lite::RegexBuilder::new(text)
                .case_insensitive(!q.text_match_case)
                .multi_line(true)
                .build()
                .map_err(|e| IdeError::invalid(format!("invalid regular expression: {e}")))?;
            return Ok(Some(Self::Regex(re)));
        }
        if !q.text_match_case && !text.is_ascii() {
            return Ok(Some(Self::Folded(text.to_lowercase())));
        }
        let mut filter = vec!["--fixed-strings".to_string(), format!("--grep={text}")];
        if !q.text_match_case {
            filter.push("--regexp-ignore-case".into());
        }
        let ids = git_select(r, scopes, &filter, &[], q.first_parent, cancel)?;
        let hash = (text.len() >= 4 && text.bytes().all(|b| b.is_ascii_hexdigit())).then(|| text.to_ascii_lowercase());
        Ok(Some(Self::Selected { ids, hash }))
    }

    pub(super) fn matches(
        &self,
        repo: &gix::Repository,
        index: &mut crate::log::log_index::LogIndex,
        id: ObjectId,
    ) -> IdeResult<bool> {
        Ok(match self {
            Self::Regex(re) => re.is_match(&index.message(repo, id)?),
            Self::Folded(needle) => index.message(repo, id)?.to_lowercase().contains(needle.as_str()),
            Self::Selected { ids, hash } => {
                ids.contains(&id) || hash.as_ref().is_some_and(|h| id.to_string().starts_with(h.as_str()))
            }
        })
    }
}

/// Commits git selects from each scope with `filter`. Path limiting uses git's history
/// simplification and, when the repository has them, changed-path Bloom filters.
pub(super) fn git_select(
    r: &Repo,
    scopes: &[String],
    filter: &[String],
    paths: &[String],
    first_parent: bool,
    cancel: &CancellationToken,
) -> IdeResult<HashSet<ObjectId>> {
    let mut ids = HashSet::new();
    for scope in scopes {
        let mut args =
            vec!["log".to_string(), "--format=%H".into(), "--no-show-signature".into(), "--no-follow".into()];
        if first_parent {
            args.push("--first-parent".into());
        }
        args.extend(filter.iter().cloned());
        let revs: Vec<String> = scope.split_whitespace().map(str::to_string).collect();
        let stdin = revision_args(&mut args, &revs, &[], Some(paths));
        let output = run_log(r, args, stdin.as_deref(), cancel)?;
        for line in output.stdout_str().lines() {
            ids.insert(ObjectId::from_hex(line.as_bytes()).map_err(gx)?);
        }
    }
    Ok(ids)
}

/// Keep revision walks below a conservative argv budget on every platform. Exclusions
/// always use stdin; large walks move revisions and literal pathspecs there together.
pub(super) fn revision_args(
    args: &mut Vec<String>,
    revs: &[String],
    excluded: &[String],
    paths: Option<&[String]>,
) -> Option<String> {
    let long = revs.iter().chain(excluded).map(|rev| rev.len() + 12).sum::<usize>()
        + paths.into_iter().flatten().map(|path| path.len() + 12).sum::<usize>()
        > 8 * 1024;
    let stdin = if long {
        let mut text = revs.iter().chain(excluded).map(|rev| format!("{rev}\n")).collect::<String>();
        if let Some(paths) = paths {
            text.push_str("--\n");
            for path in paths {
                text.push_str(&format!(":(literal){path}\n"));
            }
        }
        Some(text)
    } else {
        (!excluded.is_empty()).then(|| excluded.join("\n") + "\n")
    };
    if stdin.is_some() {
        args.push("--stdin".into());
    }
    args.push("--end-of-options".into());
    if !long {
        args.extend(revs.iter().cloned());
        if let Some(paths) = paths {
            args.push("--".into());
            args.extend(paths.iter().map(|path| format!(":(literal){path}")));
        }
    }
    stdin
}

pub(super) fn run_log(
    r: &Repo,
    args: Vec<String>,
    stdin: Option<&str>,
    cancel: &CancellationToken,
) -> IdeResult<crate::cli::Output> {
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    match stdin {
        Some(text) => crate::cli::run_cancellable_stdin(r.root(), &argv, text.as_bytes(), cancel),
        None => crate::cli::run_cancellable(r.root(), &argv, cancel),
    }
}

/// The commits of a file's history and the path it had in each. The commits that changed
/// the path, merges included (`--full-history --simplify-merges`); where it appears, a
/// rename from any parent continues the history under the old path from that parent.
/// Unlike `--follow`, this sees renames done in merges and history merged in from other
/// branches.
pub(super) fn file_history(
    r: &Repo,
    scopes: &[String],
    rel: &str,
    first_parent: bool,
    cancel: &CancellationToken,
) -> IdeResult<(HashSet<ObjectId>, HashMap<ObjectId, String>)> {
    let mut ids = HashSet::new();
    let mut paths = HashMap::new();
    let mut starts: std::collections::VecDeque<(Vec<String>, String)> =
        scopes.iter().map(|s| (s.split_whitespace().map(str::to_string).collect(), rel.to_string())).collect();
    let mut started = HashSet::new();
    while let Some((revs, path)) = starts.pop_front() {
        if !started.insert((revs.clone(), path.clone())) {
            continue;
        }
        let mut opts: Vec<String> =
            ["log", "--format=%x00%H", "--name-status", "-z", "--full-history", "--simplify-merges", "--no-follow"]
                .map(String::from)
                .into();
        if first_parent {
            opts.push("--first-parent".into());
        }
        let run = |excluded: &[String]| -> IdeResult<Vec<(ObjectId, Option<char>)>> {
            let mut args = opts.clone();
            let stdin = revision_args(&mut args, &revs, excluded, Some(std::slice::from_ref(&path)));
            Ok(parse_name_status_log(&run_log(r, args, stdin.as_deref(), cancel)?.stdout_str()))
        };
        let records = run(&[])?;
        // Where the file appears its history ends: what is behind that is another file of
        // the same name (a rename continues the history below). The commits of the history
        // are those not behind a creation; the statuses come from the full listing (with
        // its parents excluded a merge shows no changes).
        let created: Vec<ObjectId> = records.iter().filter(|(_, s)| *s == Some('A')).map(|(id, _)| *id).collect();
        let kept: Option<HashSet<ObjectId>> = if created.is_empty() {
            None
        } else {
            let excluded: Vec<String> = created.iter().map(|id| format!("^{id}^@")).collect();
            Some(run(&excluded)?.into_iter().map(|(id, _)| id).collect())
        };
        let mut created = Vec::new();
        for (id, first_status) in records {
            if kept.as_ref().is_some_and(|k| !k.contains(&id)) || !ids.insert(id) {
                continue;
            }
            paths.insert(id, path.clone());
            if first_status == Some('A') {
                created.push(id);
            }
        }
        for commit in created {
            let line = crate::cli::run_cancellable(
                r.root(),
                &["rev-list", "--parents", "-n", "1", "--end-of-options", &commit.to_string()],
                cancel,
            )?
            .stdout_str();
            let parents: Vec<&str> =
                line.split_whitespace().skip(1).take(if first_parent { 1 } else { usize::MAX }).collect();
            for parent in parents {
                if let Some(old) = renamed_from(r, parent, &commit.to_string(), &path, cancel)? {
                    starts.push_back((vec![parent.to_string()], old));
                }
            }
        }
    }
    Ok((ids, paths))
}

/// `git log --format=%x00%H --name-status -z`: each commit with the status letter of its
/// first change (none for a merge listed without changes).
fn parse_name_status_log(text: &str) -> Vec<(ObjectId, Option<char>)> {
    let mut out: Vec<(ObjectId, Option<char>)> = Vec::new();
    let mut tokens = text.split('\0');
    while let Some(token) = tokens.next() {
        let token = token.trim_start_matches('\n');
        if let Ok(id) = ObjectId::from_hex(token.as_bytes()) {
            out.push((id, None));
            continue;
        }
        let Some(status) = token.chars().next().filter(|c| c.is_ascii_uppercase()) else { continue };
        if !token[1..].bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let paths = if matches!(status, 'R' | 'C') { 2 } else { 1 };
        for _ in 0..paths {
            tokens.next();
        }
        if let Some(last) = out.last_mut() {
            last.1.get_or_insert(status);
        }
    }
    out
}

/// The path `path` had in `parent` when `commit` renamed it.
fn renamed_from(
    r: &Repo,
    parent: &str,
    commit: &str,
    path: &str,
    cancel: &CancellationToken,
) -> IdeResult<Option<String>> {
    let args = ["diff", "-M", "--name-status", "-z", "--diff-filter=R", "--no-ext-diff", parent, commit, "--"];
    let text = crate::cli::run_cancellable(r.root(), &args, cancel)?.stdout_str();
    let mut tokens = text.split('\0');
    while let Some(status) = tokens.next() {
        if !status.starts_with('R') {
            continue;
        }
        let (Some(old), Some(new)) = (tokens.next(), tokens.next()) else { break };
        if new == path {
            return Ok(Some(old.to_string()));
        }
    }
    Ok(None)
}

/// The log index, locked only around reads and writes: Git runs without it, so commit
/// details and one-commit queries need not wait for a long history walk.
pub(super) fn lock(
    index: &std::sync::Mutex<crate::log::log_index::LogIndex>,
) -> std::sync::MutexGuard<'_, crate::log::log_index::LogIndex> {
    index.lock().unwrap_or_else(|p| p.into_inner())
}

/// Commit ids of a revision range (`A..B`, `A...B`, `^A B`…), topologically ordered, via
/// `git rev-list` so every rev syntax git understands (`@{u}`, `HEAD~3`) works.
pub(super) fn range_ids(
    r: &Repo,
    range: &str,
    order: LogOrder,
    first_parent: bool,
    cancel: &CancellationToken,
) -> IdeResult<Vec<ObjectId>> {
    let mut args: Vec<String> =
        ["rev-list", if order == LogOrder::Date { "--date-order" } else { "--topo-order" }].map(String::from).into();
    if first_parent {
        args.push("--first-parent".into());
    }
    let mut revs = Vec::new();
    for part in range.split_whitespace() {
        if part.starts_with('-') {
            return Err(ide_core::IdeError::invalid(format!("invalid revision range '{range}'")));
        }
        revs.push(part.to_string());
    }
    let stdin = revision_args(&mut args, &revs, &[], None);
    let out = run_log(r, args, stdin.as_deref(), cancel)?;
    out.stdout_str()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| ObjectId::from_hex(l.trim().as_bytes()).map_err(gx))
        .collect()
}

/// Starting points of the walk: the given revisions, or HEAD + all branches. `HEAD` is `head`,
/// the one the query's decorations label.
pub(super) fn tips(repo: &gix::Repository, revs: &[&str], head: Option<ObjectId>) -> IdeResult<Vec<ObjectId>> {
    let mut tips = Vec::new();
    if !revs.is_empty() {
        let (refs, _) = decorations(repo)?;
        let branches: Vec<_> = refs
            .iter()
            .flat_map(|(id, names)| {
                names
                    .iter()
                    .filter(|name| *name != "HEAD" && !name.starts_with("tag: "))
                    .map(move |name| (name.as_str(), *id))
            })
            .collect();
        let mut excludes = Vec::new();
        let includes: Vec<_> = revs.iter().filter(|rev| !rev.starts_with('-')).collect();
        for rev in revs.iter().filter_map(|rev| rev.strip_prefix('-')) {
            let re = if branches.iter().any(|(name, _)| *name == rev) {
                None
            } else {
                Some(
                    regex_lite::Regex::new(&format!("^(?:{rev})$"))
                        .map_err(|e| IdeError::invalid(format!("invalid branch pattern: {e}")))?,
                )
            };
            excludes.push((rev, re));
        }
        if includes.is_empty() {
            for (name, id) in &branches {
                if !excludes.iter().any(|(exact, re)| name == exact || re.as_ref().is_some_and(|re| re.is_match(name)))
                    && !tips.contains(id)
                {
                    tips.push(*id);
                }
            }
        }
        for rev in includes {
            if excludes.iter().any(|(exact, re)| *rev == *exact || re.as_ref().is_some_and(|re| re.is_match(rev))) {
                continue;
            }
            if *rev == "HEAD" {
                let id = head.ok_or_else(|| IdeError::not_found("unknown revision HEAD: no commit is checked out"))?;
                if !tips.contains(&id) {
                    tips.push(id);
                }
                continue;
            }
            match resolve(repo, rev) {
                Ok(id) => {
                    let commit = repo.find_object(id).map_err(gx)?.peel_to_commit().map_err(gx)?;
                    if !tips.contains(&commit.id) {
                        tips.push(commit.id);
                    }
                }
                Err(error) => {
                    let re = regex_lite::Regex::new(&format!("^(?:{rev})$")).map_err(|_| error.clone())?;
                    let matches: Vec<_> = branches
                        .iter()
                        .filter(|(name, _)| {
                            re.is_match(name)
                                && !excludes
                                    .iter()
                                    .any(|(exact, re)| name == exact || re.as_ref().is_some_and(|re| re.is_match(name)))
                        })
                        .collect();
                    if matches.is_empty() && !rev.chars().any(|c| ".*+?[]()|^$".contains(c)) {
                        return Err(error);
                    }
                    for (_, id) in matches {
                        if !tips.contains(id) {
                            tips.push(*id);
                        }
                    }
                }
            }
        }
        return Ok(tips);
    }
    tips.extend(head);
    let platform = repo.references().map_err(gx)?;
    for iter in
        [platform.local_branches().map_err(gx)?, platform.remote_branches().map_err(gx)?, platform.tags().map_err(gx)?]
    {
        for reference in iter {
            let Ok(mut reference) = reference else { continue };
            if let Ok(id) = reference.peel_to_id() {
                let id = id.detach();
                if !tips.contains(&id) && repo.find_commit(id).is_ok() {
                    tips.push(id);
                }
            }
        }
    }
    Ok(tips)
}
