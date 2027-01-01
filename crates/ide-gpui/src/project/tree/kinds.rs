//! What a row is: the kind and colour of a file or folder, packages, and the templates New offers.

use super::*;

pub(crate) fn status_colour(kind: ChangeKind, p: &theme::Palette) -> Hsla {
    match kind {
        ChangeKind::Added => p.vcs_added,
        ChangeKind::Modified | ChangeKind::Renamed => p.vcs_modified,
        ChangeKind::Deleted => p.vcs_deleted,
        ChangeKind::Untracked => p.vcs_untracked,
        ChangeKind::Ignored => p.vcs_ignored,
        ChangeKind::Conflicted => p.vcs_conflict,
    }
}

/// The build tool of the module at `dir`, from the build file a root was detected from.
fn build_tool(dir: &str, roots: &[SourceFolder]) -> Option<&'static str> {
    let prefix = if dir.is_empty() { String::new() } else { format!("{dir}/") };
    roots.iter().find_map(|r| {
        let name = r.detected_from.as_deref()?.strip_prefix(&prefix)?;
        if name == "pom.xml" {
            Some("maven")
        } else if name.starts_with("build.gradle") || name.starts_with("settings.gradle") {
            Some("gradle")
        } else {
            None
        }
    })
}

/// Generated sources inside a module's output folder (`target` for Maven, `build` for Gradle; web `outputFolderKind`).
fn generated_kind(rel: &str, roots: &[SourceFolder]) -> Option<icons::FolderKind> {
    let parts: Vec<&str> = rel.split('/').collect();
    for (i, out) in parts.iter().enumerate().take(parts.len().saturating_sub(1)) {
        let want = match *out {
            "target" => "maven",
            "build" => "gradle",
            _ => continue,
        };
        if build_tool(&parts[..i].join("/"), roots) != Some(want) {
            continue;
        }
        let path = parts[i + 1..].join("/");
        let under = |d: &str| path == d || path.starts_with(&format!("{d}/"));
        if under("generated-test-sources")
            || (under("generated") && path.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|w| w == "test"))
        {
            return Some(icons::FolderKind::GeneratedTest);
        }
        if under("generated-sources") || under("generated") {
            return Some(icons::FolderKind::Generated);
        }
    }
    None
}

