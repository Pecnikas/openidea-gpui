//! What the user should know before a skill is installed.

use super::{
    MAX_SINGLE_BLOB_BYTES, MAX_SKILL_FILES, MAX_SKILL_SUBTREE_BYTES, RemoteSkillFile, SCRIPT_EXTENSIONS,
    SkillScanWarning, SkillScanWarningKind, sanitize_repo_as_skill_name,
};
use crate::extensions::skill_installer::metadata::{frontmatter_shell_tools, parse_skill_markdown_metadata};
use crate::extensions::skill_installer::source::{
    GitTreeEntry, RepoRef, SkillSourceFetcher, is_git_object_id, normalize_subpath, validate_git_ref,
    validate_repo_coord,
};
use ide_core::error::ErrorKind;
use ide_core::{CancellationToken, IdeError, IdeResult};
use std::collections::{HashMap, VecDeque};
use std::path::{Component, Path, PathBuf};

pub(crate) struct FetchedSubtree {
    pub tree_sha: String,
    pub normalized_subpath: String,
    pub files: Vec<RemoteSkillFile>,
    pub scan_warnings: Vec<SkillScanWarning>,
    /// `(relative_path, bytes, executable)` for safe non-symlink files to write on disk.
    pub regular_files: Vec<(PathBuf, Vec<u8>, bool)>,
    /// `(relative_path, relative_target)` for safe internal symlinks.
    pub in_root_symlinks: Vec<(PathBuf, PathBuf)>,
}

pub(super) struct PreparedSkillBundle {
    pub(super) tree_sha: String,
    pub(super) skill_name: String,
    pub(super) description: String,
    pub(super) skill_markdown: String,
    pub(super) files: Vec<RemoteSkillFile>,
    pub(super) scan_warnings: Vec<SkillScanWarning>,
    /// `(relative_path, bytes, executable)` for safe non-symlink files to write on disk;
    /// `in_root_symlinks` holds `(relative_path, relative_target)` for safe internal symlinks.
    pub(super) regular_files: Vec<(PathBuf, Vec<u8>, bool)>,
    pub(super) in_root_symlinks: Vec<(PathBuf, PathBuf)>,
}

