//! Blame, with the revisions it ignores.

use super::check_rev;
use crate::api::Repo;
use crate::cli;
use crate::model::history::BlameLine;
use crate::repo::{gx, resolve};
use crate::worktree::text_encoding::{TextEncoding, decode, encode, has_bom};
use gix::bstr::{BStr, ByteSlice};
use ide_core::workflow_settings::{GitAnnotateMovement, GitAnnotateSettings};
use ide_core::{IdeError, IdeResult};
use std::path::{Path, PathBuf};

const UNCOMMITTED_AUTHOR: &str = "Not Committed Yet";

impl Repo {
    pub(crate) fn rel_paths(&self, paths: &[PathBuf]) -> IdeResult<Vec<String>> {
        let _scope = self.execution_scope();
        paths
            .iter()
            .map(|p| {
                let rel = self.rel_path(p)?;
                Ok(if rel.is_empty() { ".".to_string() } else { rel })
            })
            .collect()
    }

    pub(crate) fn has_head(&self) -> IdeResult<bool> {
        let _scope = self.execution_scope();
        let repo = self.gix()?;
        Ok(!repo.head().map_err(gx)?.is_unborn())
    }
}

/// Runs a path-taking git command with literal pathspecs, in as many invocations as
/// the platform's command-line limit needs (a large rollback would otherwise fail with
/// `os error 206` on Windows).
pub(super) fn run_paths(r: &Repo, args: &[&str], paths: &[String]) -> IdeResult<()> {
    let mut base: Vec<&str> = vec!["--literal-pathspecs"];
    base.extend_from_slice(args);
    base.push("--");
    cli::run_paths(r.root(), &base, paths).map(|_| ())
}

/// The annotate ignore list at the worktree root: git's conventional `blame.ignoreRevsFile`.
pub const BLAME_IGNORE_REVS_FILE: &str = ".git-blame-ignore-revs";

/// The file `blame.ignoreRevsFile` names, resolved from the worktree root as git does (it may not
/// exist). The value comes from the gitoxide config snapshot, which Restricted Mode still parses,
/// so resolving it starts no program.
fn configured_ignore_revs(r: &Repo) -> Option<PathBuf> {
    let repo = r.gix().ok()?;
    config_file(r, repo.config_snapshot().string("blame.ignoreRevsFile")?.as_ref())
}

/// The mailmaps Git reads for this worktree: `.mailmap` at its root and the file `mailmap.file`
/// names. Either may not exist.
pub(crate) fn mailmap_files(r: &Repo, repo: &gix::Repository) -> Vec<PathBuf> {
    let mut files = vec![r.root().join(".mailmap")];
    files.extend(repo.config_snapshot().string("mailmap.file").and_then(|file| config_file(r, file.as_ref())));
    files
}

/// The file a path-valued Git setting names, resolved as Git does: `~/` from the home directory,
/// a relative path from the worktree root.
fn config_file(r: &Repo, value: &BStr) -> Option<PathBuf> {
    let value = value.to_str_lossy();
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    // `~user/` stays literal: looking a user up (`getpwnam`) isn't thread-safe.
    if let Some(rest) = value.strip_prefix("~/") {
        // The home of the git child, whose environment may come from the project (direnv).
        let home = ide_core::process::host_var_os_in(r.root(), "HOME")
            .filter(|home| !home.is_empty())
            .map(PathBuf::from)
            .or_else(gix::path::env::home_dir);
        if let Some(home) = home {
            // Git appends the rest as text: `join` would let `/x` or `D:/x` replace the home.
            let mut path = home.into_os_string();
            path.push("/");
            path.push(rest);
            return Some(path.into());
        }
    }
    Some(r.root().join(value))
}

/// Arguments for the file `blame.ignoreRevsFile` names, which git does not accept as an
/// absent file: with a value configured but missing from disk, `--no-ignore-revs-file`
/// clears it so annotate still works.
fn ignore_revs_args(r: &Repo) -> Vec<String> {
    match configured_ignore_revs(r) {
        Some(path) if path.is_file() => vec!["--ignore-revs-file".to_string(), path.to_string_lossy().into_owned()],
        Some(_) => vec!["--no-ignore-revs-file".to_string()],
        None => Vec::new(),
    }
}