/// The icon kind of a project folder from the effective roots: a marked root, a folder inside an
/// excluded one, a folder holding a build file (module, Maven root), else plain.
pub fn folder_kind(rel: &str, roots: &[SourceFolder], excluded: bool) -> icons::FolderKind {
    let inside =
        |root: &str| root.is_empty() || rel == root || rel.strip_prefix(root).is_some_and(|r| r.starts_with('/'));
    if let Some(exact) = roots.iter().find(|r| r.path == rel && !r.path.is_empty()) {
        return match exact.kind {
            // KSP / kapt output marked as a root.
            RootKind::Source | RootKind::Test if let Some(kind) = generated_kind(rel, roots) => kind,
            RootKind::Source => icons::FolderKind::Source,
            RootKind::Test => icons::FolderKind::Test,
            RootKind::Resources => icons::FolderKind::Resources,
            RootKind::TestResources => icons::FolderKind::TestResources,
            RootKind::Excluded => icons::FolderKind::Excluded,
        };
    }
    if excluded || roots.iter().any(|r| r.kind == RootKind::Excluded && !r.path.is_empty() && inside(&r.path)) {
        return icons::FolderKind::Excluded;
    }
    if let Some(kind) = generated_kind(rel, roots) {
        return kind;
    }
    if !rel.is_empty() && build_tool(rel, roots).is_some() {
        icons::FolderKind::Module
    } else {
        icons::FolderKind::Plain
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PackageKind {
    Jvm,
    Python,
}

pub(super) fn within(rel: &str, dir: &str) -> bool {
    dir.is_empty() || rel == dir || rel.strip_prefix(dir).is_some_and(|r| r.starts_with('/'))
}

/// `Jvm` inside a Java or Kotlin source or test root, `Python` inside a Python module: which package kind New offers
/// for the folder `rel` (project-tree/packages.ts `packageKindAt`).
pub fn package_kind(rel: &str, roots: &[SourceFolder]) -> Option<PackageKind> {
    let root = roots.iter().filter(|r| within(rel, &r.path)).max_by_key(|r| r.path.len());
    if root.is_some_and(|r| r.kind == RootKind::Excluded) {
        return None;
    }
    let name = |b: &str| b.rsplit('/').next().unwrap_or(b).to_owned();
    if let Some(r) = root.filter(|r| matches!(r.kind, RootKind::Source | RootKind::Test)) {
        let build = r.detected_from.as_deref().map(name).unwrap_or_default();
        let jvm_build =
            matches!(build.as_str(), "Gradle" | "pom.xml" | "build.gradle" | "build.gradle.kts" | ".classpath");
        let jvm_dir = matches!(r.path.rsplit('/').next(), Some("java" | "kotlin" | "scala" | "groovy"));
        if jvm_build || jvm_dir {
            return Some(PackageKind::Jvm);
        }
    }
    const PY_BUILD: [&str; 5] = ["pyproject.toml", "setup.py", "setup.cfg", "Pipfile", "requirements.txt"];
    let (mut python, mut other) = (None::<usize>, None::<usize>);
    for r in roots {
        let Some(from) = r.detected_from.as_deref() else { continue };
        if PY_BUILD.contains(&name(from).as_str()) {
            let dir = from.rsplit_once('/').map_or("", |(d, _)| d);
            if within(rel, dir) {
                python = python.max(Some(dir.len()));
            }
        } else if within(rel, &r.path) {
            other = other.max(Some(r.path.len()));
        }
    }
    python.filter(|p| other.is_none_or(|o| *p >= o)).map(|_| PackageKind::Python)
}

const JAVA_KEYWORDS: &str = "abstract assert boolean break byte case catch char class const continue default do double else enum extends false final finally float for goto if implements import instanceof int interface long native new null package private protected public return short static strictfp super switch synchronized this throw throws transient true try void volatile while";

const PY_KEYWORDS: &str = "False None True and as assert async await break class continue def del elif else except finally for from global if import in is lambda nonlocal not or pass raise return try while with yield";

/// The folders of a dotted package name (`com.acme.util` is `com/acme/util`), or the error shown.
pub fn package_segments(raw: &str, kind: PackageKind) -> Result<Vec<String>, String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("Name cannot be empty".into());
    }
    let keywords = if kind == PackageKind::Jvm { JAVA_KEYWORDS } else { PY_KEYWORDS };
    let ident = |s: &str| {
        let mut c = s.chars();
        let ok = |ch: char, first: bool| {
            ch == '_'
                || ch.is_ascii_alphabetic()
                || (!first && ch.is_ascii_digit())
                || (kind == PackageKind::Jvm && ch == '$')
        };
        c.next().is_some_and(|ch| ok(ch, true)) && c.all(|ch| ok(ch, false)) && !keywords.split(' ').any(|k| k == s)
    };
    let segments: Vec<String> = name.split('.').map(str::to_owned).collect();
    if segments.iter().all(|s| ident(s)) { Ok(segments) } else { Err(format!("Not a valid package name: '{name}'")) }
}

pub(super) const JVM_SOURCES: [&str; 4] = ["java", "kotlin", "scala", "groovy"];

/// A chain of folders ends at `src/main/kotlin`-style source roots: the packages below compact on their own.
pub(super) fn ends_chain(rel: &str) -> bool {
    let parts: Vec<&str> = rel.split('/').collect();
    matches!(parts.as_slice(), [.., "main" | "test", s] if JVM_SOURCES.contains(s))
}

/// The name of a compacted chain: packages below a JVM source folder join with `.`, other folders with `/`.
pub fn chain_label(names: &[String], rel_parent: &str) -> String {
    let jvm = rel_parent.split('/').any(|s| JVM_SOURCES.contains(&s));
    names.join(if jvm { "." } else { "/" })
}

/// A template's entry; a kind the project's Default test runner rules out is left out (`kind_offered`).
fn template_row(t: usize, test_runner: &str) -> MenuRow {
    use cmd::*;
    let template = &crate::project::newfile::TEMPLATES[t];
    let id = |kind: usize| NEW_TEMPLATE + t * KINDS + kind;
    match template.kinds {
        [_] => MenuRow::item(id(0), template.name),
        kinds => MenuRow::Sub {
            label: template.name.into(),
            rows: kinds
                .iter()
                .enumerate()
                .filter(|(_, k)| crate::project::newfile::kind_offered(template, k, test_runner))
                .map(|(i, k)| MenuRow::item(id(i), k.label))
                .collect(),
        },
    }
}

