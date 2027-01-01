//! Which environment files apply, and reading them.

use super::{EnvFile, EnvSearch, Environments, HttpEnvironmentSource, is_variable};
use ide_core::{IdeError, IdeResult};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

pub const PUBLIC_FILE: &str = "http-client.env.json";

pub const PRIVATE_FILE: &str = "http-client.private.env.json";

pub(super) const SHARED: &str = "$shared";

pub(super) type EnvMap = BTreeMap<String, BTreeMap<String, String>>;

/// The environment object of the private file that configures TLS.
const SSL_CONFIGURATION: &str = "SSLConfiguration";

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else if !out.has_root() {
                    out.push(comp.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn canonicalize_best_effort(path: &Path) -> PathBuf {
    let norm = lexical_normalize(path);
    let mut cur = norm.as_path();
    let mut tail = Vec::new();
    loop {
        if let Ok(canon) = dunce::canonicalize(cur) {
            let mut out = canon;
            for part in tail.into_iter().rev() {
                out.push(part);
            }
            return out;
        }
        let Some(name) = cur.file_name() else {
            return norm;
        };
        tail.push(name.to_os_string());
        match cur.parent() {
            Some(p) if !p.as_os_str().is_empty() => cur = p,
            _ => return norm,
        }
    }
}

fn same_dir(a: &Path, b: &Path) -> bool {
    let na = lexical_normalize(a);
    let nb = lexical_normalize(b);
    na == nb || canonicalize_best_effort(&na) == canonicalize_best_effort(&nb)
}

fn walk_up_to(mut dir: PathBuf, stop: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    loop {
        let done = dir == stop;
        dirs.push(dir.clone());
        if done {
            break;
        }
        match dir.parent() {
            Some(p) => dir = p.to_path_buf(),
            None => break,
        }
    }
    dirs
}

/// Ancestor directories from `file.parent()` up to and including `root`, plus the normalized `root`.
pub(super) fn ancestors_up_to(file: Option<&Path>, root: &Path) -> Option<(Vec<PathBuf>, PathBuf)> {
    let file_dir = file.and_then(Path::parent)?;
    let norm_dir = lexical_normalize(file_dir);
    let norm_root = lexical_normalize(root);
    if norm_dir.starts_with(&norm_root) {
        return Some((walk_up_to(norm_dir, &norm_root), norm_root));
    }
    let canon_dir = canonicalize_best_effort(&norm_dir);
    let canon_root = canonicalize_best_effort(&norm_root);
    if canon_dir.starts_with(&canon_root) {
        return Some((walk_up_to(canon_dir, &canon_root), canon_root));
    }
    None
}

fn has_public(dir: &Path) -> bool {
    dir.join(PUBLIC_FILE).is_file()
}

fn has_private(dir: &Path) -> bool {
    dir.join(PRIVATE_FILE).is_file()
}

pub(super) fn has_any(dir: &Path) -> bool {
    has_public(dir) || has_private(dir)
}

fn rel_label(dir: &Path, label_root: &Path, file_name: &str) -> String {
    let rel =
        lexical_normalize(dir).strip_prefix(lexical_normalize(label_root)).ok().map(Path::to_path_buf).or_else(|| {
            canonicalize_best_effort(dir).strip_prefix(canonicalize_best_effort(label_root)).ok().map(Path::to_path_buf)
        });
    let mut parts: Vec<String> = rel
        .as_deref()
        .into_iter()
        .flat_map(Path::components)
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    parts.push(file_name.to_owned());
    parts.join("/")
}

pub(super) struct CandidateDirs {
    /// Directories to search for environment sources, nearest first.
    pub(super) dirs: Vec<PathBuf>,
    /// Directories permitted as an explicit `env_dir` target.
    pub(super) allowed_dirs: Vec<PathBuf>,
    /// Root against which source labels are computed.
    label_root: PathBuf,
    /// True when each directory is a self-contained source (never mixing public/private across dirs).
    pub(super) isolated_per_dir: bool,
}

pub(super) fn candidate_dirs(file: Option<&Path>, search: EnvSearch<'_>) -> CandidateDirs {
    if let Some(mount) = search.mount_root
        && let Some((mount_dirs, norm_mount)) = ancestors_up_to(file, mount)
    {
        if mount_dirs.iter().any(|d| has_any(d)) {
            return CandidateDirs {
                allowed_dirs: mount_dirs.clone(),
                dirs: mount_dirs,
                label_root: norm_mount,
                isolated_per_dir: true,
            };
        }
        if let Some(proj) = search.project_root
            && has_any(proj)
        {
            let norm_proj = lexical_normalize(proj);
            let mut allowed_dirs = mount_dirs;
            if !allowed_dirs.iter().any(|d| same_dir(d, &norm_proj)) {
                allowed_dirs.push(norm_proj.clone());
            }
            return CandidateDirs {
                dirs: vec![norm_proj.clone()],
                allowed_dirs,
                label_root: norm_proj,
                isolated_per_dir: true,
            };
        }
        return CandidateDirs {
            allowed_dirs: mount_dirs.clone(),
            dirs: mount_dirs,
            label_root: norm_mount,
            isolated_per_dir: true,
        };
    }

    if let Some(proj) = search.project_root
        && let Some((proj_dirs, norm_proj)) = ancestors_up_to(file, proj)
    {
        let mut pub_count = 0usize;
        let mut priv_count = 0usize;
        let mut first_pub = None;
        let mut first_priv = None;
        for (i, d) in proj_dirs.iter().enumerate() {
            if has_public(d) {
                pub_count += 1;
                first_pub.get_or_insert(i);
            }
            if has_private(d) {
                priv_count += 1;
                first_priv.get_or_insert(i);
            }
        }
        let child_public_parent_private =
            matches!((first_pub, first_priv), (Some(pub_i), Some(priv_i)) if pub_i < priv_i);
        let isolated_per_dir =
            search.env_dir.is_some() || pub_count > 1 || priv_count > 1 || child_public_parent_private;
        return CandidateDirs {
            allowed_dirs: proj_dirs.clone(),
            dirs: proj_dirs,
            label_root: norm_proj,
            isolated_per_dir,
        };
    }

    let file_dir = file.and_then(Path::parent).map(lexical_normalize);
    if let Some(dir) = file_dir {
        if has_any(&dir) {
            return CandidateDirs {
                allowed_dirs: vec![dir.clone()],
                dirs: vec![dir.clone()],
                label_root: dir,
                isolated_per_dir: true,
            };
        }
        if let Some(proj) = search.project_root {
            let norm_proj = lexical_normalize(proj);
            let mut allowed_dirs = vec![dir];
            if !allowed_dirs.iter().any(|d| same_dir(d, &norm_proj)) {
                allowed_dirs.push(norm_proj.clone());
            }
            return CandidateDirs {
                dirs: vec![norm_proj.clone()],
                allowed_dirs,
                label_root: norm_proj,
                isolated_per_dir: true,
            };
        }
        return CandidateDirs {
            allowed_dirs: vec![dir.clone()],
            dirs: vec![dir.clone()],
            label_root: dir,
            isolated_per_dir: true,
        };
    }

    if let Some(proj) = search.project_root {
        let norm_proj = lexical_normalize(proj);
        return CandidateDirs {
            allowed_dirs: vec![norm_proj.clone()],
            dirs: vec![norm_proj.clone()],
            label_root: norm_proj,
            isolated_per_dir: true,
        };
    }

    CandidateDirs { dirs: Vec::new(), allowed_dirs: Vec::new(), label_root: PathBuf::new(), isolated_per_dir: true }
}

/// Folders searched for env files: the request file's folder and its
/// ancestors up to (and including) `root`; `root` itself when the file is outside it.
pub(super) fn search_dirs(file: Option<&Path>, root: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(mut dir) = file.and_then(Path::parent) {
        loop {
            dirs.push(dir.to_path_buf());
            if root.is_none_or(|r| dir == r || !dir.starts_with(r)) {
                break;
            }
            match dir.parent() {
                Some(p) => dir = p,
                None => break,
            }
        }
    }
    if let Some(r) = root
        && !dirs.iter().any(|d| d == r)
    {
        dirs.push(r.to_path_buf());
    }
    dirs
}

pub(super) fn parse_env(text: &str) -> IdeResult<EnvFile> {
    use serde_json::value::RawValue;

    let invalid = |e| IdeError::invalid(format!("invalid environment file: {e}"));
    // Editors on Windows (Notepad) save UTF-8 with a byte order mark, which serde_json rejects.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let value: Box<RawValue> = serde_json::from_str(text).map_err(invalid)?;
    let mut out = EnvFile::default();
    if !value.get().starts_with('{') {
        return Ok(out);
    }
    let envs: BTreeMap<String, Box<RawValue>> = serde_json::from_str(value.get()).map_err(invalid)?;
    for (env, vars) in envs {
        if !vars.get().starts_with('{') {
            continue;
        }
        let vars: BTreeMap<String, Box<RawValue>> = serde_json::from_str(vars.get()).map_err(invalid)?;
        let mut map = BTreeMap::new();
        for (k, v) in vars {
            let raw = v.get();
            if k == SSL_CONFIGURATION
                && let Ok(ssl) = serde_json::from_str::<serde_json::Value>(raw)
                && let Some(verify) = ssl.get("verifyHostCertificate").and_then(serde_json::Value::as_bool)
            {
                out.verify_certificate.insert(env.clone(), verify);
            }
            let s = match raw.as_bytes().first() {
                Some(b'"') => serde_json::from_str::<String>(raw).map_err(invalid)?,
                // Keep numeric tokens: Value::Number would round decimals and large integers.
                _ if is_variable(raw) => raw.to_owned(),
                // Objects configure SSL and auth; not variables.
                _ => continue,
            };
            map.insert(k, s);
        }
        out.variables.insert(env, map);
    }
    Ok(out)
}

pub(super) fn read_in_dir(dir: &Path, name: &str, budget: &crate::script::budget::Budget) -> IdeResult<EnvFile> {
    let p = dir.join(name);
    if !p.is_file() {
        return Ok(EnvFile::default());
    }
    let bytes = budget.read_limited(&p, ide_vfs::MAX_OPEN_SIZE)?;
    let text = ide_vfs::decode_text(&bytes, None)
        .ok_or_else(|| IdeError::invalid(format!("{}: invalid environment file", p.display())))?;
    budget.check()?;
    parse_env(&text).map_err(|e| IdeError::invalid(format!("{}: {}", p.display(), e.message)))
}

/// The nearest `name` in `dirs`, decoded like the editor opens it (a BOM, UTF-16, or a
/// legacy encoding such as GBK from Notepad's ANSI), so a file that shows fine in the editor
/// is never skipped as unreadable.
pub(super) fn read_first(dirs: &[PathBuf], name: &str, budget: &crate::script::budget::Budget) -> IdeResult<EnvFile> {
    for d in dirs {
        if d.join(name).is_file() {
            return read_in_dir(d, name, budget);
        }
    }
    Ok(EnvFile::default())
}

pub(super) fn resolve_explicit_dir<'a>(allowed: &'a [PathBuf], env_dir: &Path) -> IdeResult<&'a Path> {
    allowed
        .iter()
        .find(|d| same_dir(d, env_dir))
        .map(PathBuf::as_path)
        .ok_or_else(|| IdeError::invalid("selected environment directory is outside this request's search path"))
}

