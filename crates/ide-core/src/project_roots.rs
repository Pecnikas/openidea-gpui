//! Shared filesystem rules for discovering builds and resolving their owners.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

pub const SEARCH_DEPTH: usize = 3;

/// Folders that hold dependencies or build output rather than the project's own builds: hidden
/// folders (`.build`, `.git`), package checkouts (`node_modules`, `SourcePackages`, `Pods`,
/// `Carthage`) and build products (`target`, `build`, `DerivedData`, …).
pub fn is_skipped_dir(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "node_modules"
                | "target"
                | "build"
                | "dist"
                | "vendor"
                | "out"
                | "bin"
                | "obj"
                | "venv"
                | "SourcePackages"
                | "Pods"
                | "Carthage"
                | "DerivedData"
        )
}

pub fn children(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut dirs: Vec<_> = entries
        .flatten()
        .filter(|entry| {
            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                return false;
            }
            !is_skipped_dir(&entry.file_name().to_string_lossy())
        })
        .map(|entry| entry.path())
        .collect();
    dirs.sort();
    dirs
}

pub fn discover(root: &Path, markers: &[&str]) -> Vec<PathBuf> {
    discover_matching(root, SEARCH_DEPTH, true, |dir| markers.iter().any(|marker| dir.join(marker).is_file()))
}

pub fn discover_skipping(root: &Path, markers: &[&str], skip_dir: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    discover_matching_skipping(root, SEARCH_DEPTH, true, &crate::CancellationToken::new(), skip_dir, |dir| {
        markers.iter().any(|marker| dir.join(marker).is_file())
    })
}

/// Whether `dir` is a linked Git worktree: its `.git` is a file pointing at a gitdir with a
/// `commondir` (or, when that gitdir is unavailable, at `…/worktrees/<name>`). Java build
/// discovery treats it as a copy of the project. Submodules (`…/modules/<name>`) and regular
/// repositories (a `.git` directory) remain discoverable.
pub fn is_linked_worktree(dir: &Path) -> bool {
    let git = dir.join(".git");
    if !git.is_file() {
        return false;
    }
    let Ok(text) = std::fs::read_to_string(&git) else { return false };
    let Some(gitdir) = text.lines().find_map(|line| line.strip_prefix("gitdir:")).map(str::trim) else {
        return false;
    };
    let gitdir = dir.join(gitdir);
    if gitdir.is_dir() {
        return gitdir.join("commondir").is_file();
    }
    gitdir.parent().and_then(Path::file_name).is_some_and(|name| name == "worktrees")
}

/// The existing gitdir that the `.git` file in `dir` names.
fn gitfile_dir(dir: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(dir.join(".git")).ok()?;
    let raw = text.lines().find_map(|line| line.strip_prefix("gitdir:"))?.trim();
    if raw.is_empty() {
        return None;
    }
    let target = Path::new(raw);
    let gitdir = if target.is_absolute() { target.to_path_buf() } else { dir.join(target) };
    gitdir.is_dir().then_some(gitdir)
}

/// The Git directory that holds what all checkouts of the repository at `dir` share.
pub fn repository_git_dir(dir: &Path) -> Option<PathBuf> {
    let git = dir.join(".git");
    if git.is_dir() { Some(git) } else { worktree_common_dir(dir).or_else(|| gitfile_dir(dir)) }
}

/// The common `.git` directory of the repository a linked worktree in `dir` belongs to.
/// `None` when the gitdir target is unavailable, so the owning repository cannot be told.
fn worktree_common_dir(dir: &Path) -> Option<PathBuf> {
    let gitdir = gitfile_dir(dir)?;
    let common_raw = std::fs::read_to_string(gitdir.join("commondir")).ok()?;
    let common_raw = common_raw.trim();
    if common_raw.is_empty() {
        return None;
    }
    let common = Path::new(common_raw);
    Some(if common.is_absolute() { common.to_path_buf() } else { gitdir.join(common) })
}