/// The New entries of a folder: a package replaces Directory in a JVM source root, a Python package comes after it.
pub(super) fn new_rows(kind: Option<PackageKind>, templates: &[usize], test_runner: &str) -> Vec<MenuRow> {
    use cmd::*;
    let mut rows = vec![MenuRow::item(NEW_FILE, "File")];
    rows.push(if kind == Some(PackageKind::Jvm) {
        MenuRow::item(NEW_PACKAGE, "Package")
    } else {
        MenuRow::item(NEW_DIR, "Directory")
    });
    if kind == Some(PackageKind::Python) {
        rows.push(MenuRow::item(NEW_PY_PACKAGE, "Python Package"));
    }
    if !templates.is_empty() {
        rows.push(MenuRow::Sep);
    }
    rows.extend(templates.iter().map(|&t| template_row(t, test_runner)));
    if templates.iter().any(|&t| crate::project::newfile::TEMPLATES[t].needs == crate::project::newfile::Needs::Jvm) {
        rows.push(MenuRow::item(NEW_BUNDLE, "Resource Bundle"));
    }
    rows.push(MenuRow::Sep);
    rows.push(MenuRow::Sub {
        label: "From Template\u{2026}".into(),
        rows: (0..crate::project::newfile::TEMPLATES.len()).map(|t| template_row(t, test_runner)).collect(),
    });
    rows
}

/// The status a folder shows: that of the most important change below it.
pub(super) fn folder_status(status: &HashMap<PathBuf, ChangeKind>) -> HashMap<PathBuf, ChangeKind> {
    let rank = |k: ChangeKind| match k {
        ChangeKind::Conflicted => 3,
        ChangeKind::Modified | ChangeKind::Renamed | ChangeKind::Deleted => 2,
        ChangeKind::Added => 1,
        _ => 0,
    };
    let mut dirs: HashMap<PathBuf, ChangeKind> = HashMap::new();
    for (path, kind) in status {
        for dir in path.ancestors().skip(1) {
            let slot = dirs.entry(dir.to_path_buf()).or_insert(*kind);
            if rank(*kind) > rank(*slot) {
                *slot = *kind;
            }
        }
    }
    dirs
}

#[cfg(test)]
mod folder_tests {
    use super::*;
    use core::prelude::v1::test;
    use icons::FolderKind;
    use ide_workspace::roots::RootKind;

    #[test]
    fn sticky_folders_hold_the_top_row_and_slide_out_with_their_contents() {
        // a/ (b/ (1 2) 3) c/ (4)
        let rows = [(0, true), (1, true), (2, false), (2, false), (1, false), (0, true), (1, false)];
        let at = |scroll| sticky_rows(&rows, scroll, 10., 5);
        assert_eq!(at(0.), [], "nothing is hidden yet");
        assert_eq!(at(5.), [(0, 0.), (1, 10.)]);
        assert_eq!(at(10.), [(0, 0.), (1, 10.)]);
        // The last file of b/ leaves: b/ moves up under a/.
        assert_eq!(at(25.), [(0, 0.), (1, 5.)]);
        assert_eq!(at(30.), [(0, 0.)]);
        // a/ goes the same way, and c/ is not pinned before its own row is.
        assert_eq!(at(45.), [(0, -5.)]);
        assert_eq!(at(55.), [(5, 0.)]);
        assert_eq!(sticky_rows(&rows, 10., 10., 1), [(0, 0.)], "no more than the limit");
    }

    #[test]
    fn native_folders_need_the_markers_of_their_app() {
        let flutter = ["pubspec.yaml", ".metadata"];
        assert!(is_native_folder("macos", &flutter) && is_native_folder("android", &flutter));
        assert!(!is_native_folder("lib", &flutter));
        assert!(!is_native_folder("android", &["pubspec.yaml"]), "a plain Dart package");
        assert!(is_native_folder("ios", &["package.json", "metro.config.cjs"]));
        assert!(is_native_folder("ios", &["package.json", "capacitor.config.ts"]));
        assert!(!is_native_folder("web", &["package.json", "metro.config.js"]));
        assert!(!is_native_folder("ios", &["package.json"]));
    }

    fn root(path: &str, kind: RootKind, from: Option<&str>) -> SourceFolder {
        SourceFolder { path: path.into(), kind, detected_from: from.map(str::to_owned) }
    }