/// Environment sources discovered along the ancestor chain of `file` up to its bounding root,
/// ordered nearest first.
pub fn environment_sources(file: Option<&Path>, search: EnvSearch<'_>) -> Vec<HttpEnvironmentSource> {
    let budget = crate::script::budget::Budget::default();
    let cand = candidate_dirs(file, EnvSearch { env_dir: None, ..search });
    if !cand.isolated_per_dir {
        let Some(first) = cand.dirs.iter().find(|d| has_any(d)) else {
            return Vec::new();
        };
        let file_name = if has_public(first) { PUBLIC_FILE } else { PRIVATE_FILE };
        let label = rel_label(first, &cand.label_root, file_name);
        return match read_first(&cand.dirs, PUBLIC_FILE, &budget)
            .and_then(|public| Ok(Environments::new(public, read_first(&cand.dirs, PRIVATE_FILE, &budget)?)))
        {
            Ok(envs) => vec![HttpEnvironmentSource {
                dir: first.clone().into(),
                label,
                environments: envs.names(),
                error: None,
            }],
            Err(err) => vec![HttpEnvironmentSource {
                dir: first.clone().into(),
                label,
                environments: Vec::new(),
                error: Some(err.message),
            }],
        };
    }

    cand.dirs
        .iter()
        .filter(|d| has_any(d))
        .map(|d| {
            let file_name = if has_public(d) { PUBLIC_FILE } else { PRIVATE_FILE };
            let label = rel_label(d, &cand.label_root, file_name);
            match Environments::load_in_dir(d, &budget) {
                Ok(envs) => {
                    HttpEnvironmentSource { dir: d.clone().into(), label, environments: envs.names(), error: None }
                }
                Err(err) => HttpEnvironmentSource {
                    dir: d.clone().into(),
                    label,
                    environments: Vec::new(),
                    error: Some(err.message),
                },
            }
        })
        .collect()
}