/// Whether `dir` is a linked worktree below the opened `root` that belongs to a repository that
/// itself lives inside `root` (placed inside that repository or in a container subfolder).
/// Such worktrees are copies of an in-tree checkout and are pruned from discovery. Worktrees
/// whose main checkout lies outside `root` are independent projects: a folder collecting
/// sibling worktrees of different repositories stays fully discoverable (#11173).
pub fn is_nested_worktree(root: &Path, dir: &Path) -> bool {
    if dir == root || !is_linked_worktree(dir) {
        return false;
    }
    let Some(common) = worktree_common_dir(dir) else { return true };
    let canon_root = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let canon_common = dunce::canonicalize(&common).unwrap_or(common);
    let Some(main_repo) = canon_common.parent() else { return true };
    if !main_repo.starts_with(&canon_root) {
        return false;
    }
    let canon_dir = dunce::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    if canon_dir.starts_with(main_repo) {
        return true;
    }
    let Ok(rel) = dir.strip_prefix(root) else { return true };
    rel.components().count() > 1
}

/// The opened folder may itself be a worktree. Only prune nested checkouts: linked worktrees
/// of a repository that itself lives inside the opened folder, not top-level sibling
/// worktrees whose main checkout lies elsewhere (#11173).
pub fn discover_jvm(root: &Path, markers: &[&str], skip_dir: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    discover_skipping(root, markers, |dir| skip_dir(dir) || is_nested_worktree(root, dir))
}

pub fn discover_matching(
    root: &Path,
    max_depth: usize,
    stop_at_match: bool,
    marked: impl Fn(&Path) -> bool,
) -> Vec<PathBuf> {
    discover_matching_cancellable(root, max_depth, stop_at_match, &crate::CancellationToken::new(), marked)
}

pub fn discover_matching_cancellable(
    root: &Path,
    max_depth: usize,
    stop_at_match: bool,
    cancel: &crate::CancellationToken,
    marked: impl Fn(&Path) -> bool,
) -> Vec<PathBuf> {
    discover_matching_skipping(root, max_depth, stop_at_match, cancel, |_| false, marked)
}

pub fn discover_matching_skipping(
    root: &Path,
    max_depth: usize,
    stop_at_match: bool,
    cancel: &crate::CancellationToken,
    skip_dir: impl Fn(&Path) -> bool,
    marked: impl Fn(&Path) -> bool,
) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = pending.pop() {
        if cancel.is_cancelled() {
            break;
        }
        if dir != root && skip_dir(&dir) {
            continue;
        }
        if marked(&dir) {
            found.push(dir.clone());
            if stop_at_match {
                continue;
            }
        }
        // A source folder may itself be a build root (e.g. src/pom.xml), even below the depth
        // limit; its sources are then never searched. Otherwise it may group projects
        // (src/api, src/services/web) and is searched like any folder, except its source sets.
        let source = dir.join("src");
        let source_root = source.is_dir() && !source.is_symlink() && !skip_dir(&source) && marked(&source);
        if source_root {
            found.push(source);
        }
        if depth < max_depth {
            let in_source = depth > 0 && dir.ends_with("src");
            pending.extend(
                children(&dir)
                    .into_iter()
                    .rev()
                    .filter(|child| !(source_root && child.ends_with("src")))
                    .filter(|child| !(in_source && (child.ends_with("main") || child.ends_with("test"))))
                    .filter(|child| !skip_dir(child))
                    .map(|child| (child, depth + 1)),
            );
        }
    }
    found.sort();
    found.dedup();
    found
}

