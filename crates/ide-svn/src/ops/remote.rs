//! Browsing and changing a repository by address.

use super::{Depth, committed_revision, validate_revision, validate_url, write_message_file};
use crate::cli::{REMOTE, Svn, SvnContext, args, target, url_target};
use crate::workspace::WorkingCopy;
use crate::xml;
use ide_core::{CancellationToken, IdeError, IdeResult};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// An entry returned by [`list_url`] for the Subversion Repository Browser.
#[derive(Clone, Debug, PartialEq)]
pub struct RemoteEntry {
    pub name: String,
    pub kind: String,
    pub size: Option<u64>,
    pub revision: Option<u64>,
    pub author: String,
    pub time_ms: f64,
}

const MAX_REMOTE_PREVIEW_BYTES: usize = 4 * 1024 * 1024;

const REMOTE_SUMMARY_MAX_BYTES: usize = 200;

pub(super) fn resolve_export_dest(dest: &Path) -> IdeResult<PathBuf> {
    Ok(if dest.is_absolute() { dest.to_path_buf() } else { std::env::current_dir()?.join(dest) })
}

pub(super) fn url_at_revision(url: &str, rev: &str) -> OsString {
    if rev.eq_ignore_ascii_case("HEAD") {
        url_target(url)
    } else {
        OsString::from(format!("{}@{rev}", url.trim_end_matches('@')))
    }
}

fn truncate_summary(summary: &str, max_bytes: usize) -> String {
    if summary.len() <= max_bytes {
        return summary.to_owned();
    }
    let end = summary.floor_char_boundary(max_bytes);
    format!("{}…", &summary[..end])
}

/// The root URL of the repository `url` is in (`svn info --show-item repos-root-url`).
pub fn repository_root_url(url: &str, ctx: Arc<SvnContext>, cancel: &CancellationToken) -> IdeResult<String> {
    let url = validate_url(url)?;
    let svn = Svn::new(ctx, &std::env::temp_dir())?;
    let argv = [args(["info", "--show-item", "repos-root-url", "--"]), vec![url.into()]].concat();
    let out = svn.run(&argv, REMOTE, Some(cancel))?;
    let root = String::from_utf8_lossy(&out).trim().to_owned();
    if root.is_empty() {
        return Err(IdeError::internal(format!("no repository root for {url}")));
    }
    Ok(root)
}

/// Lists direct child entries of a remote repository URL (`svn list --xml`).
pub fn list_url(
    url: &str,
    revision: Option<&str>,
    ctx: Arc<SvnContext>,
    cancel: &CancellationToken,
) -> IdeResult<Vec<RemoteEntry>> {
    let url = validate_url(url)?;
    let rev = validate_revision(revision)?;
    let svn = Svn::new(ctx, &std::env::temp_dir())?;
    let mut argv = args(["list", "--xml"]);
    if rev != "HEAD" {
        argv.extend(args(["-r", rev]));
    }
    argv.push("--".into());
    argv.push(url_at_revision(url, rev));
    let out = svn.run(&argv, REMOTE, Some(cancel))?;
    let mut entries: Vec<RemoteEntry> = xml::lists(&out)?
        .into_iter()
        .flat_map(|(_, items)| items)
        .map(|item| RemoteEntry {
            name: item.name,
            kind: item.kind,
            size: item.size,
            revision: item.revision,
            author: item.author,
            time_ms: item.time_ms,
        })
        .collect();
    entries.sort_by(|a, b| {
        let dir_ord = (b.kind == "dir").cmp(&(a.kind == "dir"));
        dir_ord.then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())).then_with(|| a.name.cmp(&b.name))
    });
    Ok(entries)
}

/// Fetches recent commit history entries for a remote repository URL (`svn log --xml`).
pub fn remote_log(
    url: &str,
    revision: Option<&str>,
    limit: usize,
    ctx: Arc<SvnContext>,
    cancel: &CancellationToken,
) -> IdeResult<Vec<ide_vcs::Commit>> {
    let url = validate_url(url)?;
    let rev = validate_revision(revision)?;
    let bounded = limit.clamp(1, 500).to_string();
    let svn = Svn::new(ctx, &std::env::temp_dir())?;
    let mut argv = args(["log", "--xml", "--limit", &bounded]);
    let range = format!("{rev}:1");
    if rev != "HEAD" {
        argv.extend(args(["-r", &range]));
    }
    argv.push("--".into());
    argv.push(url_at_revision(url, rev));
    let out = svn.run(&argv, REMOTE, Some(cancel))?;
    let log = xml::log(&out)?;
    Ok(log
        .iter()
        .enumerate()
        .map(|(i, entry)| {
            let older = log.get(i + 1).map(|next| next.revision);
            let mut commit = WorkingCopy::commit_of(entry, older);
            commit.summary = truncate_summary(&commit.summary, REMOTE_SUMMARY_MAX_BYTES);
            commit
        })
        .collect())
}

