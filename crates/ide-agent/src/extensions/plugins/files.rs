//! The files of a plugin, on disk or fetched, without leaving its folder.

use crate::extensions::plugins::capabilities::hook_token_relative_path;
use crate::extensions::plugins::inspect::parse_jsonc;
use ide_core::{IdeError, IdeResult};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Component, Path, PathBuf};

/// A plugin's files as capability resolution reads them: the scanned preview, or the installed
/// folder. Both follow symlinks that stay inside the plugin, as the agents do, so preview and
/// install resolve the same capabilities.
pub(super) trait PluginFiles {
    /// The contents of `rel`, unless it is larger than [`MAX_CAPABILITY_FILE_BYTES`].
    fn read(&self, rel: &str) -> Option<Vec<u8>>;
    /// The digest of `rel`, whatever its size.
    fn digest(&self, rel: &str) -> Option<blake3::Hash>;
    /// Names in the folder `dir` (plugin-relative, `/`-separated), and whether each is a folder.
    fn list(&self, dir: &str) -> Vec<(String, bool)>;
    /// Where `rel` really is, as a key that is equal for two paths to the same place.
    fn real(&self, rel: &str) -> Option<String>;

    /// Files below `dir`, sorted.
    fn files_under(&self, dir: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut visited = 0;
        let mut queue = VecDeque::from([(dir.to_owned(), Vec::new())]);
        while let Some((dir, mut parents)) = queue.pop_front() {
            // A symlink may lead back to a folder this one is in.
            let Some(real) = self.real(&dir).filter(|real| !parents.contains(real)) else { continue };
            parents.push(real);
            let mut entries = self.list(&dir);
            entries.sort();
            for (name, is_dir) in entries {
                visited += 1;
                if visited > MAX_CAPABILITY_WALK_FILES {
                    out.sort();
                    return out;
                }
                let rel = format!("{dir}/{name}");
                if is_dir { queue.push_back((rel, parents.clone())) } else { out.push(rel) }
            }
        }
        out.sort();
        out
    }
}

pub(super) struct ScannedPluginFiles<'a> {
    files: &'a BTreeMap<String, &'a [u8]>,
    /// In-root symlinks and their targets, relative to the link's folder.
    links: BTreeMap<String, String>,
}

impl<'a> ScannedPluginFiles<'a> {
    pub(super) fn new(files: &'a BTreeMap<String, &'a [u8]>, symlinks: &[(PathBuf, PathBuf)]) -> Self {
        let text = |path: &Path| path.to_string_lossy().replace('\\', "/");
        Self { files, links: symlinks.iter().map(|(link, target)| (text(link), text(target))).collect() }
    }

    /// `rel` with every symlink on the way replaced by its target.
    fn resolve(&self, rel: &str) -> Option<String> {
        let mut pending: Vec<String> = rel.split('/').rev().map(str::to_owned).collect();
        let mut real: Vec<String> = Vec::new();
        let mut hops = 0;
        while let Some(part) = pending.pop() {
            match part.as_str() {
                "" | "." => continue,
                ".." => {
                    real.pop()?;
                    continue;
                }
                _ => real.push(part),
            }
            if let Some(target) = self.links.get(&real.join("/")) {
                hops += 1;
                if hops > 40 {
                    return None;
                }
                real.pop();
                pending.extend(target.split('/').rev().map(str::to_owned));
            }
        }
        Some(real.join("/"))
    }

    fn bytes(&self, rel: &str) -> Option<&'a [u8]> {
        self.files.get(&self.resolve(rel)?).copied()
    }
}

impl PluginFiles for ScannedPluginFiles<'_> {
    fn read(&self, rel: &str) -> Option<Vec<u8>> {
        self.bytes(rel).filter(|bytes| bytes.len() as u64 <= MAX_CAPABILITY_FILE_BYTES).map(<[u8]>::to_vec)
    }

    fn digest(&self, rel: &str) -> Option<blake3::Hash> {
        self.bytes(rel).map(blake3::hash)
    }

    fn real(&self, rel: &str) -> Option<String> {
        self.resolve(rel)
    }

    fn list(&self, dir: &str) -> Vec<(String, bool)> {
        let Some(real) = self.resolve(dir) else { return Vec::new() };
        let prefix = if real.is_empty() { real } else { format!("{real}/") };
        let mut out = BTreeMap::new();
        for rel in self.files.keys().chain(self.links.keys()) {
            let Some(rest) = rel.strip_prefix(&prefix) else { continue };
            if let Some((name, _)) = rest.split_once('/') {
                out.insert(name.to_owned(), true);
            } else if !self.links.contains_key(rel) || self.bytes(rel).is_some() {
                out.insert(rest.to_owned(), false);
            } else if let Some(target) = self.resolve(rel) {
                let inside = format!("{target}/");
                if target.is_empty() || self.files.keys().chain(self.links.keys()).any(|p| p.starts_with(&inside)) {
                    out.insert(rest.to_owned(), true);
                }
            }
        }
        out.into_iter().collect()
    }
}