/// Expands workspace member patterns: `dir`, `dir/*`, `dir/v?/web`; `dir/**` goes one level deep. `!dir` leaves
/// folders out.
pub fn expand_members(root: &Path, patterns: &[String], marker: &str) -> Vec<PathBuf> {
    let patterns = || patterns.iter().map(|p| p.trim());
    let expand = |pattern: &str| {
        let pattern = pattern.trim_start_matches("./").trim_end_matches('/');
        let mut dirs = if pattern.is_empty() { Vec::new() } else { vec![root.to_path_buf()] };
        for part in pattern.split('/') {
            dirs = if part.contains(['*', '?']) {
                let named = |d: &PathBuf| {
                    let name = d.file_name().map(|n| n.to_string_lossy().chars().collect::<Vec<_>>());
                    name.is_some_and(|name| wildcard(&part.chars().collect::<Vec<_>>(), &name))
                };
                dirs.iter().flat_map(|d| children(d)).filter(named).collect()
            } else {
                dirs.into_iter().map(|d| d.join(part)).collect()
            };
        }
        dirs
    };
    let excluded: HashSet<PathBuf> = patterns().filter_map(|p| p.strip_prefix('!')).flat_map(expand).collect();
    let mut dirs: Vec<PathBuf> = patterns().filter(|p| !p.starts_with('!')).flat_map(expand).collect();
    let mut seen = HashSet::new();
    dirs.retain(|d| !excluded.contains(d) && seen.insert(d.clone()) && d.join(marker).is_file());
    dirs
}