/// Fetches `target`'s tree (or exactly `pinned_tree_sha` when set) and scans `subpath` with hardened
/// symlink-graph, executable-script, and hidden-Unicode checks.
#[allow(clippy::too_many_arguments)]
pub(crate) fn fetch_and_scan_subtree(
    fetcher: &dyn SkillSourceFetcher,
    target: RepoRef<'_>,
    subpath: &str,
    pinned_tree_sha: Option<&str>,
    max_files: usize,
    max_subtree_bytes: u64,
    noun: &str,
    cancel: &CancellationToken,
) -> IdeResult<FetchedSubtree> {
    let RepoRef { owner, repo, git_ref } = target;
    validate_repo_coord(owner, "owner")?;
    validate_repo_coord(repo, "repository")?;
    validate_git_ref(git_ref)?;
    let normalized_subpath = normalize_subpath(subpath)?.unwrap_or_default();

    let tree = match pinned_tree_sha {
        Some(sha) => {
            if !is_git_object_id(sha) {
                return Err(IdeError::invalid(format!("Preview the {noun} again before installing it")));
            }
            let tree = fetcher.git_tree(RepoRef { owner, repo, git_ref: sha }, cancel)?;
            if !tree.sha.eq_ignore_ascii_case(sha) {
                return Err(IdeError::new(
                    ErrorKind::Protocol,
                    format!("{owner}/{repo}: GitHub returned tree {} instead of the previewed tree {sha}", tree.sha),
                ));
            }
            tree
        }
        None => fetcher.git_tree(target, cancel)?,
    };
    if tree.truncated {
        return Err(IdeError::new(
            ErrorKind::Protocol,
            format!(
                "{owner}/{repo}@{git_ref}: GitHub returned a truncated file listing; the {noun} cannot be verified"
            ),
        ));
    }
    let prefix = if normalized_subpath.is_empty() { String::new() } else { format!("{normalized_subpath}/") };

    let subtree_entries: Vec<&GitTreeEntry> = tree
        .tree
        .iter()
        .filter(|e| {
            e.kind == "blob" && if prefix.is_empty() { !e.path.is_empty() } else { e.path.starts_with(&prefix) }
        })
        .collect();

    if subtree_entries.is_empty() {
        return Err(IdeError::not_found(format!(
            "{} path {:?} was not found in {owner}/{repo}@{git_ref}",
            capitalize(noun),
            normalized_subpath
        )));
    }
    if subtree_entries.len() > max_files {
        return Err(IdeError::invalid(format!(
            "{} exceeds maximum of {max_files} files ({} found)",
            capitalize(noun),
            subtree_entries.len()
        )));
    }

    let declared_total: u64 = subtree_entries.iter().map(|e| e.size.unwrap_or(0)).sum();
    if declared_total > max_subtree_bytes {
        return Err(IdeError::invalid(format!(
            "{} exceeds {} MiB size cap",
            capitalize(noun),
            max_subtree_bytes >> 20
        )));
    }

    let mut files = Vec::with_capacity(subtree_entries.len());
    let mut scan_warnings = Vec::new();
    let mut regular_files = Vec::new();
    let mut symlinks: Vec<(PathBuf, String, String)> = Vec::new();
    let mut actual_total = 0u64;

    for entry in subtree_entries {
        let rel_str = if prefix.is_empty() {
            entry.path.as_str()
        } else {
            entry.path.strip_prefix(&prefix).unwrap_or(entry.path.as_str())
        };
        let rel_path = validate_rel_skill_file(rel_str)?;
        let is_symlink = entry.mode == "120000";
        let is_exec_mode = entry.mode == "100755";

        let bytes = fetcher.read_blob(
            target,
            &entry.path,
            &entry.sha,
            MAX_SINGLE_BLOB_BYTES.min(max_subtree_bytes - actual_total),
            cancel,
        )?;
        actual_total = actual_total.saturating_add(bytes.len() as u64);
        if actual_total > max_subtree_bytes {
            return Err(IdeError::invalid(format!(
                "{} exceeds {} MiB size cap",
                capitalize(noun),
                max_subtree_bytes >> 20
            )));
        }

        if is_symlink {
            let target_raw = String::from_utf8_lossy(&bytes).trim().to_owned();
            symlinks.push((rel_path, rel_str.to_owned(), target_raw));
            files.push(RemoteSkillFile {
                path: rel_str.to_owned(),
                size: bytes.len() as u64,
                executable: false,
                symlink: true,
            });
            continue;
        }

        let has_shebang = bytes.starts_with(b"#!");
        let is_script_path = is_executable_or_script_path(&rel_path);
        if is_exec_mode || has_shebang || is_script_path {
            let reason = if is_exec_mode {
                "executable file mode (100755)"
            } else if has_shebang {
                "script with `#!` interpreter header"
            } else {
                "bundled script or native binary"
            };
            scan_warnings.push(SkillScanWarning {
                kind: SkillScanWarningKind::ExecutableScript,
                file: rel_str.to_owned(),
                message: format!("Contains {reason}"),
            });
        }

        if let Ok(text) = std::str::from_utf8(&bytes) {
            scan_hidden_unicode(rel_str, text, &mut scan_warnings);
            if rel_str == "SKILL.md" || rel_str.ends_with("/SKILL.md") {
                for tool in frontmatter_shell_tools(text) {
                    scan_warnings.push(SkillScanWarning {
                        kind: SkillScanWarningKind::AllowedToolsShell,
                        file: rel_str.to_owned(),
                        message: format!("`allowed-tools` grants shell/command execution (`{tool}`)"),
                    });
                }
            }
        }

        files.push(RemoteSkillFile {
            path: rel_str.to_owned(),
            size: bytes.len() as u64,
            executable: is_exec_mode || has_shebang,
            symlink: false,
        });
        regular_files.push((rel_path, bytes, is_exec_mode));
    }

    files.sort_by(|a, b| a.path.cmp(&b.path));
    regular_files.sort_by(|a, b| a.0.cmp(&b.0));

    let graph = SymlinkGraph::new(symlinks.iter().map(|(path, _, target)| (path.as_path(), target.as_str())));
    for path in regular_files.iter().map(|(p, _, _)| p).chain(symlinks.iter().map(|(p, _, _)| p)) {
        if let Some(link) = graph.symlink_ancestor(path) {
            return Err(IdeError::invalid(format!(
                "{} entry {:?} is inside symlink {link:?}; the repository tree is malformed",
                capitalize(noun),
                path.display().to_string()
            )));
        }
    }
    let mut in_root_symlinks = Vec::new();
    for (rel_path, rel_str, target_raw) in symlinks {
        if graph.stays_inside(&rel_path, &target_raw) {
            in_root_symlinks.push((rel_path, PathBuf::from(target_raw)));
        } else {
            scan_warnings.push(SkillScanWarning {
                kind: SkillScanWarningKind::OutOfRootSymlink,
                file: rel_str,
                message: format!("Symlink target {target_raw:?} leaves the {noun} folder (omitted on install)"),
            });
        }
    }
    in_root_symlinks.sort();

    Ok(FetchedSubtree { tree_sha: tree.sha, normalized_subpath, files, scan_warnings, regular_files, in_root_symlinks })
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        None => String::new(),
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
    }
}

