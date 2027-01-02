//! Committing all, some files or some lines.

use super::{TempIndex, report_output};
use crate::api::Repo;
use crate::cli;
use crate::cli::run;
use crate::model::commit::{CommitNote, CommitOptions, LargeCommitFile, PartialCommitFile};
use crate::repo::{gx, resolve};
use crate::worktree::case_rename;
use crate::worktree::text_encoding::{TextEncoding, decode, encode, has_bom, is_binary};
use crate::write::blame::run_paths;
use crate::write::index::{require_unfiltered, write_index_blob};
use gix::bstr::{BStr, ByteSlice};
use ide_core::{CancellationToken, IdeError, IdeResult, IpcPath};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// `message` as `git commit -F` expects it: in `i18n.commitEncoding`, which Git names in the
/// commit's `encoding` header (UTF-8 when unset or unknown). Text that encoding cannot represent
/// is refused rather than committed as replacement characters.
pub(crate) fn commit_message_bytes(r: &Repo, message: &str) -> IdeResult<Vec<u8>> {
    let label = match r.gix()?.config_snapshot().string("i18n.commitEncoding") {
        Some(label) => label.to_str_lossy().trim().to_owned(),
        None => return Ok(message.as_bytes().to_vec()),
    };
    let Some(encoding) = encoding_rs::Encoding::for_label(label.as_bytes())
        .filter(|encoding| *encoding != encoding_rs::UTF_8 && encoding.output_encoding() == *encoding)
    else {
        return Ok(message.as_bytes().to_vec());
    };
    let (bytes, _, unmappable) = encoding.encode(message);
    if unmappable {
        return Err(IdeError::invalid(format!(
            "The commit message has characters that {label} (i18n.commitEncoding) cannot represent"
        )));
    }
    Ok(bytes.into_owned())
}

pub(crate) fn commit_metadata_flags(
    sign_off: bool,
    run_hooks: bool,
    author: Option<&str>,
    author_date: Option<&str>,
) -> Vec<String> {
    let mut flags = Vec::new();
    if sign_off {
        flags.push("--signoff".into());
    }
    if !run_hooks {
        flags.push("--no-verify".into());
    }
    flags.extend(author.map(str::trim).filter(|a| !a.is_empty()).map(|a| format!("--author={a}")));
    flags.extend(author_date.map(str::trim).filter(|d| !d.is_empty()).map(|d| format!("--date={d}")));
    flags
}

pub(crate) fn commit(
    r: &Repo,
    message: &str,
    options: &CommitOptions,
    encoding: &dyn Fn(&Path) -> IdeResult<TextEncoding>,
    cancel: &CancellationToken,
    note: &dyn Fn(CommitNote),
) -> IdeResult<String> {
    let output = &|printed| note(CommitNote::Hooks(printed));
    if matches!(r.operation()?.as_deref(), Some("cherry-pick" | "revert")) {
        return Err(IdeError::invalid("Use Continue to commit the paused cherry-pick or revert"));
    }
    let mut args = vec!["commit", "-q", "--cleanup=whitespace"];
    let specific = options.amend_target.as_ref();
    if specific.is_some() {
        if !options.amend {
            return Err(IdeError::invalid("an amend target requires Amend mode"));
        }
        args.push("--allow-empty");
    } else if options.amend {
        args.push("--amend");
    }
    let flags = commit_metadata_flags(
        options.sign_off,
        options.run_hooks,
        options.author.as_deref(),
        options.author_date.as_deref(),
    );
    args.extend(flags.iter().map(String::as_str));
    if let Some(target) = specific {
        args.extend(["-F", "-"]);
        return crate::commit::commit_rewrite::amend(r, target, message, &args, options, encoding, cancel, output);
    }
    let encoded;
    let stdin = if options.amend && message.trim().is_empty() {
        args.push("--no-edit");
        None
    } else {
        if message.trim().is_empty() {
            return Err(IdeError::invalid("commit message is empty"));
        }
        args.extend(["-F", "-"]);
        encoded = commit_message_bytes(r, message)?;
        Some(encoded.as_slice())
    };
    if selects(options) {
        commit_selected(r, &args, stdin, options, encoding, cancel, output)?;
    } else {
        report_output(&cli::run_env_cancellable(r.root(), &args, stdin, &[], cancel)?, output);
    }
    // A commit concluding a merge brings back the local changes put aside for it.
    match crate::commit::preserve::restore_or_conflicts(r) {
        Ok(None) => {}
        Ok(Some(text)) => note(CommitNote::ChangesInConflict(text.to_owned())),
        Err(e) => note(CommitNote::ChangesNotBack(e.message)),
    }
    let repo = r.gix()?;
    Ok(repo.head_id().map_err(gx)?.detach().to_string())
}