/// `existing` (an ignore list's text) with `commit` appended: lines keep their text and order, a
/// listed commit isn't repeated, and the result ends with a newline in the list's line ending.
pub(super) fn append_revision(existing: &str, commit: &str) -> String {
    let revision = commit.trim();
    let newline = if existing.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<&str> = existing.lines().collect();
    if !revision.is_empty() && !lines.iter().any(|line| line.trim() == revision) {
        lines.push(revision);
    }
    if lines.is_empty() { String::new() } else { lines.join(newline) + newline }
}

/// Adds `commit` to the list `blame.ignoreRevsFile` names; with none configured, to
/// `.git-blame-ignore-revs` at the worktree root, which the local config then names.
/// The ignore list is the repository's own file: a symlink or a path that leads out of the work tree is refused,
/// so the gutter action never appends to a file the user did not mean to change.
fn ensure_inside_repository(r: &Repo, path: &Path) -> IdeResult<()> {
    let refuse = || {
        Err(IdeError::invalid(format!("{} is outside the repository; add the commit to it by hand", path.display())))
    };
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        return refuse();
    }
    let root = r.root().canonicalize()?;
    // The file may not exist yet: its folder must.
    let parent = path.parent().map(|p| p.canonicalize()).transpose().ok().flatten();
    match parent {
        Some(dir) if dir.starts_with(&root) => Ok(()),
        Some(_) => refuse(),
        None if path.starts_with(r.root()) && !path.components().any(|c| c == std::path::Component::ParentDir) => {
            Ok(())
        }
        None => refuse(),
    }
}

pub(crate) fn ignore_blame_revision(r: &Repo, commit: &str) -> IdeResult<()> {
    let configured = configured_ignore_revs(r);
    let path = configured.clone().unwrap_or_else(|| r.root().join(BLAME_IGNORE_REVS_FILE));
    ensure_inside_repository(r, &path)?;
    let existing = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.into()),
    };
    let updated = append_revision(&existing, commit);
    if updated != existing {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, updated)?;
    }
    if configured.is_none() {
        cli::run(r.root(), &["config", "--local", "blame.ignoreRevsFile", BLAME_IGNORE_REVS_FILE], None)?;
    }
    r.blames.forget();
    Ok(())
}

/// Whether `changed` touches an input of a kept blame (see [`Repo::forget_blames_on_change`]).
pub(crate) fn blame_inputs_changed(r: &Repo, changed: &[PathBuf]) -> bool {
    let named = |p: &PathBuf| p.file_name().is_some_and(|n| n == ".mailmap" || n == ".gitattributes");
    if changed.iter().any(|p| named(p) || p.starts_with(&r.git_dir)) {
        return true;
    }
    let Ok(repo) = r.gix() else { return true };
    let mailmap = repo.config_snapshot().string("mailmap.file").and_then(|f| config_file(r, f.as_ref()));
    // Watchers report canonical paths; configured ones may hold `..` (a linked worktree's
    // `commondir`).
    let inputs = [r.git_dir.clone(), repo.common_dir().to_path_buf()]
        .into_iter()
        .chain(configured_ignore_revs(r))
        .chain(mailmap)
        .chain([r.root().join(BLAME_IGNORE_REVS_FILE)])
        .map(|p| dunce::canonicalize(&p).unwrap_or(p))
        .collect::<Vec<_>>();
    changed.iter().any(|p| inputs.iter().any(|input| p.starts_with(input)))
}