/// Fetches `target`'s tree (or exactly the tree `pinned_tree_sha` when set) and scans the `subpath` subtree.
pub(super) fn fetch_and_scan_bundle(
    fetcher: &dyn SkillSourceFetcher,
    target: RepoRef<'_>,
    subpath: &str,
    pinned_tree_sha: Option<&str>,
    cancel: &CancellationToken,
) -> IdeResult<PreparedSkillBundle> {
    let RepoRef { repo, .. } = target;
    let mut sub = fetch_and_scan_subtree(
        fetcher,
        target,
        subpath,
        pinned_tree_sha,
        MAX_SKILL_FILES,
        MAX_SKILL_SUBTREE_BYTES,
        "skill",
        cancel,
    )?;

    let skill_bytes = sub
        .regular_files
        .iter()
        .find(|(p, _, _)| p == Path::new("SKILL.md"))
        .map(|(_, b, _)| b.as_slice())
        .ok_or_else(|| IdeError::invalid("Selected folder does not contain a regular SKILL.md file"))?;
    let skill_markdown =
        std::str::from_utf8(skill_bytes).map_err(|_| IdeError::invalid("SKILL.md is not valid UTF-8 text"))?.to_owned();

    let folder_hint = sub
        .normalized_subpath
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| sanitize_repo_as_skill_name(repo));

    // Strip any `SKILL.md` shell-tool warnings already collected so `parse_skill_markdown_metadata` emits them in order.
    sub.scan_warnings.retain(|w| !(w.kind == SkillScanWarningKind::AllowedToolsShell && w.file == "SKILL.md"));
    let parsed_meta = parse_skill_markdown_metadata(&folder_hint, &skill_markdown)?;
    for tool in &parsed_meta.shell_tools {
        sub.scan_warnings.push(SkillScanWarning {
            kind: SkillScanWarningKind::AllowedToolsShell,
            file: "SKILL.md".into(),
            message: format!("`allowed-tools` grants shell/command execution (`{tool}`)"),
        });
    }

    Ok(PreparedSkillBundle {
        tree_sha: sub.tree_sha,
        skill_name: parsed_meta.name,
        description: parsed_meta.description,
        skill_markdown,
        files: sub.files,
        scan_warnings: sub.scan_warnings,
        regular_files: sub.regular_files,
        in_root_symlinks: sub.in_root_symlinks,
    })
}

