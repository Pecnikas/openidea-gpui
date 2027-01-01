//! Environments (`http-client.env.json`, `http-client.private.env.json`) and
//! `{{variable}}` substitution.
//!
//! ```json
//! { "$shared": { "version": "v1" }, "dev": { "host": "localhost:8080" } }
//! ```
//!
//! Lookup order for `{{name}}` with an environment selected: `run` overrides,
//! the private environment, the public environment, private `$shared`, public
//! `$shared`, `client.global`, file variables (`@name = …`), `request.variables`,
//! then dynamic variables. Without one: `run` overrides, `client.global`, file
//! variables, private `$shared`, public `$shared`, `request.variables`, then
//! dynamic variables. `{{var}}` inside an override value is resolved without the
//! override layer.
//! Dynamic variables (`$uuid` / `$random.uuid`, `$timestamp`, `$isoTimestamp`,
//! `$randomInt` / `$random.integer`, `$random.integer(from, to)`, `$random.float`,
//! `$random.float(from, to)`, `$random.alphabetic(length)`, `$random.alphanumeric(length)`,
//! `$random.hexadecimal(length)`, `$random.email`) are cached only for requests with pre-request
//! scripts. `$env.NAME` is a variable of the operating system.

mod dynamic;
mod files;
mod resolver;
#[cfg(test)]
mod tests;

pub(crate) use dynamic::os_variable;
use files::{
    EnvMap, SHARED, ancestors_up_to, candidate_dirs, has_any, parse_env, read_first, read_in_dir, resolve_explicit_dir,
    search_dirs,
};
pub use files::{PRIVATE_FILE, PUBLIC_FILE, environment_file, environment_file_for, environment_sources};
use ide_core::{IdeResult, IpcPath};
pub use resolver::Resolver;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

/// One parsed environment file.
#[derive(Default)]
struct EnvFile {
    variables: EnvMap,
    /// `SSLConfiguration.verifyHostCertificate` per environment, where it is written.
    verify_certificate: BTreeMap<String, bool>,
}

/// Bounding roots and optional explicit source directory for HTTP Client environment lookup.
#[derive(Debug, Default, Clone, Copy)]
pub struct EnvSearch<'a> {
    /// Open project root (also the fallback for scratch files when the scratch mount has no env files).
    pub project_root: Option<&'a Path>,
    /// Scratch or attached content-root mount containing the request file, if any.
    pub mount_root: Option<&'a Path>,
    /// Explicitly selected environment directory (must lie on the file's search path).
    pub env_dir: Option<&'a Path>,
}

/// One directory along a request file's ancestor chain that holds `http-client.env.json`
/// and/or `http-client.private.env.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct HttpEnvironmentSource {
    /// Directory containing this source's environment file(s).
    pub dir: IpcPath,
    /// Path relative to the containing mount or project root (e.g. `requests/orders/http-client.env.json`).
    pub label: String,
    /// Environment names (excluding `$shared`) from this directory alone, sorted.
    pub environments: Vec<String>,
    /// Parse or read error for this directory's environment file(s), if any.
    pub error: Option<String>,
}

/// The environment files that apply to a request file.
#[derive(Debug, Default, Clone)]
pub struct Environments {
    public: EnvMap,
    private: EnvMap,
    /// `SSLConfiguration.verifyHostCertificate` of the private file's environments.
    verify_certificate: BTreeMap<String, bool>,
}

/// Whether `file` (or its parent directory) lies inside `root`.
pub fn contains_file(root: &Path, file: &Path) -> bool {
    ancestors_up_to(Some(file), root).is_some()
}

/// Whether `value`, JSON text, is a string, a number or a boolean.
fn is_variable(value: &str) -> bool {
    matches!(value.as_bytes().first(), Some(b'"' | b'-' | b'0'..=b'9' | b't' | b'f'))
}