/// Whether `options` commit something else than the index as it is.
fn selects(options: &CommitOptions) -> bool {
    !(options.partial.is_empty() && options.stage.is_empty() && options.exclude.is_empty())
}

/// Commits a selection of the changes through a copy of the index (`GIT_INDEX_FILE`):
/// see [`select_into`]. The working tree and the user's index are left alone
/// except that the committed files' entries end up matching the new commit, so changes
/// left out keep their staged state.
fn commit_selected(
    r: &Repo,
    commit_args: &[&str],
    stdin: Option<&[u8]>,
    options: &CommitOptions,
    encoding: &dyn Fn(&Path) -> IdeResult<TextEncoding>,
    cancel: &CancellationToken,
    output: &dyn Fn(String),
) -> IdeResult<()> {
    let tmp = TempIndex(r.git_dir.join("openidea-partial-index"));
    let env = [("GIT_INDEX_FILE", tmp.0.as_os_str())];
    let rels = select_into(r, &tmp, options, encoding)?;
    report_output(&cli::run_env_cancellable(r.root(), commit_args, stdin, &env, cancel)?, output);
    // The user's index still holds the partial files' previous entries: align them with
    // the commit so the remaining changes show as unstaged, nothing as staged.
    run_paths(r, &["reset", "-q", "HEAD"], &rels)
}