fn open_or_create_env_file(dir: &Path, name: &str) -> IdeResult<PathBuf> {
    let path = dir.join(name);
    if path.is_file() {
        return Ok(path);
    }
    std::fs::write(&path, "{\n  \"dev\": {\n    \"name\": \"value\"\n  }\n}\n")
        .map_err(|e| IdeError::internal(format!("cannot create {}: {e}", path.display())))?;
    Ok(path)
}

/// The public (or private) environment file that applies to `file`: the nearest existing one,
/// else a new one next to `file` holding a sample environment to fill in.
pub fn environment_file(file: &Path, root: Option<&Path>, private: bool) -> IdeResult<PathBuf> {
    let name = if private { PRIVATE_FILE } else { PUBLIC_FILE };
    if let Some(found) = search_dirs(Some(file), root).into_iter().map(|d| d.join(name)).find(|p| p.is_file()) {
        return Ok(found);
    }
    let dir = file.parent().ok_or_else(|| IdeError::invalid("the request file has no folder"))?;
    open_or_create_env_file(dir, name)
}

/// Mount- and source-aware variant of [`environment_file`].
pub fn environment_file_for(file: &Path, search: EnvSearch<'_>, private: bool) -> IdeResult<PathBuf> {
    let name = if private { PRIVATE_FILE } else { PUBLIC_FILE };
    let cand = candidate_dirs(Some(file), search);
    if let Some(env_dir) = search.env_dir {
        let dir = resolve_explicit_dir(&cand.allowed_dirs, env_dir)?;
        return open_or_create_env_file(dir, name);
    }
    if cand.isolated_per_dir {
        if let Some(dir) = cand.dirs.iter().find(|d| has_any(d)) {
            return open_or_create_env_file(dir, name);
        }
        let dir = file.parent().ok_or_else(|| IdeError::invalid("the request file has no folder"))?;
        return open_or_create_env_file(dir, name);
    }
    if let Some(found) = cand.dirs.iter().map(|d| d.join(name)).find(|p| p.is_file()) {
        return Ok(found);
    }
    let dir = file.parent().ok_or_else(|| IdeError::invalid("the request file has no folder"))?;
    open_or_create_env_file(dir, name)
}