fn variable_definitions_in_dirs(dirs: &[PathBuf], name: &str, env: Option<&str>) -> Vec<ide_core::Location> {
    let mut keys = Vec::new();
    for file_name in [PRIVATE_FILE, PUBLIC_FILE] {
        let Some(path) = dirs.iter().map(|d| d.join(file_name)).find(|p| p.is_file()) else { continue };
        let Ok(text) = ide_vfs::load_text(&path) else { continue };
        let mut found = environment_keys(&text.text, name);
        if env.is_some() {
            // Of a key written twice, a run reads the last one.
            found.reverse();
        }
        for (key_env, range) in found {
            keys.push((key_env, ide_core::Location { path: path.clone().into(), range, uri: None }));
        }
    }
    if let Some(env) = env {
        let used = [env, SHARED].into_iter().find_map(|wanted| keys.iter().position(|(e, _)| e == wanted));
        keys = used.map(|i| keys.swap_remove(i)).into_iter().collect();
    }
    keys.into_iter().map(|(_, location)| location).collect()
}

/// Where `{{name}}` is defined in the environment files that apply to `file`: the key `name`
/// in each environment (and `$shared`) of the nearest private file, then of the nearest public
/// file — the lookup order. With `env`, only the key a request run in that environment reads.
/// Positions are 0-based lines and UTF-16 columns of the key, quotes included.
pub fn variable_definitions(
    file: &Path,
    root: Option<&Path>,
    name: &str,
    env: Option<&str>,
) -> Vec<ide_core::Location> {
    let dirs = search_dirs(Some(file), root);
    variable_definitions_in_dirs(&dirs, name, env)
}

/// Mount- and source-aware variant of [`variable_definitions`].
pub fn variable_definitions_for(
    file: &Path,
    search: EnvSearch<'_>,
    name: &str,
    env: Option<&str>,
) -> Vec<ide_core::Location> {
    let cand = candidate_dirs(Some(file), search);
    if let Some(env_dir) = search.env_dir {
        let Ok(dir) = resolve_explicit_dir(&cand.allowed_dirs, env_dir) else {
            return Vec::new();
        };
        return variable_definitions_in_dirs(&[dir.to_path_buf()], name, env);
    }
    if cand.isolated_per_dir {
        let Some(dir) = cand.dirs.iter().find(|d| has_any(d)) else {
            return Vec::new();
        };
        return variable_definitions_in_dirs(std::slice::from_ref(dir), name, env);
    }
    variable_definitions_in_dirs(&cand.dirs, name, env)
}

/// The environment and range of keys equal to `name` one level inside the top-level object (an
/// environment's variables), found by scanning the JSON text without building a value. Keys whose
/// value is not a variable (an object, an array or null) are left out.
fn environment_keys(text: &str, name: &str) -> Vec<(String, ide_core::Range)> {
    use ide_core::{Pos, Range};
    let mut found = Vec::new();
    let mut env = String::new();
    let (mut line, mut col) = (0u32, 0u32);
    let mut depth = 0usize;
    let mut chars = text.char_indices();
    // Whether a string may be a key: set after `{` or `,`.
    let mut expect_key = false;
    while let Some((from, c)) = chars.next() {
        match c {
            '"' => {
                let start = Pos::new(line, col);
                col += 1;
                let mut closing = None;
                let mut escaped = false;
                for (at, c) in chars.by_ref() {
                    col += c.len_utf16() as u32;
                    if escaped {
                        escaped = false;
                    } else if c == '\\' {
                        escaped = true;
                    } else if c == '"' {
                        closing = Some(at);
                        break;
                    }
                }
                let end = Pos::new(line, col);
                if expect_key
                    && (depth == 1 || depth == 2)
                    && let Some(to) = closing
                    && let Some(value) = text[to + 1..].trim_start().strip_prefix(':')
                    && let Ok(key) = serde_json::from_str::<String>(&text[from..=to])
                {
                    if depth == 1 {
                        env = key;
                    } else if key == name && is_variable(value.trim_start()) {
                        found.push((env.clone(), Range { start, end }));
                    }
                }
                expect_key = false;
                continue;
            }
            '{' | '[' => {
                depth += 1;
                expect_key = c == '{';
            }
            '}' | ']' => depth = depth.saturating_sub(1),
            ',' => expect_key = true,
            ':' => expect_key = false,
            '\n' => {
                line += 1;
                col = 0;
                continue;
            }
            _ => {}
        }
        col += c.len_utf16() as u32;
    }
    found
}