/// Reads the text contents of a remote Subversion file URL (`svn cat`, max 4 MiB).
pub fn cat_url(
    url: &str,
    revision: Option<&str>,
    ctx: Arc<SvnContext>,
    cancel: &CancellationToken,
) -> IdeResult<String> {
    let url = validate_url(url)?;
    let rev = validate_revision(revision)?;
    let svn = Svn::new(ctx, &std::env::temp_dir())?;
    let target_arg = url_at_revision(url, rev);
    let mut list_argv = args(["list", "--xml"]);
    if rev != "HEAD" {
        list_argv.extend(args(["-r", rev]));
    }
    list_argv.push("--".into());
    list_argv.push(target_arg.clone());
    if let Ok(list_out) = svn.run(&list_argv, REMOTE, Some(cancel))
        && let Ok(lists) = xml::lists(&list_out)
        && let Some(size) = lists.into_iter().flat_map(|(_, items)| items).find_map(|entry| entry.size)
        && size > MAX_REMOTE_PREVIEW_BYTES as u64
    {
        return Err(IdeError::invalid("Remote file exceeds 4 MiB preview limit"));
    }
    let mut argv = args(["cat"]);
    if rev != "HEAD" {
        argv.extend(args(["-r", rev]));
    }
    argv.push("--".into());
    argv.push(target_arg);
    let bytes = svn.run(&argv, REMOTE, Some(cancel))?;
    if bytes.len() > MAX_REMOTE_PREVIEW_BYTES {
        return Err(IdeError::invalid("Remote file exceeds 4 MiB preview limit"));
    }
    if bytes.contains(&0) {
        return Err(IdeError::invalid("Binary file cannot be previewed as text"));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Exports an unversioned tree from a repository URL or working copy path into `dest`.
#[allow(clippy::too_many_arguments)]
pub fn export_url(
    source: &str,
    dest: &Path,
    revision: Option<&str>,
    depth: Depth,
    ignore_externals: bool,
    overwrite: bool,
    ctx: Arc<SvnContext>,
    cancel: &CancellationToken,
    on_line: &dyn Fn(String),
) -> IdeResult<()> {
    let trimmed = source.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') {
        return Err(IdeError::invalid("Enter a Subversion URL or working copy path to export"));
    }
    let rev = validate_revision(revision)?;
    let abs_dest = resolve_export_dest(dest)?;
    let parent = abs_dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| IdeError::invalid("Select a valid export destination path"))?;
    std::fs::create_dir_all(parent)?;
    let svn = Svn::new(ctx, parent)?;
    let mut argv = args(["export"]);
    if overwrite {
        argv.push("--force".into());
    }
    argv.extend(args(["--depth", depth.arg()]));
    if ignore_externals {
        argv.push("--ignore-externals".into());
    }
    if rev != "HEAD" {
        argv.extend(args(["-r", rev]));
    }
    argv.push("--".into());
    argv.push(if trimmed.contains("://") { url_at_revision(trimmed, rev) } else { target(Path::new(trimmed)) });
    argv.push(abs_dest.as_os_str().to_owned());
    svn.run_streaming(&argv, REMOTE, Some(cancel), Some(on_line))?;
    Ok(())
}

/// Creates a directory at a remote repository URL (`svn mkdir --parents`).
pub fn remote_mkdir(
    url: &str,
    message: &str,
    ctx: Arc<SvnContext>,
    cancel: &CancellationToken,
) -> IdeResult<Option<u64>> {
    let url = validate_url(url)?;
    let msg_file = write_message_file(message, "Create directory")?;
    let svn = Svn::new(ctx, &std::env::temp_dir())?;
    let mut argv = args(["mkdir", "--parents", "-F"]);
    argv.push(msg_file.path().into());
    argv.push("--".into());
    argv.push(url.into());
    let out = svn.run(&argv, REMOTE, Some(cancel))?;
    Ok(committed_revision(&String::from_utf8_lossy(&out)))
}

/// Copies a remote URL to another remote URL (`svn copy --parents`, e.g., creating a branch or tag).
pub fn remote_copy(
    source_url: &str,
    dest_url: &str,
    revision: Option<&str>,
    message: &str,
    ctx: Arc<SvnContext>,
    cancel: &CancellationToken,
) -> IdeResult<Option<u64>> {
    let source_url = validate_url(source_url)?;
    let dest_url = validate_url(dest_url)?;
    let rev = validate_revision(revision)?;
    let msg_file = write_message_file(message, "Copy")?;
    let svn = Svn::new(ctx, &std::env::temp_dir())?;
    let mut argv = args(["copy", "--parents"]);
    if rev != "HEAD" {
        argv.extend(args(["-r", rev]));
    }
    argv.push("-F".into());
    argv.push(msg_file.path().into());
    argv.push("--".into());
    argv.push(url_at_revision(source_url, rev));
    argv.push(dest_url.into());
    let out = svn.run(&argv, REMOTE, Some(cancel))?;
    Ok(committed_revision(&String::from_utf8_lossy(&out)))
}

/// Deletes a remote URL (`svn delete`).
pub fn remote_delete(
    url: &str,
    message: &str,
    ctx: Arc<SvnContext>,
    cancel: &CancellationToken,
) -> IdeResult<Option<u64>> {
    let url = validate_url(url)?;
    let msg_file = write_message_file(message, "Delete")?;
    let svn = Svn::new(ctx, &std::env::temp_dir())?;
    let mut argv = args(["delete", "-F"]);
    argv.push(msg_file.path().into());
    argv.push("--".into());
    argv.push(url.into());
    let out = svn.run(&argv, REMOTE, Some(cancel))?;
    Ok(committed_revision(&String::from_utf8_lossy(&out)))
}

/// A repository path (as svn prints it, unescaped) for a URL: `/branches/a%20b` names the
/// folder `a%20b`, so `%`, spaces and non-ASCII bytes are escaped; `/` separates.
pub(crate) fn escape_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'.'
            | b'_'
            | b'~'
            | b'/'
            | b'!'
            | b'$'
            | b'&'
            | b'\''
            | b'('
            | b')'
            | b'*'
            | b'+'
            | b','
            | b';'
            | b'='
            | b':'
            | b'@' => out.push(byte as char),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}