/// Fills `tmp`, a copy of the index, with what a commit of `options` holds: `exclude`
/// goes back to HEAD, `stage` takes its working-tree content and `partial` only the
/// chosen hunks. Returns the root-relative paths of `stage` and `partial`.
fn select_into(
    r: &Repo,
    tmp: &TempIndex,
    options: &CommitOptions,
    encoding: &dyn Fn(&Path) -> IdeResult<TextEncoding>,
) -> IdeResult<Vec<String>> {
    let index = r.git_dir.join("index");
    match std::fs::File::open(index) {
        Ok(mut source) => {
            let metadata = source.metadata()?;
            let mut copy = std::fs::File::create(&tmp.0)?;
            copy.set_permissions(metadata.permissions())?;
            std::io::copy(&mut source, &mut copy)?;
            // Git uses the index timestamp to decide which same-size files need a content check.
            copy.set_modified(metadata.modified()?)?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let env = [("GIT_INDEX_FILE", tmp.0.as_os_str())];
    fill_commit_index(r, &env, options, encoding)
}

pub(crate) fn fill_commit_index(
    r: &Repo,
    env: &[(&str, &std::ffi::OsStr)],
    options: &CommitOptions,
    encoding: &dyn Fn(&Path) -> IdeResult<TextEncoding>,
) -> IdeResult<Vec<String>> {
    let rel_paths = |paths: &[ide_core::IpcPath]| -> IdeResult<Vec<String>> {
        let paths: Vec<PathBuf> = paths.iter().map(|p| p.0.clone()).collect();
        r.rel_paths(&paths)
    };
    let exclude = case_rename::with_both_names(r, rel_paths(&options.exclude)?)?;
    if !exclude.is_empty() {
        let args: &[&str] = if r.has_head()? {
            &["--literal-pathspecs", "reset", "-q", "HEAD", "--"]
        } else {
            &["--literal-pathspecs", "rm", "--cached", "-r", "-q", "--ignore-unmatch", "--"]
        };
        cli::run_paths_env(r.root(), args, &exclude, None, env)?;
    }
    let mut rels = rel_paths(&options.stage)?;
    // Forced, as the user picked each path from the change list: a tracked file in a folder
    // added to `.gitignore` later is still a change, but `git add -A` of it fails (#9330). The
    // list names untracked files one by one and never ignored ones, so nothing else comes along.
    cli::run_paths_env(r.root(), &["--literal-pathspecs", "add", "-A", "-f", "--"], &rels, None, env)?;
    for file in &options.partial {
        let rel = r.rel_path(&file.path.0)?;
        require_unfiltered(r, &rel)?;
        let encoding = encoding(&file.path.0)?;
        let (text, bom) = partial_commit_text(r, &rel, file, encoding)?;
        cli::run_env(r.root(), &["--literal-pathspecs", "reset", "-q", "HEAD", "--", &rel], None, env)?;
        let bytes = encode(&text, encoding, bom)?;
        write_index_blob(r, &rel, &bytes, env)?;
        rels.push(rel);
    }
    Ok(rels)
}

pub(crate) fn partial_commit_text(
    r: &Repo,
    rel: &str,
    file: &PartialCommitFile,
    encoding: TextEncoding,
) -> IdeResult<(String, bool)> {
    let (selected, bom) = select_partial_commit_text(r, rel, file, encoding)?;
    let Some(prepared) = &file.prepared else { return Ok((selected, bom)) };
    if crate::worktree::diff::normalize_eol(&selected) != prepared.before {
        return Err(IdeError::invalid(format!("{rel} changed on disk; review its changes again")));
    }
    if prepared.text.contains('\0') {
        return Err(IdeError::invalid(format!("{rel}: binary files cannot be committed partially")));
    }
    Ok((crate::worktree::diff::replace_text(&selected, &prepared.text), bom))
}

fn select_partial_commit_text(
    r: &Repo,
    rel: &str,
    file: &PartialCommitFile,
    encoding: TextEncoding,
) -> IdeResult<(String, bool)> {
    let repo = r.gix()?;
    let head = crate::repo::blob_at(&repo, rel, "HEAD")?.ok_or_else(|| {
        IdeError::invalid(format!("{rel}: only changes of a file in HEAD can be committed partially"))
    })?;
    let disk = std::fs::read(r.abs_path(rel))?;
    let bom = has_bom(&head, encoding);
    if is_binary(&head, encoding) || is_binary(&disk, encoding) {
        return Err(IdeError::invalid(format!("{rel}: binary files cannot be committed partially")));
    }
    let (head, disk) = (decode(&head, encoding), decode(&disk, encoding));
    let hunks = crate::worktree::diff::line_hunks(&head, &disk);
    let stale = || IdeError::invalid(format!("{rel} changed on disk; review its changes again"));
    let find = |want: &crate::model::status::HunkRange| {
        hunks
            .iter()
            .position(|h| {
                (h.start, h.lines, h.old_start, h.old_lines) == (want.start, want.lines, want.old_start, want.old_lines)
            })
            .ok_or_else(stale)
    };
    let selected = file.hunks.iter().map(find).collect::<IdeResult<Vec<_>>>()?;
    if file.line_hunks.is_empty() {
        return Ok((crate::worktree::diff::selected_text(&head, &disk, &selected), bom));
    }
    let normalized = crate::worktree::diff::normalize_eol(&disk);
    let lines: Vec<_> = normalized.split_inclusive('\n').collect();
    let mut partial = BTreeMap::new();
    for change in &file.line_hunks {
        let index = find(&change.range)?;
        let hunk = &hunks[index];
        let current = &lines[hunk.start as usize..(hunk.start + hunk.lines) as usize];
        if hunk.old_text != change.old_text || current.concat() != change.new_text {
            return Err(stale());
        }
        if selected.contains(&index)
            || partial.insert(index, change).is_some()
            || change.deletions.iter().any(|&line| line >= hunk.old_lines)
            || change.additions.iter().any(|&line| line >= hunk.lines)
        {
            return Err(IdeError::invalid(format!("{rel}: invalid partial commit line selection")));
        }
    }
    Ok((crate::worktree::diff::selected_lines_text(&head, &disk, &selected, &partial), bom))
}

enum CommitFileSource<'a> {
    Worktree,
    Partial(&'a PartialCommitFile),
}

/// Overrides for files whose selected content comes from outside the index.
fn commit_file_sources<'a>(r: &Repo, options: &'a CommitOptions) -> IdeResult<BTreeMap<String, CommitFileSource<'a>>> {
    let mut sources = BTreeMap::new();
    for path in &options.stage {
        sources.insert(r.rel_path(&path.0)?, CommitFileSource::Worktree);
    }
    for file in &options.partial {
        sources.insert(r.rel_path(&file.path.0)?, CommitFileSource::Partial(file));
    }
    Ok(sources)
}