pub(super) fn validate_rel_skill_file(rel: &str) -> IdeResult<PathBuf> {
    if rel.is_empty() || rel.contains('\\') {
        return Err(IdeError::invalid(format!("Invalid relative file path {rel:?}")));
    }
    let path = Path::new(rel);
    if !path.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(IdeError::invalid(format!("Path {rel:?} escapes the skill folder")));
    }
    Ok(path.to_path_buf())
}

/// The symlinks of one skill bundle, keyed by case-folded path so a link named `Dir` is also found as
/// `dir` (macOS and Windows file systems ignore case).
struct SymlinkGraph {
    links: HashMap<Vec<String>, String>,
}

/// Maximum symlinks followed while resolving one target (Linux's `MAXSYMLINKS`).
pub(super) const MAX_SYMLINK_HOPS: usize = 40;

impl SymlinkGraph {
    fn new<'a>(links: impl Iterator<Item = (&'a Path, &'a str)>) -> Self {
        Self { links: links.map(|(path, target)| (fold_path(path), target.to_owned())).collect() }
    }

    /// The nearest symlink among `path`'s ancestors, if any.
    fn symlink_ancestor(&self, path: &Path) -> Option<String> {
        let folded = fold_path(path);
        (1..folded.len()).find(|&len| self.links.contains_key(&folded[..len])).map(|len| folded[..len].join("/"))
    }

    /// Whether `target_raw`, read from the link at `link_rel`, resolves strictly inside the skill root,
    /// following every other symlink of the bundle it passes through.
    fn stays_inside(&self, link_rel: &Path, target_raw: &str) -> bool {
        let mut dir = fold_path(link_rel);
        dir.pop();
        let Some(mut pending) = relative_link_segments(target_raw) else { return false };
        let mut hops = 0;
        while let Some(seg) = pending.pop_front() {
            if seg == ".." {
                if dir.pop().is_none() {
                    return false;
                }
                continue;
            }
            dir.push(seg);
            if let Some(next) = self.links.get(&dir) {
                hops += 1;
                let Some(mut next_segments) = relative_link_segments(next) else { return false };
                if hops > MAX_SYMLINK_HOPS {
                    return false;
                }
                dir.pop();
                next_segments.extend(pending);
                pending = next_segments;
            }
        }
        !dir.is_empty()
    }
}

/// Case-folded normal components of a validated relative path.
fn fold_path(path: &Path) -> Vec<String> {
    path.components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().to_lowercase()),
            _ => None,
        })
        .collect()
}

/// Case-folded segments of a relative symlink target without `.`; `None` for absolute or Windows-style targets.
fn relative_link_segments(target_raw: &str) -> Option<VecDeque<String>> {
    if target_raw.is_empty()
        || target_raw.starts_with('/')
        || target_raw.starts_with('~')
        || target_raw.contains('\\')
        || target_raw.as_bytes().get(1) == Some(&b':')
    {
        return None;
    }
    Some(target_raw.split('/').filter(|s| !s.is_empty() && *s != ".").map(str::to_lowercase).collect())
}

fn is_executable_or_script_path(rel: &Path) -> bool {
    if rel.components().next().and_then(|c| c.as_os_str().to_str()) == Some("scripts") {
        return true;
    }
    rel.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| SCRIPT_EXTENSIONS.iter().any(|s| ext.eq_ignore_ascii_case(s)))
}

fn is_hidden_or_bidi_unicode(ch: char, at_file_start: bool) -> Option<&'static str> {
    match ch {
        '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{061C}' | '\u{200E}' | '\u{200F}' => {
            Some("bidirectional control character")
        }
        '\u{200B}'..='\u{200D}' | '\u{2060}' => Some("zero-width character"),
        '\u{FEFF}' if !at_file_start => Some("zero-width no-break space"),
        '\u{E0000}'..='\u{E007F}' | '\u{E0100}'..='\u{E01EF}' => Some("invisible Unicode tag/variation character"),
        _ => None,
    }
}