    #[test]
    fn marked_roots_excluded_folders_and_build_folders_get_their_kinds() {
        let roots = [
            root("app/src/main/java", RootKind::Source, Some("app/pom.xml")),
            root("app/src/test/java", RootKind::Test, Some("app/pom.xml")),
            root("app/src/main/resources", RootKind::Resources, Some("app/pom.xml")),
            root("app/target", RootKind::Excluded, None),
            root("app/src/test/resources", RootKind::TestResources, Some("app/pom.xml")),
            root("lib/build/generated/src", RootKind::Source, None),
            root("lib/build/generated/ksp/test/kotlin", RootKind::Test, Some("lib/build.gradle")),
            root("lib/src/main/java", RootKind::Source, Some("lib/build.gradle")),
        ];
        let kind = |rel: &str, excluded| folder_kind(rel, &roots, excluded);
        assert_eq!(kind("app/src/main/java", false), FolderKind::Source);
        assert_eq!(kind("app/src/test/java", false), FolderKind::Test);
        assert_eq!(kind("app/src/main/resources", false), FolderKind::Resources);
        assert_eq!(kind("app/src/test/resources", false), FolderKind::TestResources);
        assert_eq!(kind("app/target/classes", false), FolderKind::Excluded);
        assert_eq!(kind("lib/build/generated/sources", false), FolderKind::Generated);
        assert_eq!(kind("lib/build/generated/sources/test", false), FolderKind::GeneratedTest);
        assert_eq!(kind("lib/build/generated/sources/testFixtures", false), FolderKind::Generated);
        assert_eq!(kind("lib/build/generated/test/java", false), FolderKind::GeneratedTest);
        assert_eq!(kind("lib/build/generated/src", false), FolderKind::Generated);
        assert_eq!(kind("lib/build/generated/ksp/test/kotlin", false), FolderKind::GeneratedTest);
        assert_eq!(kind("lib/build/classes", false), FolderKind::Plain);
        assert_eq!(kind("docs", true), FolderKind::Excluded);
        assert_eq!(kind("app", false), FolderKind::Module);
        assert_eq!(kind("docs", false), FolderKind::Plain);
    }

    #[test]
    fn a_folder_takes_the_most_important_status_below_it() {
        let status = HashMap::from([
            (PathBuf::from("/p/a/x.rs"), ChangeKind::Untracked),
            (PathBuf::from("/p/a/b/y.rs"), ChangeKind::Modified),
            (PathBuf::from("/p/c/z.rs"), ChangeKind::Added),
        ]);
        let dirs = folder_status(&status);
        assert_eq!(dirs[Path::new("/p/a")], ChangeKind::Modified);
        assert_eq!(dirs[Path::new("/p")], ChangeKind::Modified);
        assert_eq!(dirs[Path::new("/p/c")], ChangeKind::Added);
    }
}

#[cfg(test)]
mod package_tests {
    use super::*;
    use core::prelude::v1::test;
    use ide_workspace::roots::RootKind;

    fn root(path: &str, kind: RootKind, from: Option<&str>) -> SourceFolder {
        SourceFolder { path: path.into(), kind, detected_from: from.map(str::to_owned) }
    }

    #[test]
    fn new_offers_a_package_by_the_kind_of_the_folder() {
        let roots = [
            root("src/main/java", RootKind::Source, Some("pom.xml")),
            root("", RootKind::Source, Some("pyproject.toml")),
            root("web", RootKind::Source, Some("web/package.json")),
            root("src/main/java/gen", RootKind::Excluded, None),
        ];
        assert_eq!(package_kind("src/main/java/com", &roots), Some(PackageKind::Jvm));
        assert_eq!(package_kind("lib", &roots), Some(PackageKind::Python));
        assert_eq!(package_kind("web/src", &roots), None);
        assert_eq!(package_kind("src/main/java/gen", &roots), None);
        let labels = |k| new_rows(k, &[], "auto").len();
        assert_eq!((labels(None), labels(Some(PackageKind::Jvm)), labels(Some(PackageKind::Python))), (4, 4, 5));
    }

    #[test]
    fn package_names_are_dotted_identifiers() {
        assert_eq!(package_segments("com.acme", PackageKind::Jvm), Ok(vec!["com".into(), "acme".into()]));
        assert!(package_segments("a.native", PackageKind::Jvm).is_err());
        assert!(package_segments("a.native", PackageKind::Python).is_ok());
        assert!(package_segments("a..b", PackageKind::Python).is_err());
        assert!(package_segments(" ", PackageKind::Python).is_err());
    }
}