/// Whether `name` matches `pattern`, where `*` stands for any text and `?` for one character.
fn wildcard(pattern: &[char], name: &[char]) -> bool {
    // The last `*`, and how much of the name it has taken so far.
    let (mut p, mut n, mut star) = (0, 0, None);
    while n < name.len() {
        if pattern.get(p) == Some(&'*') {
            star = Some((p, n));
            p += 1;
        } else if pattern.get(p).is_some_and(|c| *c == '?' || *c == name[n]) {
            (p, n) = (p + 1, n + 1);
        } else if let Some((at, taken)) = star {
            star = Some((at, taken + 1));
            (p, n) = (at + 1, taken + 1);
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

pub fn node_workspace_members(root: &Path) -> Vec<PathBuf> {
    let package = std::fs::read(root.join("package.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .unwrap_or_default();
    expand_members(root, &node_workspace_patterns(root, &package), "package.json")
}

fn node_workspace_patterns(root: &Path, pkg: &serde_json::Value) -> Vec<String> {
    let mut patterns: Vec<String> = Vec::new();
    let ws = pkg.get("workspaces");
    let list = ws
        .and_then(serde_json::Value::as_array)
        .or_else(|| ws.and_then(|w| w.get("packages")).and_then(serde_json::Value::as_array));
    if let Some(list) = list {
        patterns.extend(list.iter().filter_map(serde_json::Value::as_str).map(str::to_owned));
    }
    if let Ok(yaml) = std::fs::read_to_string(root.join("pnpm-workspace.yaml")) {
        patterns.extend(pnpm_packages(&yaml));
    }
    // Only a `!` before the whole pattern excludes: `{!a,b}` takes `b` alone.
    patterns
        .iter()
        .flat_map(|p| expand_braces(p).into_iter().filter(|glob| glob.starts_with('!') == p.starts_with('!')))
        .collect()
}

/// The `packages` items of `pnpm-workspace.yaml` (pnpm also keeps its settings there).
fn pnpm_packages(yaml: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut lines = yaml.lines();
    while let Some(line) = lines.next() {
        let Some(rest) = line.strip_prefix("packages:") else { continue };
        let mut rest = rest.trim_start().to_owned();
        for line in lines.by_ref() {
            let text = line.trim();
            if text.is_empty() || text.starts_with('#') {
                continue;
            }
            if rest.starts_with('[') {
                rest.push('\n');
                rest.push_str(line);
            } else if !line.starts_with([' ', '\t', '-', '[']) {
                break;
            } else if text.starts_with('[') {
                rest = text.to_owned();
            } else if let Some(item) = text.strip_prefix('-') {
                let item = item.split(" #").next().unwrap_or_default().trim().trim_matches(['"', '\'']);
                items.push(item.to_owned());
            }
        }
        if let Some(list) = rest.strip_prefix('[') {
            items = flow_items(list);
        }
        break;
    }
    items
}

/// The items of the flow list (`[a, 'b']`) whose `[` is before `text`; none while it is unclosed.
fn flow_items(text: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut item = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' | '\'' if item.trim().is_empty() => item = chars.by_ref().take_while(|next| *next != c).collect(),
            '#' if item.is_empty() || item.ends_with(char::is_whitespace) => {
                while chars.next_if(|next| *next != '\n').is_some() {}
            }
            ',' | ']' => {
                let done = std::mem::take(&mut item);
                items.extend(Some(done.trim().to_owned()).filter(|done| !done.is_empty()));
                if c == ']' {
                    return items;
                }
            }
            _ => item.push(c),
        }
    }
    Vec::new()
}

/// `glob` with its `{a,b}` groups written out, nested ones included.
fn expand_braces(glob: &str) -> Vec<String> {
    let mut globs = vec![glob.to_owned()];
    loop {
        let next: Vec<String> = globs
            .iter()
            .flat_map(|glob| {
                // An innermost group with alternatives.
                let group = glob.match_indices('}').find_map(|(end, _)| {
                    let start = glob[..end].rfind('{')?;
                    glob[start..end].contains(',').then_some((start, end))
                });
                match group {
                    Some((start, end)) => glob[start + 1..end]
                        .split(',')
                        .map(|part| format!("{}{part}{}", &glob[..start], &glob[end + 1..]))
                        .collect(),
                    None => vec![glob.clone()],
                }
            })
            .collect();
        // Each group multiplies the globs: a file with dozens of them must not hang the check.
        if next.len() == globs.len() || next.len() > 1_000 {
            return globs;
        }
        globs = next;
    }
}

/// The closest package manager declaration or lockfile, shared by build and run.
pub fn package_manager(root: &Path) -> &'static str {
    for dir in root.ancestors() {
        let package = std::fs::read(dir.join("package.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
        if let Some(pm) = package.as_ref().and_then(|p| p.get("packageManager")).and_then(|p| p.as_str()) {
            match pm.split('@').next().unwrap_or_default() {
                "pnpm" => return "pnpm",
                "yarn" => return "yarn",
                "bun" => return "bun",
                "npm" => return "npm",
                _ => {}
            }
        }
        for (marker, pm) in [
            ("pnpm-lock.yaml", "pnpm"),
            ("yarn.lock", "yarn"),
            ("bun.lock", "bun"),
            ("bun.lockb", "bun"),
            ("package-lock.json", "npm"),
        ] {
            if dir.join(marker).is_file() {
                return pm;
            }
        }
    }
    "npm"
}

pub fn resolve(root: &Path, path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in root.join(path).components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir if out.file_name().is_some() => {
                out.pop();
            }
            component => out.push(component),
        }
    }
    out
}

pub fn relative(root: &Path, path: &Path) -> PathBuf {
    let path = resolve(root, path);
    path.strip_prefix(resolve(root, Path::new(""))).unwrap_or(&path).to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_manager_declarations_are_shared_by_build_and_run() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("pnpm-lock.yaml"), "").unwrap();
        let child = temp.path().join("packages/web");
        std::fs::create_dir_all(&child).unwrap();
        assert_eq!(package_manager(&child), "pnpm");
        std::fs::write(child.join("package.json"), r#"{"packageManager":"yarn@4.0"}"#).unwrap();
        assert_eq!(package_manager(&child), "yarn");
    }

    #[test]
    fn discovery_has_one_depth_boundary_and_exclusion_policy_for_all_families() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let markers = [
            "package.json",
            "Cargo.toml",
            "go.mod",
            "pom.xml",
            "build.gradle.kts",
            "pyproject.toml",
            "composer.json",
            "Gemfile",
            "CMakeLists.txt",
            "project.godot",
            "deno.json",
            "Makefile",
            "justfile",
        ];
        for marker in markers {
            for dir in [
                "apps/one",
                "services/backend/two",
                "src",
                "a/b/c/src",
                "too/deep/to/find",
                "node_modules/ignored",
                "target/ignored",
                "build/ignored",
                "vendor/ignored",
                ".hidden",
                "src/ignored",
            ] {
                let path = root.join(dir).join(marker);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, "").unwrap();
            }
            assert_eq!(
                discover(root, &[marker]),
                ["a/b/c/src", "apps/one", "services/backend/two", "src"].map(|dir| root.join(dir))
            );
        }
        std::fs::write(root.join("Cargo.toml"), "").unwrap();
        assert_eq!(discover(root, &["Cargo.toml"]), [root]);
    }

    #[test]
    fn discovery_finds_projects_grouped_in_src() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        for file in [
            "package.json",
            "src/api/build.gradle.kts",
            "src/web/package.json",
            "src/web/e2e/package.json",
            "src/web/src/app/package.json",
            "src/services/mail/package.json",
            "src/main/package.json",
            "src/test/resources/sample/build.gradle.kts",
            "a/b/src/deep/package.json",
        ] {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        assert_eq!(discover(root, &["build.gradle.kts"]), [root.join("src/api")]);
        let packages = |skip: &str| {
            let cancel = crate::CancellationToken::new();
            let skip = root.join(skip);
            discover_matching_skipping(
                root,
                SEARCH_DEPTH,
                false,
                &cancel,
                |dir| dir == skip,
                |dir| dir.join("package.json").is_file(),
            )
        };
        assert_eq!(packages("none"), ["", "src/services/mail", "src/web", "src/web/e2e"].map(|dir| root.join(dir)));
        assert_eq!(packages("src/web"), ["", "src/services/mail"].map(|dir| root.join(dir)));
    }

    #[cfg(unix)]
    #[test]
    fn discovery_never_follows_directory_symlinks() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir(temp.path().join("real")).unwrap();
        std::fs::write(temp.path().join("real/go.mod"), "").unwrap();
        std::os::unix::fs::symlink(temp.path().join("real"), temp.path().join("alias")).unwrap();
        assert_eq!(discover(temp.path(), &["go.mod"]), [temp.path().join("real")]);
    }

    #[test]
    fn paths_keep_component_boundaries_and_external_roots() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        assert_eq!(relative(&root, &root.join("apps/../api")), Path::new("api"));
        assert_eq!(relative(&root, &temp.path().join("workspace-other")), temp.path().join("workspace-other"));
        assert_eq!(resolve(&root, Path::new("./api/../web")), root.join("web"));
    }
}