fn scan_hidden_unicode(file: &str, text: &str, warnings: &mut Vec<SkillScanWarning>) {
    for (line_idx, line) in text.lines().enumerate() {
        for (char_idx, ch) in line.chars().enumerate() {
            let at_start = line_idx == 0 && char_idx == 0;
            if let Some(label) = is_hidden_or_bidi_unicode(ch, at_start) {
                warnings.push(SkillScanWarning {
                    kind: SkillScanWarningKind::HiddenUnicode,
                    file: file.to_owned(),
                    message: format!("Line {} contains {} (U+{:04X})", line_idx + 1, label, ch as u32),
                });
                // Report once per file to keep the warning list readable.
                return;
            }
        }
    }
}

/// Scans a local directory on disk with the same symlink-graph, executable-script, and hidden-Unicode
/// checks used for remote GitHub subtrees.
/// Content digest of a scanned local folder, used to pin a local preview to its install.
fn local_subtree_digest(regular_files: &[(PathBuf, Vec<u8>, bool)], symlinks: &[(PathBuf, PathBuf)]) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"openidea-local-subtree-v1\0");
    for (path, bytes, executable) in regular_files {
        hasher.update(b"f\0");
        hasher.update(path.to_string_lossy().replace('\\', "/").as_bytes());
        hasher.update(&[0, u8::from(*executable)]);
        hasher.update(&(bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
    }
    for (path, target) in symlinks {
        hasher.update(b"l\0");
        hasher.update(path.to_string_lossy().replace('\\', "/").as_bytes());
        hasher.update(b"\0");
        hasher.update(target.to_string_lossy().replace('\\', "/").as_bytes());
        hasher.update(b"\0");
    }
    format!("local-blake3:{}", hasher.finalize().to_hex())
}

pub(crate) fn scan_local_subtree(
    dir: &Path,
    max_files: usize,
    max_subtree_bytes: u64,
    noun: &str,
) -> IdeResult<FetchedSubtree> {
    if !dir.is_dir() {
        return Err(IdeError::not_found(format!("Directory {} does not exist", dir.display())));
    }
    let mut files = Vec::new();
    let mut scan_warnings = Vec::new();
    let mut regular_files = Vec::new();
    let mut symlinks: Vec<(PathBuf, String, String)> = Vec::new();
    let mut actual_total = 0u64;

    let mut stack = vec![(dir.to_path_buf(), String::new())];
    while let Some((cur_dir, rel_prefix)) = stack.pop() {
        let mut entries: Vec<_> = std::fs::read_dir(&cur_dir)?.filter_map(Result::ok).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                return Err(IdeError::invalid(format!(
                    "{} contains a file name that is not valid UTF-8: {}",
                    capitalize(noun),
                    entry.path().display()
                )));
            };
            if name_str == ".git" || name_str == "node_modules" || name_str == "target" {
                continue;
            }
            let rel_str = if rel_prefix.is_empty() { name_str.to_owned() } else { format!("{rel_prefix}/{name_str}") };
            let rel_path = validate_rel_skill_file(&rel_str)?;
            let full = entry.path();
            let meta = std::fs::symlink_metadata(&full)?;
            if (meta.file_type().is_symlink() || meta.file_type().is_file())
                && regular_files.len() + symlinks.len() >= max_files
            {
                return Err(IdeError::invalid(format!("{} exceeds maximum of {max_files} files", capitalize(noun))));
            }
            if meta.file_type().is_symlink() {
                let target_raw = std::fs::read_link(&full)?.to_string_lossy().replace('\\', "/");
                symlinks.push((rel_path, rel_str.clone(), target_raw));
                files.push(RemoteSkillFile { path: rel_str, size: 0, executable: false, symlink: true });
                continue;
            }
            if meta.file_type().is_dir() {
                stack.push((full, rel_str));
                continue;
            }
            if !meta.file_type().is_file() {
                continue;
            }
            if meta.len() > MAX_SINGLE_BLOB_BYTES {
                return Err(IdeError::invalid(format!(
                    "File {rel_str:?} exceeds {} MiB size cap",
                    MAX_SINGLE_BLOB_BYTES >> 20
                )));
            }
            let bytes = std::fs::read(&full)?;
            actual_total = actual_total.saturating_add(bytes.len() as u64);
            if actual_total > max_subtree_bytes {
                return Err(IdeError::invalid(format!(
                    "{} exceeds {} MiB size cap",
                    capitalize(noun),
                    max_subtree_bytes >> 20
                )));
            }
            #[cfg(unix)]
            let is_exec_mode = {
                use std::os::unix::fs::PermissionsExt;
                meta.permissions().mode() & 0o111 != 0
            };
            #[cfg(not(unix))]
            let is_exec_mode = false;
            let has_shebang = bytes.starts_with(b"#!");
            let is_script_path = is_executable_or_script_path(&rel_path);
            if is_exec_mode || has_shebang || is_script_path {
                let reason = if is_exec_mode {
                    "executable file mode"
                } else if has_shebang {
                    "script with `#!` interpreter header"
                } else {
                    "bundled script or native binary"
                };
                scan_warnings.push(SkillScanWarning {
                    kind: SkillScanWarningKind::ExecutableScript,
                    file: rel_str.clone(),
                    message: format!("Contains {reason}"),
                });
            }
            if let Ok(text) = std::str::from_utf8(&bytes) {
                scan_hidden_unicode(&rel_str, text, &mut scan_warnings);
                if rel_str == "SKILL.md" || rel_str.ends_with("/SKILL.md") {
                    for tool in frontmatter_shell_tools(text) {
                        scan_warnings.push(SkillScanWarning {
                            kind: SkillScanWarningKind::AllowedToolsShell,
                            file: rel_str.clone(),
                            message: format!("`allowed-tools` grants shell/command execution (`{tool}`)"),
                        });
                    }
                }
            }
            files.push(RemoteSkillFile {
                path: rel_str,
                size: bytes.len() as u64,
                executable: is_exec_mode || has_shebang,
                symlink: false,
            });
            regular_files.push((rel_path, bytes, is_exec_mode));
        }
    }

    files.sort_by(|a, b| a.path.cmp(&b.path));
    regular_files.sort_by(|a, b| a.0.cmp(&b.0));

    let graph = SymlinkGraph::new(symlinks.iter().map(|(path, _, target)| (path.as_path(), target.as_str())));
    for path in regular_files.iter().map(|(p, _, _)| p).chain(symlinks.iter().map(|(p, _, _)| p)) {
        if let Some(link) = graph.symlink_ancestor(path) {
            return Err(IdeError::invalid(format!(
                "{} entry {:?} is inside symlink {link:?}",
                capitalize(noun),
                path.display().to_string()
            )));
        }
    }
    let mut in_root_symlinks = Vec::new();
    for (rel_path, rel_str, target_raw) in symlinks {
        if graph.stays_inside(&rel_path, &target_raw) {
            in_root_symlinks.push((rel_path, PathBuf::from(target_raw)));
        } else {
            scan_warnings.push(SkillScanWarning {
                kind: SkillScanWarningKind::OutOfRootSymlink,
                file: rel_str,
                message: format!("Symlink target {target_raw:?} leaves the {noun} folder (omitted on install)"),
            });
        }
    }
    in_root_symlinks.sort();

    Ok(FetchedSubtree {
        tree_sha: local_subtree_digest(&regular_files, &in_root_symlinks),
        normalized_subpath: String::new(),
        files,
        scan_warnings,
        regular_files,
        in_root_symlinks,
    })
}