pub(crate) fn blame(
    r: &Repo,
    path: &Path,
    current_text: Option<&str>,
    revision: Option<&str>,
    encoding: TextEncoding,
    options: GitAnnotateSettings,
) -> IdeResult<Vec<BlameLine>> {
    let rel = r.rel_path(path)?;
    let revision = match revision {
        Some(rev) => check_rev(rev)?,
        None => "HEAD",
    };
    // A staged rename's history is under the name HEAD has; the lines stay this file's, so their
    // origin is reported against the path as given. So is a name Git spells otherwise (the index's
    // case on a case-insensitive disk, NFC for NFD): the origin then gives Git's spelling.
    let given = r.literal_rel_path(path)?;
    let committed = (revision == "HEAD").then(|| r.committed_path(&rel)).flatten();
    let history = committed.as_deref().unwrap_or(&rel);
    let history_path = committed.as_deref().map_or_else(|| path.to_path_buf(), |name| r.abs_path(name));
    let text = match current_text {
        Some(text) => text.to_owned(),
        None => decode(&std::fs::read(r.abs_path(&rel))?, encoding).into_owned(),
    };
    let mut args = cli::UTF8_LOG_OUTPUT.iter().map(|a| a.to_string()).collect::<Vec<_>>();
    args.extend(["--literal-pathspecs", "blame", "--porcelain"].map(String::from));
    if options.ignore_whitespace {
        args.push("-w".into());
    }
    match options.movement {
        GitAnnotateMovement::None => {}
        GitAnnotateMovement::WithinFile => args.push("-M".into()),
        GitAnnotateMovement::AcrossFiles => args.push("-C".into()),
    }
    if !crate::cli::execution::execution_allowed() {
        args.push("--no-textconv".into());
    }
    if encoding.has_ascii_conversion() {
        return converted_blame(r, &history_path, (history, &given, revision), &text, encoding, &args, options);
    }
    let line_count = text.split_inclusive('\n').count();
    let repo = r.gix()?;
    if crate::repo::blob_at(&repo, history, revision)?.is_none() {
        return Ok(uncommitted_lines(line_count));
    }
    // A clean filter, ident expansion or working-tree encoding can change even an untouched
    // line. In a trusted worktree, let Git translate the editor contents as it would on add.
    if crate::cli::execution::execution_allowed() {
        let index = repo.index_or_empty().map_err(gx)?;
        let mut attributes = repo
            .attributes_only(&index, gix::worktree::stack::state::attributes::Source::WorktreeThenIdMapping)
            .map_err(gx)?;
        let mut matches = attributes.selected_attribute_matches(["filter", "ident", "working-tree-encoding"]);
        attributes.at_path(history, None).map_err(gx)?.matching_attributes(&mut matches);
        if matches.iter_selected().any(|m| m.assignment.state.is_set()) {
            let disk = match std::fs::read(r.abs_path(&rel)) {
                Ok(bytes) => bytes,
                Err(_) if current_text.is_some() => Vec::new(),
                Err(error) => return Err(error.into()),
            };
            let disk_text = decode(&disk, encoding);
            let contents =
                if crate::worktree::diff::normalize_eol(&text) == crate::worktree::diff::normalize_eol(&disk_text) {
                    disk
                } else {
                    let eol = if disk_text.contains("\r\n") {
                        "\r\n"
                    } else if disk_text.contains('\r') {
                        "\r"
                    } else {
                        "\n"
                    };
                    encode(
                        &crate::worktree::diff::normalize_eol(&text).replace('\n', eol),
                        encoding,
                        has_bom(&disk, encoding),
                    )?
                };
            let ignore = ignore_revs_args(r);
            let mut command: Vec<_> = args.iter().chain(&ignore).map(String::as_str).collect();
            command.extend(["--no-textconv", "--contents", "-"]);
            if revision != "HEAD" {
                command.push(revision);
            }
            command.extend(["--", history]);
            let out = cli::run_raw(r.root(), &command, Some(&contents))?;
            if out.code == Some(0) {
                let lines = crate::log::blame::parse_porcelain(&out.stdout_str(), r.root(), &given);
                return Ok(finish_blame(lines, line_count));
            }
            // Git before 2.41 cannot combine --contents and a revision.
            if !String::from_utf8_lossy(&out.stderr).contains("cannot use --contents") {
                return Err(cli::failure(&command, &out.stderr, &out.stdout, out.code));
            }
        }
    }
    // The revision is blamed once and kept; edited text is mapped onto it with the gutter's
    // line diff, so unchanged lines keep their commit and edited ones show as not committed.
    let blamed = revision_blame(r, (history, &given, revision), &args)?;
    // The blob git blamed, not another spelling of the name the editor gave.
    let base = crate::repo::blob_at(&r.gix()?, history, &blamed.commit)?.unwrap_or_default();
    // In an ASCII-compatible encoding, a `\r` byte is a `\r`.
    if encoding.charset.is_ascii_compatible() && *blamed.lone_cr.get_or_init(|| has_lone_cr(&base)) {
        let base = decode(&base, encoding);
        return lone_cr_blame(r, history, &blamed.lines, (&base, &text), encoding, options);
    }
    let base = decode(&base, encoding);
    let kept = &blamed.lines;
    let mut lines = Vec::with_capacity(line_count);
    let mut old = 0;
    for hunk in blame_hunks(&base, &text, options.ignore_whitespace) {
        lines.extend_from_slice(&kept[old.min(kept.len())..(hunk.old_start as usize).min(kept.len())]);
        lines.extend(uncommitted_lines(hunk.lines as usize));
        old = (hunk.old_start + hunk.old_lines) as usize;
    }
    lines.extend_from_slice(&kept[old.min(kept.len())..]);
    Ok(finish_blame(lines, line_count))
}