pub(super) struct DiskPluginFiles<'a>(pub(super) &'a Path);

const MAX_CAPABILITY_FILE_BYTES: u64 = 1 << 20;

const MAX_CAPABILITY_WALK_FILES: usize = 2_000;

impl DiskPluginFiles<'_> {
    /// The real path of `rel` when it lies inside the plugin.
    fn resolve(&self, rel: &str) -> Option<PathBuf> {
        let rel = Path::new(rel);
        if rel.as_os_str().is_empty() || !rel.components().all(|c| matches!(c, Component::Normal(_))) {
            return None;
        }
        let root = dunce::canonicalize(self.0).ok()?;
        let real = dunce::canonicalize(root.join(rel)).ok()?;
        real.starts_with(&root).then_some(real)
    }

    fn regular_file(&self, rel: &str) -> Option<PathBuf> {
        self.resolve(rel).filter(|path| path.is_file())
    }
}

impl PluginFiles for DiskPluginFiles<'_> {
    fn read(&self, rel: &str) -> Option<Vec<u8>> {
        let path = self.regular_file(rel)?;
        let meta = std::fs::metadata(&path).ok()?;
        (meta.len() <= MAX_CAPABILITY_FILE_BYTES).then(|| std::fs::read(path).ok()).flatten()
    }

    fn digest(&self, rel: &str) -> Option<blake3::Hash> {
        let mut file = std::fs::File::open(self.regular_file(rel)?).ok()?;
        let mut hasher = blake3::Hasher::new();
        std::io::copy(&mut file, &mut hasher).ok()?;
        Some(hasher.finalize())
    }

    fn real(&self, rel: &str) -> Option<String> {
        self.resolve(rel).map(|path| path.to_string_lossy().into_owned())
    }

    fn list(&self, dir: &str) -> Vec<(String, bool)> {
        let Some(entries) = self.resolve(dir).and_then(|path| std::fs::read_dir(path).ok()) else { return Vec::new() };
        entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let name = entry.file_name().to_str()?.to_owned();
                let file_type = entry.file_type().ok()?;
                if file_type.is_symlink() {
                    let real = self.resolve(&format!("{dir}/{name}"))?;
                    return (real.is_dir() || real.is_file()).then(|| (name, real.is_dir()));
                }
                (file_type.is_dir() || file_type.is_file()).then(|| (name, file_type.is_dir()))
            })
            .collect()
    }
}

/// Component files that declare something to run but could not be read as JSON (a packaged MCP
/// server, a URL, a broken or oversized file), with the digest of what is there.
pub(super) type OpaqueFiles = BTreeMap<String, Option<blake3::Hash>>;

/// The JSON file a component declaration names. One that cannot be read is recorded in `opaque`;
/// the caller lists its name, so it needs approval too.
pub(super) fn read_component(raw: &str, files: &dyn PluginFiles, opaque: &mut OpaqueFiles) -> Option<Value> {
    let rel = hook_token_relative_path(raw.trim().trim_start_matches('/'));
    let parsed = rel
        .as_deref()
        .and_then(|rel| files.read(rel))
        .and_then(|bytes| parse_jsonc(&String::from_utf8_lossy(&bytes)).ok());
    if parsed.is_none() {
        opaque.insert(raw.trim().to_owned(), rel.and_then(|rel| files.digest(&rel)));
    }
    parsed
}

/// The component file agents read at the fixed place `rel`, if the plugin has one.
pub(super) fn read_default_component(
    rel: &str,
    files: &dyn PluginFiles,
    opaque: &mut OpaqueFiles,
    unreadable: &mut BTreeSet<String>,
) -> Option<Value> {
    files.digest(rel)?;
    let value = read_component(rel, files, opaque);
    if value.is_none() {
        unreadable.insert(rel.to_owned());
    }
    value
}

