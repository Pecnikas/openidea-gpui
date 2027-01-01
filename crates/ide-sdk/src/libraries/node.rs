//! The packages in `node_modules`.

use super::*;

pub(crate) fn node_groups(
    root: &Path,
    _project: &Path,
    s: &Settings,
    _cancel: &CancellationToken,
) -> Vec<LibraryGroup> {
    if !root.join("package.json").is_file() {
        return Vec::new();
    }
    let node = tool(crate::apply::node_dir(root, s), "node");
    node_libraries(root, node.as_deref())
}

/// `node_modules/<dep>` of the direct dependencies in `package.json`, and the
/// Node.js core typings (`@types/node`, from the project or the runtime's global `lib`).
pub fn node_libraries(root: &Path, node: Option<&Path>) -> Vec<LibraryGroup> {
    let manifest = std::fs::read_to_string(root.join("package.json")).unwrap_or_else(|error| {
        tracing::warn!(?root, %error, "cannot read package.json for external libraries");
        String::new()
    });
    let resolve =
        |name: &str| root.ancestors().map(|dir| dir.join("node_modules").join(name)).find(|path| path.is_dir());
    // `@types/node` is Node.js Core, not a second root of its own.
    let deps = named_roots(
        package_dependencies(&manifest)
            .into_iter()
            .filter(|d| d != "@types/node")
            .filter_map(|d| Some((d.clone(), resolve(&d)?)))
            .collect(),
    );
    let mut core: Vec<_> = resolve("@types/node").into_iter().collect();
    // npm's global folder: `<prefix>/bin/node` → `<prefix>/lib/node_modules`. On Windows `<prefix>\node.exe` →
    // `<prefix>\node_modules`, and the prefix the Node.js installer sets, `%APPDATA%\npm`.
    let runtime = node.and_then(|n| dunce::canonicalize(n).ok());
    if cfg!(windows) {
        core.extend(runtime.as_deref().and_then(Path::parent).map(|prefix| prefix.join("node_modules/@types/node")));
        core.extend(std::env::var_os("APPDATA").map(|data| Path::new(&data).join("npm/node_modules/@types/node")));
    } else if let Some(prefix) = runtime.as_deref().and_then(|n| n.parent()?.parent()) {
        core.push(prefix.join("lib/node_modules/@types/node"));
    }
    let mut core = named_roots(core.into_iter().map(|p| ("@types/node".to_owned(), p)).collect());
    core.truncate(1);
    [group("Node.js Core", "nodeCore", core), group("node_modules", "nodeModules", deps)]
        .into_iter()
        .flatten()
        .collect()
}

/// Names of the direct dependencies (all dependency kinds), sorted, deduplicated.
pub(crate) fn package_dependencies(package_json: &str) -> Vec<String> {
    let json = match serde_json::from_str::<serde_json::Value>(package_json) {
        Ok(json) => json,
        Err(error) => {
            tracing::warn!(%error, "cannot parse package.json for external libraries");
            return Vec::new();
        }
    };
    let mut names: Vec<String> = ["dependencies", "devDependencies", "optionalDependencies", "peerDependencies"]
        .iter()
        .filter_map(|k| json.get(k)?.as_object())
        .flat_map(|o| o.keys().cloned())
        .filter(|n| !n.is_empty() && !n.contains("..") && !n.starts_with('/'))
        .collect();
    names.sort();
    names.dedup();
    names
}