fn has_lone_cr(bytes: &[u8]) -> bool {
    bytes.iter().enumerate().any(|(i, &b)| b == b'\r' && bytes.get(i + 1) != Some(&b'\n'))
}

/// [`blame`]'s mapping for a revision with a lone `\r`. The editor ends a line there and Git
/// doesn't: each of the editor's lines takes the commit of the Git line it is part of, and for Show
/// Diff its line in that commit's file.
fn lone_cr_blame(
    r: &Repo,
    history: &str,
    kept: &[BlameLine],
    (base, text): (&str, &str),
    encoding: TextEncoding,
    options: GitAnnotateSettings,
) -> IdeResult<Vec<BlameLine>> {
    let editor_lines = |text: &str| crate::worktree::diff::normalize_eol(text).split_inclusive('\n').count();
    let expanded = base
        .split_inclusive('\n')
        .zip(kept)
        .flat_map(|(line, blamed)| (0..editor_lines(line) as u32).map(move |k| (blamed, k)))
        .collect::<Vec<_>>();
    let repo = r.gix()?;
    // Each attributed commit's file, as the editor line each of its Git lines starts at.
    let mut starts = std::collections::HashMap::<&str, Option<Vec<u32>>>::new();
    let mut extend = |lines: &mut Vec<BlameLine>, from: usize, to: usize| {
        for &(line, k) in &expanded[from.min(expanded.len())..to.min(expanded.len())] {
            let origin = match (line.origin_line, &line.origin_path) {
                (Some(origin), None) => {
                    let starts = starts.entry(&line.commit).or_insert_with(|| {
                        let file = crate::repo::blob_at(&repo, history, &line.commit).ok().flatten()?;
                        let mut next = 0;
                        let mut starts = vec![next];
                        for line in decode(&file, encoding).split_inclusive('\n') {
                            next += editor_lines(line) as u32;
                            starts.push(next);
                        }
                        Some(starts)
                    });
                    let at = |i: u32| starts.as_ref()?.get(i as usize).copied();
                    match (at(origin), at(origin + 1)) {
                        // A Git line split into fewer lines there (`-w`) ends at its last one.
                        (Some(start), Some(end)) => Some(start + k.min(end - start - 1)),
                        _ => Some(origin),
                    }
                }
                (origin, _) => origin,
            };
            lines.push(BlameLine { origin_line: origin, ..line.clone() });
        }
    };
    let line_count = editor_lines(text);
    let mut lines = Vec::with_capacity(line_count);
    let mut old = 0;
    for hunk in blame_hunks(base, text, options.ignore_whitespace) {
        extend(&mut lines, old, hunk.old_start as usize);
        lines.extend(uncommitted_lines(hunk.lines as usize));
        old = (hunk.old_start + hunk.old_lines) as usize;
    }
    extend(&mut lines, old, usize::MAX);
    Ok(finish_blame(lines, line_count))
}

fn finish_blame(mut lines: Vec<BlameLine>, line_count: usize) -> Vec<BlameLine> {
    for line in &mut lines {
        if line.commit.bytes().all(|b| b == b'0') {
            line.author = UNCOMMITTED_AUTHOR.to_string();
            line.summary = String::new();
            line.origin_path = None;
        }
    }
    // Defensive: always exactly one entry per line.
    lines.truncate(line_count);
    while lines.len() < line_count {
        lines.extend(uncommitted_lines(1));
    }
    lines
}