/// Resolves a local plugin/marketplace path: absolute, `~/…`, or `./`/`../` relative to the
/// project. Bare relative text (e.g. `owner/repo`) is never treated as a local path, and nothing
/// resolves against the IDE process's working directory.
pub(super) fn resolve_local_source(raw: &str, home: Option<&Path>, workspace_root: Option<&Path>) -> Option<PathBuf> {
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        return home.map(|h| h.join(rest));
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        return Some(path.to_path_buf());
    }
    let explicit_relative = ["./", "../", ".\\", "..\\"].iter().any(|prefix| raw.starts_with(prefix));
    if explicit_relative { workspace_root.map(|root| root.join(raw)) } else { None }
}

pub(super) fn contained_join(root: &Path, raw: &str) -> IdeResult<PathBuf> {
    let rel = Path::new(raw.trim());
    if rel.as_os_str().is_empty() || !rel.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(IdeError::invalid("Plugin subpath must stay inside the local root"));
    }
    Ok(root.join(rel))
}

pub(super) fn resolve_file_within(base_dir: &Path, candidate: &str) -> Option<PathBuf> {
    let clean = candidate.trim().trim_start_matches("./").trim_start_matches('/');
    if clean.is_empty() {
        return None;
    }
    let rel = Path::new(clean);
    if !rel.components().all(|c| matches!(c, Component::Normal(_))) {
        return None;
    }
    let joined = base_dir.join(rel);
    let base_canon = dunce::canonicalize(base_dir).ok()?;
    let target_canon = dunce::canonicalize(&joined).ok()?;
    (target_canon.starts_with(&base_canon) && target_canon.is_file()).then_some(joined)
}

pub(super) fn resolve_dir_within(base_dir: &Path, candidate: &str) -> Option<PathBuf> {
    let clean = candidate.trim().trim_start_matches("./").trim_matches('/');
    if clean.is_empty() || clean == "." {
        return Some(base_dir.to_path_buf());
    }
    let rel = Path::new(clean);
    if !rel.components().all(|c| matches!(c, Component::Normal(_))) {
        return None;
    }
    let joined = base_dir.join(rel);
    let base_canon = dunce::canonicalize(base_dir).ok()?;
    let target_canon = dunce::canonicalize(&joined).ok()?;
    (target_canon.starts_with(&base_canon) && target_canon.is_dir()).then_some(joined)
}

pub(super) fn sorted_dirs(parent: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(parent) else { return Vec::new() };
    let mut dirs: Vec<PathBuf> = rd.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    dirs
}

pub(super) fn sorted_files_with_exts(dir: &Path, exts: &[&str]) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut files: Vec<PathBuf> = rd
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|ext| exts.iter().any(|x| ext.eq_ignore_ascii_case(x)))
        })
        .collect();
    files.sort();
    files
}

pub(super) fn count_files_with_exts(dir: &Path, exts: &[&str]) -> u32 {
    sorted_files_with_exts(dir, exts).len() as u32
}

pub(super) fn is_rule_rel_path(rel: &str) -> bool {
    let is_rule_dir = rel.starts_with("rules/") || rel.starts_with("com.github.copilot/rules/");
    let is_ext = rel.ends_with(".md") || rel.ends_with(".mdc") || rel.ends_with(".markdown");
    (is_rule_dir && is_ext) || rel.eq_ignore_ascii_case("GEMINI.md")
}

pub(super) fn is_subagent_rel_path(rel: &str) -> bool {
    (rel.starts_with("agents/") || rel.starts_with("com.github.copilot/agents/")) && rel.ends_with(".md")
}

pub(super) fn is_command_rel_path(rel: &str) -> bool {
    (rel.starts_with("commands/") || rel.starts_with("com.github.copilot/commands/"))
        && (rel.ends_with(".md") || rel.ends_with(".toml") || rel.ends_with(".txt"))
}

pub(super) fn estimate_skill_header_tokens(markdown: &str) -> u32 {
    // Agents see a skill's frontmatter name + description in the system prompt (~60-200 tokens per skill).
    let header_chars = markdown.chars().take(600).count() as u32;
    (header_chars.saturating_add(3) / 4).max(32)
}