pub(crate) fn commit_crlf_paths(
    r: &Repo,
    paths: &[PathBuf],
    options: &CommitOptions,
    encoding: &dyn Fn(&Path) -> IdeResult<TextEncoding>,
    cancel: &CancellationToken,
) -> IdeResult<Vec<IpcPath>> {
    // Git converts CRLF on commit for `input` and for every spelling of a true boolean.
    if paths.is_empty()
        || matches!(
            r.config_get("core.autocrlf")?.map(|s| s.trim().to_ascii_lowercase()).as_deref(),
            Some("true" | "yes" | "on" | "1" | "input")
        )
    {
        return Ok(Vec::new());
    }
    let paths = r.rel_paths(paths)?;
    let file_sources = commit_file_sources(r, options)?;
    let args = ["--literal-pathspecs", "ls-files", "--eol", "-z", "--cached", "--others", "--exclude-standard", "--"];
    let mut problems = BTreeSet::new();
    for batch in cli::batch_paths(cli::base_command_line_len(&args), &paths, cli::command_line_limit()) {
        let mut full = args.to_vec();
        full.extend(batch.iter().map(String::as_str));
        let out = cli::run_cancellable(r.root(), &full, cancel)?;
        let requested: BTreeSet<_> = batch.iter().map(String::as_str).collect();
        for row in out.stdout.split(|byte| *byte == 0) {
            if cancel.is_cancelled() {
                return Err(IdeError::cancelled());
            }
            let row = String::from_utf8_lossy(row);
            let Some((fields, rel)) = row.split_once('\t') else { continue };
            let Some((sources, attrs)) = fields.split_once("attr/") else { continue };
            if !attrs.trim().is_empty() || !requested.contains(rel) {
                continue;
            }
            let mut sources = sources.split_whitespace();
            let staged_eol = sources.next().and_then(|field| field.strip_prefix("i/"));
            let working_eol = sources.next().and_then(|field| field.strip_prefix("w/"));
            let has_crlf = match file_sources.get(rel) {
                Some(CommitFileSource::Partial(file)) => encoding(&file.path.0)
                    .and_then(|encoding| partial_commit_text(r, rel, file, encoding))
                    .is_ok_and(|(text, _)| text.contains("\r\n")),
                Some(CommitFileSource::Worktree) => matches!(working_eol, Some("crlf" | "mixed")),
                None => matches!(staged_eol, Some("crlf" | "mixed")),
            };
            if has_crlf {
                problems.insert(r.abs_path(rel));
            }
        }
    }
    Ok(problems.into_iter().map(IpcPath).collect())
}