/// `git blame <commit> -- <history>` with `args`, kept in the repository's blame cache.
fn revision_blame(
    r: &Repo,
    (history, given, revision): (&str, &str, &str),
    args: &[String],
) -> IdeResult<std::sync::Arc<crate::log::blame::Blamed>> {
    let key = || {
        let repo = r.gix()?;
        let commit = resolve(&repo, revision)?.to_string();
        // A project can be opened below its Git root, and configuration can name files
        // outside the project. Their changes need not have reached any project watcher.
        let config = repo.config_snapshot();
        let mut files = mailmap_files(r, &repo);
        files.extend([
            repo.common_dir().join("config"),
            repo.git_dir().join("config.worktree"),
            repo.common_dir().join("shallow"),
            repo.common_dir().join("info/grafts"),
        ]);
        for file in config.plumbing().strings("blame.ignoreRevsFile").into_iter().flatten() {
            files.extend(config_file(r, file.as_ref()));
        }
        let inputs = crate::repo::stamp(&files);
        let mut slot = args.to_vec();
        slot.extend(ignore_revs_args(r));
        let mut key = slot.clone();
        // Both end with the revision, `--`, the history path and the name the lines' origin is
        // reported against, which isn't an argument.
        slot.extend([revision.into(), "--".into(), history.into(), given.into()]);
        key.extend([commit, "--".into(), history.into(), given.into()]);
        Ok(crate::log::blame::BlameKey { inputs, slot, key })
    };
    r.blames.get(key, |key, cancel| {
        let (given, args) = key.split_last().expect("the key ends with the given name");
        let commit = args[args.len() - 3].clone();
        let (options, path) = args.split_at(args.len() - 3);
        // The lines are mapped onto the blob, so they are the blob's, not a textconv driver's.
        let textconv: &[String] =
            if options.iter().any(|a| a == "--no-textconv") { &[] } else { &["--no-textconv".into()] };
        let args = [options, textconv, path].concat();
        let args = args.iter().map(String::as_str).collect::<Vec<_>>();
        let out = cli::run_cancellable(r.root(), &args, cancel)?;
        Ok(crate::log::blame::Blamed {
            commit,
            lines: crate::log::blame::parse_porcelain(&out.stdout_str(), r.root(), given),
            lone_cr: Default::default(),
        })
    })
}

fn blame_hunks(base: &str, text: &str, ignore_whitespace: bool) -> Vec<crate::model::status::LineHunk> {
    if !ignore_whitespace {
        return crate::worktree::diff::line_hunks(base, text);
    }
    let strip = |text: &str| {
        let text = crate::worktree::diff::normalize_eol(text);
        let mut normalized = text.replace([' ', '\t', '\u{b}', '\u{c}'], "");
        if !text.is_empty() && !text.ends_with('\n') {
            normalized.push('\n');
        }
        normalized
    };
    crate::worktree::diff::line_hunks(&strip(base), &strip(text))
}

fn converted_blame(
    r: &Repo,
    path: &Path,
    (history, given, revision): (&str, &str, &str),
    text: &str,
    encoding: TextEncoding,
    args: &[String],
    options: GitAnnotateSettings,
) -> IdeResult<Vec<BlameLine>> {
    let current = crate::worktree::diff::normalize_eol(text);
    let mut result = uncommitted_lines(current.split_inclusive('\n').count());
    if r.file_bytes_at(path, Some(revision))?.is_none() {
        return Ok(result);
    }
    let physical = revision_blame(r, (history, given, revision), args)?;
    let base = crate::repo::blob_at(&r.gix()?, history, &physical.commit)?.unwrap_or_default();
    let raw = crate::worktree::text_encoding::decode_raw(&base, encoding);
    let raw = crate::worktree::diff::normalize_eol(&raw);
    let mut logical = Vec::new();
    for (line, metadata) in raw.split_inclusive('\n').zip(&physical.lines) {
        let displayed = encoding.display_text(line);
        let displayed = crate::worktree::diff::normalize_eol(&displayed);
        logical.extend(std::iter::repeat_n(metadata, displayed.split_inclusive('\n').count()));
    }
    let base = decode(&base, encoding);
    let hunks = blame_hunks(&base, &current, options.ignore_whitespace);
    let (mut old, mut new) = (0usize, 0usize);
    for h in hunks {
        let unchanged = h.start as usize - new;
        for i in 0..unchanged {
            if let Some(metadata) = logical.get(old + i) {
                result[new + i] = (*metadata).clone();
            }
        }
        old = (h.old_start + h.old_lines) as usize;
        new = (h.start + h.lines) as usize;
    }
    for (line, metadata) in result[new..].iter_mut().zip(&logical[old.min(logical.len())..]) {
        *line = (*metadata).clone();
    }
    Ok(result)
}

fn uncommitted_lines(n: usize) -> Vec<BlameLine> {
    let now =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as f64).unwrap_or(0.0);
    (0..n)
        .map(|_| BlameLine {
            commit: "0".repeat(40),
            author: UNCOMMITTED_AUTHOR.to_string(),
            time_ms: now,
            summary: String::new(),
            origin_path: None,
            origin_line: None,
        })
        .collect()
}