impl Environments {
    /// Only the private file configures TLS: a shared file must not turn a check off for everyone.
    fn new(public: EnvFile, private: EnvFile) -> Self {
        Self { public: public.variables, private: private.variables, verify_certificate: private.verify_certificate }
    }

    /// Whether requests run in `env` check the server's certificate: `verifyHostCertificate` of
    /// the environment, else of `$shared`, else on.
    pub fn verifies_certificate(&self, env: Option<&str>) -> bool {
        env.and_then(|env| self.verify_certificate.get(env))
            .or_else(|| self.verify_certificate.get(SHARED))
            .copied()
            .unwrap_or(true)
    }

    pub fn load(file: Option<&Path>, root: Option<&Path>) -> IdeResult<Self> {
        Self::load_with_budget(file, root, &Default::default())
    }

    pub fn load_for(file: Option<&Path>, search: EnvSearch<'_>) -> IdeResult<Self> {
        Self::load_for_with_budget(file, search, &Default::default())
    }

    pub(crate) fn load_in_dir(dir: &Path, budget: &crate::script::budget::Budget) -> IdeResult<Self> {
        Ok(Self::new(read_in_dir(dir, PUBLIC_FILE, budget)?, read_in_dir(dir, PRIVATE_FILE, budget)?))
    }

    pub(crate) fn load_with_budget(
        file: Option<&Path>,
        root: Option<&Path>,
        budget: &crate::script::budget::Budget,
    ) -> IdeResult<Self> {
        let dirs = search_dirs(file, root);
        Ok(Self::new(read_first(&dirs, PUBLIC_FILE, budget)?, read_first(&dirs, PRIVATE_FILE, budget)?))
    }

    pub(crate) fn load_for_with_budget(
        file: Option<&Path>,
        search: EnvSearch<'_>,
        budget: &crate::script::budget::Budget,
    ) -> IdeResult<Self> {
        let cand = candidate_dirs(file, search);
        if let Some(env_dir) = search.env_dir {
            let dir = resolve_explicit_dir(&cand.allowed_dirs, env_dir)?;
            return Self::load_in_dir(dir, budget);
        }
        if cand.isolated_per_dir {
            let Some(dir) = cand.dirs.iter().find(|d| has_any(d)) else {
                return Ok(Self::default());
            };
            return Self::load_in_dir(dir, budget);
        }
        Ok(Self::new(read_first(&cand.dirs, PUBLIC_FILE, budget)?, read_first(&cand.dirs, PRIVATE_FILE, budget)?))
    }

    pub fn from_json(public: &str, private: &str) -> IdeResult<Self> {
        let p = |s: &str| if s.trim().is_empty() { Ok(EnvFile::default()) } else { parse_env(s) };
        Ok(Self::new(p(public)?, p(private)?))
    }

    /// Environment names (excluding `$shared`), sorted.
    pub fn names(&self) -> Vec<String> {
        let set: BTreeSet<&String> = self.public.keys().chain(self.private.keys()).filter(|k| *k != SHARED).collect();
        set.into_iter().cloned().collect()
    }

    /// Variables of `env` merged in lookup order (first wins).
    pub fn variables(&self, env: Option<&str>) -> HashMap<String, String> {
        let mut out = HashMap::new();
        let mut layer = |m: Option<&BTreeMap<String, String>>| {
            for (k, v) in m.into_iter().flatten() {
                out.entry(k.clone()).or_insert_with(|| v.clone());
            }
        };
        if let Some(env) = env {
            layer(self.private.get(env));
            layer(self.public.get(env));
        }
        layer(self.private.get(SHARED));
        layer(self.public.get(SHARED));
        out
    }
}