pub(crate) fn commit_large_files(
    r: &Repo,
    paths: &[PathBuf],
    options: &CommitOptions,
    limit: u64,
    encoding: &dyn Fn(&Path) -> IdeResult<TextEncoding>,
    cancel: &CancellationToken,
) -> IdeResult<Vec<LargeCommitFile>> {
    if paths.is_empty() || limit == 0 || r.config_get("lfs.repositoryformatversion")?.is_some() {
        return Ok(Vec::new());
    }
    let paths = r.rel_paths(paths)?;
    let sources = commit_file_sources(r, options)?;
    let repo = r.gix()?;
    let index = repo.index_or_empty().map_err(gx)?;
    let mut large = Vec::new();
    for rel in paths {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        let path = r.abs_path(&rel);
        let size = match sources.get(&rel) {
            Some(CommitFileSource::Worktree) => {
                std::fs::symlink_metadata(&path).ok().filter(std::fs::Metadata::is_file).map(|meta| meta.len())
            }
            Some(CommitFileSource::Partial(file)) => encoding(&file.path.0)
                .and_then(|encoding| {
                    let (text, bom) = partial_commit_text(r, &rel, file, encoding)?;
                    encode(&text, encoding, bom)
                })
                .ok()
                .map(|bytes| bytes.len() as u64),
            None => index
                .entry_by_path_and_stage(BStr::new(rel.as_bytes()), gix::index::entry::Stage::Unconflicted)
                .filter(|entry| !entry.mode.is_submodule())
                .and_then(|entry| repo.try_find_header(entry.id).ok().flatten())
                .filter(|header| header.kind() == gix::object::Kind::Blob)
                .map(|header| header.size()),
        };
        if let Some(size) = size.filter(|size| *size > limit) {
            large.push(LargeCommitFile { path: IpcPath(path), size });
        }
    }
    Ok(large)
}

/// The changes a commit of `options` would make, as `git diff` reports them (renames
/// detected), from HEAD (an empty tree without one). Nothing is committed and the
/// working tree and the index are left alone: a selection is made in a copy of the
/// index. Patches stop growing at `max_bytes` in all.
pub(crate) fn pending_changes(
    r: &Repo,
    options: &CommitOptions,
    max_bytes: usize,
    encoding: &dyn Fn(&Path) -> IdeResult<TextEncoding>,
) -> IdeResult<Vec<PendingChange>> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = TempIndex(r.git_dir.join(format!("openidea-pending-index-{}-{n}", std::process::id())));
    let env_tmp = [("GIT_INDEX_FILE", tmp.0.as_os_str())];
    let env: &[(&str, &std::ffi::OsStr)] = if selects(options) {
        select_into(r, &tmp, options, encoding)?;
        &env_tmp
    } else {
        &[]
    };
    // `--cached` compares with HEAD, or with an empty tree on an unborn branch.
    let [c, no_relative] = cli::NO_RELATIVE_DIFF;
    let base = [c, no_relative, "diff", "--cached", "-M", "--no-ext-diff", "--no-textconv", "--no-color"];
    let names = cli::run_env(r.root(), &[&base[..], &["--name-status", "-z"]].concat(), None, env)?;
    let patch = cli::run_env(
        r.root(),
        &[&base[..], &crate::changelist::patch::DIFF_FORMAT, &["--patch", "--full-index"]].concat(),
        None,
        env,
    )?;
    let mut changes = parse_name_status(&names.stdout, r.root());
    let sections = split_patch(&patch.stdout);
    let mut budget = max_bytes;
    for (change, section) in changes.iter_mut().zip(sections) {
        if patch_is_binary(section) {
            continue;
        }
        let charset = encoding(&change.path).unwrap_or_else(|_| encoding_rs::UTF_8.into());
        let text = crate::worktree::text_encoding::decode_raw(section, charset);
        if text.len() <= budget {
            budget -= text.len();
            change.diff = Some(text.into_owned());
        } else {
            let mut cut = budget.min(text.len());
            // Whole lines only, at a character boundary.
            while cut > 0 && !text.is_char_boundary(cut) {
                cut -= 1;
            }
            let kept = text[..cut].rfind('\n').map_or(0, |i| i + 1);
            budget -= kept;
            change.diff = Some(text[..kept].to_owned());
            change.truncated = true;
        }
    }
    Ok(changes)
}

