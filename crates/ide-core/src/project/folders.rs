//! Which folders of a project hold build output. A name alone does not tell: `com.acme.build` is a package, `src/bin`
//! holds Cargo's binaries, and the project itself may lie below a folder called `build`.

use std::collections::VecDeque;
use std::ffi::OsStr;
use std::io::Read;
use std::path::Path;

/// Names that build tools give their output. Sources may have them, too: see [`is_output_dir`].
pub const OUTPUT_NAMES: [&str; 4] = ["target", "build", "out", "dist"];

/// Output only beside a JVM or .NET project; elsewhere `bin` holds scripts.
const IDE_OUTPUT_NAMES: [&str; 2] = ["bin", "obj"];

const JVM_BUILD_FILES: [&str; 7] = [
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "settings.gradle",
    "settings.gradle.kts",
    "build.sbt",
    ".classpath",
];

/// Folders and entries looked at to find a package declaration. A big output folder is given up early.
const MAX_FOLDERS: usize = 32;
const MAX_ENTRIES: usize = 512;
/// A declaration stands below the licence and the file's documentation.
const MAX_HEAD: u64 = 16 * 1024;

/// Whether the folder `dir` below `root` holds build output. The folders between the two are taken for searched ones;
/// for a path that did not come from a walk, see [`in_output_dir`].
///
/// A folder with an output name is none when it is a module of its own, when it lies in a source tree (below a `src`
/// of its module), or when its files declare a package that it is part of.
pub fn is_output_dir(root: &Path, dir: &Path) -> bool {
    let Some(name) = dir.file_name().and_then(OsStr::to_str) else { return false };
    let ide_output = IDE_OUTPUT_NAMES.contains(&name);
    if !ide_output && !OUTPUT_NAMES.contains(&name) {
        return false;
    }
    let Some(parent) = dir.strip_prefix(root).ok().and_then(Path::parent) else { return false };
    let module = dir.parent().unwrap_or(root);
    let has = |dir: &Path, files: &[&str]| files.iter().any(|file| dir.join(file).is_file());
    if has(dir, &JVM_BUILD_FILES) || has(dir, &["Cargo.toml"]) {
        return false;
    }
    if has(module, &JVM_BUILD_FILES) {
        return true;
    }
    if ide_output {
        return has_dotnet_project(module);
    }
    // `src/package.json` may only set the module type of the sources beside it.
    if has(module, &["Cargo.toml"]) || !parent.ends_with("src") && has(module, &["package.json"]) {
        return true;
    }
    !parent.iter().any(|part| part == "src") && !holds_its_package(dir)
}

/// Whether `path`, a file or folder that may be gone, lies in build output below `root`.
pub fn in_output_dir(root: &Path, path: &Path) -> bool {
    any_folder(root, path, |dir| is_output_dir(root, dir))
}

/// [`in_output_dir`] for a list of the project's files. A `bin` counts only when it is surely jdtls's: a search for
/// code loses nothing with the scripts that Gradle and Maven projects keep there, the list would.
pub fn in_unlisted_output(root: &Path, path: &Path) -> bool {
    any_folder(root, path, |dir| {
        let ide_output = IDE_OUTPUT_NAMES.iter().any(|name| dir.ends_with(name));
        if ide_output { is_jdt_output(dir) } else { is_output_dir(root, dir) }
    })
}

fn any_folder(root: &Path, path: &Path, holds: impl Fn(&Path) -> bool) -> bool {
    let Ok(relative) = path.strip_prefix(root) else { return false };
    let mut dir = root.to_path_buf();
    relative.iter().any(|part| {
        dir.push(part);
        holds(&dir)
    })
}

/// The `bin/` folder jdtls compiles into next to the `.project` and `.classpath` it wrote: copies of the sources
/// (Kotlin files too), not the user's.
pub fn is_jdt_output(dir: &Path) -> bool {
    dir.ends_with("bin") && dir.parent().is_some_and(|p| p.join(".classpath").is_file() && p.join(".project").is_file())
}

/// Whether a search of the project's own files enters `dir`, a folder below `root`: no hidden one, no packages of
/// npm, no build output.
pub fn is_searched_dir(root: &Path, dir: &Path) -> bool {
    let hidden = |name: &OsStr| name.as_encoded_bytes().starts_with(b".");
    !dir.file_name().is_some_and(|name| hidden(name) || name == "node_modules") && !is_output_dir(root, dir)
}

fn has_dotnet_project(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            let name = entry.file_name();
            let extension = Path::new(&name).extension().and_then(OsStr::to_str);
            extension.is_some_and(|e| ["csproj", "fsproj", "vbproj"].iter().any(|known| e.eq_ignore_ascii_case(known)))
        })
    })
}

/// Whether the first sources in `dir` belong to a package that `dir` is a part of: `build/Tool.kt` of
/// `com.acme.build`, but not `build/generated/com/acme/Tool.kt` of `com.acme`.
fn holds_its_package(dir: &Path) -> bool {
    if dir.join("__init__.py").is_file() {
        return true;
    }
    let mut pending = VecDeque::from([(dir.to_path_buf(), 1)]);
    let (mut folders, mut seen) = (0, 0);
    while let Some((folder, depth)) = pending.pop_front() {
        folders += 1;
        if folders > MAX_FOLDERS {
            return false;
        }
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            seen += 1;
            if seen > MAX_ENTRIES {
                return false;
            }
            let Ok(kind) = entry.file_type() else { continue };
            let path = entry.path();
            if kind.is_dir() {
                pending.push_back((path, depth + 1));
                continue;
            }
            let extension = path.extension().and_then(OsStr::to_str);
            if !kind.is_file() || !matches!(extension, Some("java" | "kt" | "scala" | "groovy" | "go")) {
                continue;
            }
            let Some(package) = declared_package(&path) else { continue };
            // The last parts of the package name the folders from `dir` down to the file's.
            let mut parts = package.rsplit('.');
            return folder.iter().rev().take(depth).all(|name| parts.next().is_some_and(|part| name == part));
        }
    }
    false
}