#[cfg(test)]
mod linked_worktree_tests {
    use super::{discover_jvm, is_linked_worktree, node_workspace_members, pnpm_packages};
    use std::path::PathBuf;

    /// Fabricates the gitdir wiring of a linked worktree the way Git writes it: the worktree's
    /// `.git` file points at `<main>/.git/worktrees/<name>`, whose `commondir` names
    /// `<main>/.git` relative to that gitdir.
    fn link_worktree(worktree: &std::path::Path, main: &std::path::Path) {
        std::fs::create_dir_all(worktree).unwrap();
        let name = main.join(".git").join("worktrees").join(worktree.file_name().unwrap());
        std::fs::create_dir_all(&name).unwrap();
        std::fs::write(name.join("commondir"), "../../../.git").unwrap();
        std::fs::write(worktree.join(".git"), format!("gitdir: {}\n", name.canonicalize().unwrap().display())).unwrap();
        std::fs::create_dir_all(worktree.join("src")).unwrap();
        std::fs::write(worktree.join("pom.xml"), "<project/>").unwrap();
    }

    #[test]
    fn discovery_keeps_sibling_worktrees_of_repositories_outside_the_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        for main in ["proj-a", "proj-b"] {
            std::fs::create_dir_all(root.join(main).join(".git/worktrees")).unwrap();
        }
        // A project folder collecting sibling worktrees of different repositories (#11173).
        let container = root.join("container");
        std::fs::create_dir_all(&container).unwrap();
        let wt_a = container.join("wt-a");
        let wt_b = container.join("wt-b");
        link_worktree(&wt_a, &root.join("proj-a"));
        link_worktree(&wt_b, &root.join("proj-b"));
        let found = discover_jvm(&container, &["pom.xml"], |_| false);
        assert_eq!(found, vec![wt_a.clone(), wt_b.clone()], "outside worktrees stay discoverable");
    }

    #[test]
    fn discovery_still_prunes_worktrees_of_a_repository_inside_the_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        let nested = root.join("nested");
        std::fs::create_dir_all(nested.join(".git/worktrees")).unwrap();
        std::fs::write(nested.join("pom.xml"), "<project/>").unwrap();
        // A worktree directly inside the repository and one in a container subfolder.
        let inside = nested.join("wt-inside");
        let wts = root.join("worktrees");
        std::fs::create_dir_all(&wts).unwrap();
        let contained = wts.join("wt-nested");
        link_worktree(&inside, &nested);
        link_worktree(&contained, &nested);
        let found = discover_jvm(&root, &["pom.xml"], |_| false);
        assert_eq!(found, vec![nested.clone()], "only the repository's own build is discovered");
    }

    #[test]
    fn tells_linked_worktrees_from_submodules_and_repositories() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for dir in ["repo/.git/worktrees/wt", "repo/.git/modules/lib", "repo/wt", "repo/lib", "repo/gone", "plain/.git"]
        {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::write(root.join("repo/.git/worktrees/wt/commondir"), "../..").unwrap();
        std::fs::write(root.join("repo/wt/.git"), "gitdir: ../.git/worktrees/wt\n").unwrap();
        std::fs::write(root.join("repo/lib/.git"), "gitdir: ../.git/modules/lib\n").unwrap();
        std::fs::write(root.join("repo/gone/.git"), "gitdir: /nowhere/.git/worktrees/gone\n").unwrap();
        assert!(is_linked_worktree(&root.join("repo/wt")));
        assert!(is_linked_worktree(&root.join("repo/gone")));
        assert!(!is_linked_worktree(&root.join("repo/lib")));
        assert!(!is_linked_worktree(&root.join("plain")));
        assert!(!is_linked_worktree(&root.join("repo")));
    }

    #[test]
    fn pnpm_members_come_from_every_way_to_write_the_list() {
        assert_eq!(
            pnpm_packages("packages: ['packages/*', \"apps/web\", libs/*]\n"),
            ["packages/*", "apps/web", "libs/*"]
        );
        let lines = [
            "catalog: { react: ^19.0.0 }",
            "packages: # members",
            "  [",
            "    'packages/{a,b}', # one, two ]",
            "    my apps/* # three, four",
            "    , '!packages/#old',",
            "  ]",
            "onlyBuiltDependencies: ['esbuild']",
            "",
        ];
        for end in ["\n", "\r\n"] {
            assert_eq!(pnpm_packages(&lines.join(end)), ["packages/{a,b}", "my apps/*", "!packages/#old"]);
        }
        assert!(pnpm_packages("packages: []\nonlyBuiltDependencies:\n  - esbuild\n").is_empty());
        assert!(pnpm_packages("packages: ['apps/*'\nonlyBuiltDependencies:\n  - esbuild\n").is_empty());
        assert_eq!(pnpm_packages("packages: # [old]\n  - 'apps/*' # all\n\nother:\n  - x\n"), ["apps/*"]);
    }

    #[test]
    fn workspace_members_match_brace_groups_question_marks_and_exclusions() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        for dir in ["packages/ui", "packages/web", "packages/old", "apps/v1", "apps/v10", "libs/a/core"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            std::fs::write(root.join(dir).join("package.json"), "{}").unwrap();
        }
        let members = |list: &str| {
            std::fs::write(root.join("pnpm-workspace.yaml"), format!("packages: [{list}]\n")).unwrap();
            let relative = |d: PathBuf| d.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            let mut found: Vec<String> = node_workspace_members(root).into_iter().map(relative).collect();
            found.sort();
            found.join(" ")
        };
        assert_eq!(members("'packages/{ui,web}'"), "packages/ui packages/web");
        assert_eq!(members("'{apps,packages/{ui,web}}/', libs/*/core"), "libs/a/core packages/ui packages/web");
        assert_eq!(members("apps/v?"), "apps/v1");
        assert_eq!(members("'packages/*', '!packages/{old,web}'"), "packages/ui");
        assert_eq!(members("'packages/*', '{!packages/web,apps/v1}'"), "apps/v1 packages/old packages/ui packages/web");
        assert_eq!(members(&format!("'packages/ui', '{}'", "{a,b}".repeat(40))), "packages/ui");
    }
}