/// A file a pending commit changes ([`Repo::pending_changes`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingChange {
    pub path: PathBuf,
    /// The path before a rename or copy.
    pub old_path: Option<PathBuf>,
    /// `added`, `modified`, `deleted`, `renamed`, `copied` or `type-changed`.
    pub status: &'static str,
    /// Its section of the unified diff; `None` for binary content.
    pub diff: Option<String>,
    /// `diff` was cut at the size limit.
    pub truncated: bool,
}

/// `git diff --name-status -z`: `M\0path\0`, `R100\0old\0new\0`.
fn parse_name_status(out: &[u8], root: &Path) -> Vec<PendingChange> {
    let mut fields = out.split(|b| *b == 0).filter(|f| !f.is_empty());
    let path = |f: &[u8]| root.join(String::from_utf8_lossy(f).as_ref());
    let mut changes = Vec::new();
    while let Some(code) = fields.next() {
        let status = match code.first() {
            Some(b'A') => "added",
            Some(b'D') => "deleted",
            Some(b'R') => "renamed",
            Some(b'C') => "copied",
            Some(b'T') => "type-changed",
            _ => "modified",
        };
        let two = matches!(code.first(), Some(b'R' | b'C'));
        let first = fields.next().map(path);
        let (old_path, path) = if two { (first, fields.next().map(path)) } else { (None, first) };
        let Some(path) = path else { break };
        changes.push(PendingChange { path, old_path, status, diff: None, truncated: false });
    }
    changes
}

/// The per-file sections of a patch, each starting at its `diff --git` line.
fn split_patch(patch: &[u8]) -> Vec<&[u8]> {
    let mut starts: Vec<usize> = Vec::new();
    let mut at = 0;
    for line in patch.split_inclusive(|b| *b == b'\n') {
        if line.starts_with(b"diff --git ") {
            starts.push(at);
        }
        at += line.len();
    }
    starts.iter().enumerate().map(|(i, &s)| &patch[s..starts.get(i + 1).copied().unwrap_or(patch.len())]).collect()
}

fn patch_is_binary(section: &[u8]) -> bool {
    section
        .split(|b| *b == b'\n')
        .take_while(|l| !l.starts_with(b"@@"))
        .any(|l| l.starts_with(b"Binary files ") || l.starts_with(b"GIT binary patch"))
}

pub(crate) fn undo_commit(r: &Repo, commit: &str) -> IdeResult<String> {
    if r.branch_info()?.operation.is_some() {
        return Err(IdeError::invalid("cannot undo a commit while a merge, rebase or cherry-pick is in progress"));
    }
    let (message, parents, head_named) = {
        let repo = r.gix()?;
        let head = repo.head_id().map_err(|_| IdeError::invalid("there is no commit to undo"))?.detach();
        let target = repo.find_object(resolve(&repo, commit)?).map_err(gx)?.peel_to_commit().map_err(gx)?.id;
        if target != head {
            return Err(IdeError::invalid("only the latest commit of the current branch can be undone"));
        }
        let c = repo.find_commit(head).map_err(gx)?;
        let encoding = crate::repo::commit_encoding(&c);
        let message = crate::repo::commit_text(c.message_raw_sloppy(), encoding).trim_end().to_string();
        (message, c.parent_ids().count(), repo.head_name().map_err(gx)?.is_some())
    };
    match parents {
        0 if head_named => {
            // The initial commit: back to an unborn branch; the index keeps every file (staged as added).
            run(r.root(), &["update-ref", "-d", "HEAD"], None)?;
        }
        0 => return Err(IdeError::invalid("cannot undo the initial commit on a detached HEAD")),
        1 => {
            run(r.root(), &["reset", "-q", "--soft", "HEAD~1", "--"], None)?;
        }
        _ => {
            return Err(IdeError::invalid(
                "cannot undo a merge commit; use Reset Current Branch to Here on its first parent instead",
            ));
        }
    }
    Ok(message)
}