fn declared_package(file: &Path) -> Option<String> {
    let mut head = Vec::new();
    std::fs::File::open(file).ok()?.take(MAX_HEAD).read_to_end(&mut head).ok()?;
    let head = String::from_utf8_lossy(&head);
    let declared = head.lines().find_map(|line| line.trim_start_matches('\u{feff}').trim().strip_prefix("package "))?;
    let name = declared.split([';', '/']).next().unwrap_or_default();
    Some(name.chars().filter(|c| !c.is_whitespace() && *c != '`').collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        dir
    }

    fn output(project: &tempfile::TempDir, dir: &str) -> bool {
        is_output_dir(project.path(), &project.path().join(dir))
    }

    #[test]
    fn output_beside_a_build_file_is_left_out() {
        let p = project(&[
            ("pom.xml", ""),
            ("app/build.gradle.kts", ""),
            ("app/build/generated/com/acme/A.kt", "package com.acme\n"),
            ("src/api/build.gradle", ""),
            ("src/web/package.json", ""),
            ("crate/Cargo.toml", ""),
            ("net/App.CSPROJ", ""),
        ]);
        for dir in ["target", "bin", "app/build", "src/api/build", "src/web/dist", "crate/target", "net/obj", "net/bin"]
        {
            assert!(output(&p, dir), "{dir}");
        }
        assert!(in_output_dir(p.path(), &p.path().join("app/build/generated/com/acme/A.kt")));
        assert!(in_output_dir(p.path(), &p.path().join("target/gone/A.java")), "a deleted file");
    }

    #[test]
    fn a_source_tree_has_no_output() {
        let p = project(&[
            ("pom.xml", ""),
            ("src/main/java/com/acme/build/Tool.java", ""),
            ("Cargo.toml", ""),
            ("src/bin/tool.rs", ""),
            ("web/src/package.json", r#"{"type":"module"}"#),
        ]);
        for dir in ["src/main/java/com/acme/build", "src/main/kotlin/com/acme/out", "src/bin", "web/src/build"] {
            assert!(!output(&p, dir), "{dir}");
            assert!(!in_output_dir(p.path(), &p.path().join(dir).join("File")), "{dir}");
        }
    }

    #[test]
    fn a_package_outside_src_is_told_by_its_declaration() {
        let p = project(&[
            ("java/com/acme/build/Tool.java", "/* package wrong */\npackage com.acme.build;\n"),
            ("java/com/acme/target/deep/Tool.kt", "@file:JvmName(\"T\")\n\npackage com.acme.`target`.deep // it\n"),
            // Kotlin may leave the common part of its packages out of the folders.
            ("kotlin/dist/Tool.kt", "package com.acme.dist\n"),
            ("tools/build/main.go", "package build\n"),
            ("lib/build/__init__.py", ""),
            ("out/production/com/acme/A.java", "package com.acme;\n"),
            ("loose/build/A.kt", "fun a() = 1\n"),
        ]);
        for dir in ["java/com/acme/build", "java/com/acme/target", "kotlin/dist", "tools/build", "lib/build"] {
            assert!(!output(&p, dir), "{dir}");
        }
        for dir in ["out", "loose/build"] {
            assert!(output(&p, dir), "{dir}");
        }
    }

    #[test]
    fn a_module_may_have_the_name_of_an_output_folder() {
        let p = project(&[("pom.xml", ""), ("dist/pom.xml", ""), ("build/build.gradle.kts", "")]);
        assert!(!output(&p, "dist") && !output(&p, "build"));
        assert!(output(&p, "dist/target") && output(&p, "build/build"));
    }

    #[test]
    fn folders_above_the_project_do_not_count() {
        let p = project(&[("build/src/app/pom.xml", ""), ("build/src/app/main/A.kt", "")]);
        let root = p.path().join("build/src/app");
        assert!(!is_output_dir(&root, &root));
        assert!(!in_output_dir(&root, &root.join("main/A.kt")));
        assert!(is_output_dir(&root, &root.join("target")), "`src` above the project makes no source tree");
        assert!(!in_output_dir(&root, p.path()), "not in the project");
    }

    #[test]
    fn bin_holds_scripts_where_nothing_is_built_into_it() {
        let p = project(&[("package.json", ""), ("bin/cli.js", "")]);
        assert!(!output(&p, "bin"));
    }

    #[test]
    fn a_list_of_files_keeps_scripts_and_leaves_out_the_copies_of_jdtls() {
        let p = project(&[
            ("build.gradle", ""),
            ("bin/start.sh", ""),
            ("core/.project", ""),
            ("core/.classpath", ""),
            ("core/bin/main/A.kt", "package main"),
        ]);
        let unlisted = |path: &str| in_unlisted_output(p.path(), &p.path().join(path));
        assert!(!unlisted("bin/start.sh") && in_output_dir(p.path(), &p.path().join("bin/start.sh")));
        assert!(unlisted("core/bin/main/A.kt") && unlisted("build/classes/A.class"));
    }

    #[test]
    fn a_search_enters_neither_hidden_folders_nor_packages() {
        let root = Path::new("/p");
        assert!(!is_searched_dir(root, Path::new("/p/.git")) && !is_searched_dir(root, Path::new("/p/a/node_modules")));
        assert!(is_searched_dir(root, Path::new("/p/src/build")) && is_searched_dir(root, Path::new("/p/lib")));
    }
}
