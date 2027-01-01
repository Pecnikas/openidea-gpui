//! JDKs, the libraries of Project Structure, class paths, and Maven and Gradle dependencies.

use super::*;

pub(crate) fn jdk_groups(root: &Path, project: &Path, s: &Settings, cancel: &CancellationToken) -> Vec<LibraryGroup> {
    // Java modules without a build manifest carry `.classpath` / `.project` / `.idea`, Project
    // Structure libraries, or `.java` sources instead. The configured JDK only picks which JDK:
    // it may come from global settings, so it doesn't make a Rust or Go project a Java one.
    let files = match manifests(root, JAVA_MANIFESTS) {
        Some(files) => files,
        None => {
            let java = [".classpath", ".project"].iter().any(|f| root.join(f).is_file())
                || idea_java_project(root)
                || !s.project_structure.libraries.is_empty()
                || has_sources(SourceScan::Java, root, project, s, cancel);
            if !java {
                return Vec::new();
            }
            [".classpath", ".project"].iter().map(|f| root.join(f)).collect()
        }
    };
    cached_cancellable(root, "jdk", s.languages.java.jdk.clone(), &files, cancel, || {
        let jdk = crate::apply::project_jdk(root, s).or_else(|| {
            crate::java::pick_jdk(&crate::java::installed_jdks(), crate::java::project_java_version(root)).cloned()
        });
        jdk.and_then(|j| jdk_library(&j)).into_iter().collect()
    })
}

/// The class roots of Project Structure library entry `entry`: `dir/*.jar` and `dir/**/*.jar` list the
/// folder's jars, a folder holding jars (e.g. `WEB-INF/lib`) lists them all, anything else is itself.
pub fn library_class_paths(root: &Path, entry: &str) -> Vec<PathBuf> {
    if let Some((base, recursive)) = ide_core::settings::split_jar_glob(entry) {
        return crate::apply::setting_path(root, base)
            .map(|dir| ide_core::settings::jar_files(&dir, recursive))
            .unwrap_or_default();
    }
    let Some(path) = crate::apply::setting_path(root, entry.trim()) else { return Vec::new() };
    if path.is_dir() {
        let jars = ide_core::settings::jar_files(&path, true);
        if !jars.is_empty() {
            return jars;
        }
    }
    vec![path]
}

pub(crate) fn project_structure_groups(root: &Path, s: &Settings) -> Vec<LibraryGroup> {
    let mut out = Vec::new();
    let push_archive = |roots: &mut Vec<LibraryRoot>, path: &Path| {
        let label =
            path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
        roots.push(LibraryRoot { name: label, path: ide_vfs::archive_root(path).into() });
    };
    for lib in &s.project_structure.libraries {
        let mut roots = Vec::new();
        for path in lib.classes.iter().flat_map(|entry| library_class_paths(root, entry)) {
            if path.is_file() {
                push_archive(&mut roots, &path);
            } else if path.is_dir() {
                let label = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.display().to_string());
                roots.push(LibraryRoot { name: label, path: path.into() });
            }
        }
        for entry in &lib.sources {
            let Some(path) = crate::apply::setting_path(root, entry) else { continue };
            let label = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            if path.is_file() {
                roots.push(LibraryRoot { name: label, path: ide_vfs::archive_root(&path).into() });
            } else if path.is_dir() {
                roots.push(LibraryRoot { name: label, path: path.into() });
            }
        }
        if !roots.is_empty() {
            let name = if lib.name.trim().is_empty() { roots[0].name.clone() } else { lib.name.trim().to_owned() };
            out.push(LibraryGroup { name, kind: "library".into(), roots, detail: None, note: None });
        }
    }
    out
}

/// JDT libraries of modules without a Maven / Gradle manifest: each `.classpath`
/// in `roots` (the project root and its discovered modules) becomes a group.
pub(crate) fn classpath_groups(roots: &[PathBuf]) -> Vec<LibraryGroup> {
    let mut out = Vec::new();
    for dir in roots {
        let file = dir.join(".classpath");
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        let mut seen = std::collections::HashSet::new();
        let entries: Vec<LibraryRoot> = classpath_entries(dir, &text)
            .into_iter()
            .filter(|path| seen.insert(dunce::canonicalize(path).unwrap_or_else(|_| path.clone())))
            .filter_map(|path| {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.display().to_string());
                if path.is_file() {
                    Some(LibraryRoot { name, path: ide_vfs::archive_root(&path).into() })
                } else {
                    path.is_dir().then(|| LibraryRoot { name, path: path.into() })
                }
            })
            .collect();
        if !entries.is_empty() {
            let name = dir
                .file_name()
                .map(|n| format!(".classpath ({})", n.to_string_lossy()))
                .unwrap_or_else(|| ".classpath".into());
            out.push(LibraryGroup { name, kind: "classpath".into(), roots: entries, detail: None, note: None });
        }
    }
    out
}

/// `path` (or its `sourcepath`, when it exists) of `.classpath` `kind="lib"`
/// entries resolved against the module dir; entries pointing nowhere are dropped.
pub(crate) fn classpath_entries(dir: &Path, text: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut reader = Reader::from_str(text);
    loop {
        match reader.read_event() {
            Ok(Event::Empty(ref tag)) | Ok(Event::Start(ref tag)) => {
                if !tag.local_name().as_ref().eq_ignore_ascii_case("classpathentry") {
                    continue;
                }
                let (mut kind, mut path, mut srcpath) = (String::new(), String::new(), String::new());
                for a in tag.attributes().flatten() {
                    let Ok(value) = a.normalized_value(XmlVersion::Implicit1_0) else { continue };
                    match a.key.as_ref() {
                        "kind" => kind = value.into_owned(),
                        "path" => path = value.into_owned(),
                        "sourcepath" => srcpath = value.into_owned(),
                        _ => {}
                    }
                }
                if kind != "lib" {
                    continue;
                }
                for p in [&srcpath, &path] {
                    let p = p.trim_matches('/');
                    if p.is_empty() {
                        continue;
                    }
                    let candidate = dir.join(p);
                    if candidate.exists() {
                        out.push(candidate);
                        break;
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
    }
    out
}

/// The JDK home and its sources (`lib/src.zip`, `src.zip` in JDK 8) as library roots.
/// An IntelliJ project (`.idea`) that is a Java one: a Java SDK or language level in
/// `misc.xml`, or a Java module file. GoLand, PyCharm and WebStorm write `.idea` too, so the
/// folder alone doesn't make a project need the JDK.
fn idea_java_project(root: &Path) -> bool {
    let idea = root.join(".idea");
    if !idea.is_dir() {
        return false;
    }
    let misc = std::fs::read_to_string(idea.join("misc.xml")).unwrap_or_default();
    if misc.contains("JavaSDK") || misc.contains("languageLevel=\"JDK_") {
        return true;
    }
    let java_module = |dir: &Path| {
        std::fs::read_dir(dir).into_iter().flatten().flatten().any(|e| {
            e.path().extension().is_some_and(|x| x == "iml")
                && std::fs::read_to_string(e.path()).is_ok_and(|t| t.contains("JAVA_MODULE"))
        })
    };
    java_module(root) || java_module(&idea)
}

pub(crate) fn jdk_library(jdk: &crate::java::Jdk) -> Option<LibraryGroup> {
    // IDEA lists an SDK by its name (`< temurin-21 >`) and puts its modules/packages
    // directly below it, with no JDK-home or src.zip container row in between.
    let release = std::fs::read_to_string(jdk.home.join("release")).unwrap_or_default();
    let name =
        jdk_suggested_name(&release).or_else(|| jdk_name(&jdk.home)).unwrap_or_else(|| format!("JDK {}", jdk.major));
    let src = ["lib/src.zip", "src.zip"].iter().map(|r| jdk.home.join(r)).find(|p| p.is_file());
    let roots = match src {
        Some(src) => {
            let modules: Vec<LibraryRoot> = ide_vfs::archive_top_folders(&src)
                .into_iter()
                .map(|name| LibraryRoot { path: ide_vfs::archive_entry_path(&src, &name).into(), name })
                .collect();
            if modules.is_empty() {
                // An unreadable/empty src.zip still leaves the JDK home browsable.
                named_roots(vec![(name.clone(), jdk.home.clone())])
            } else {
                modules
            }
        }
        None => named_roots(vec![(name.clone(), jdk.home.clone())]),
    };
    let version = release_value(&release, "JAVA_RUNTIME_VERSION")
        .or_else(|| release_value(&release, "JAVA_VERSION"))
        .unwrap_or_else(|| jdk.major.to_string());
    group(name, "jdk", roots).map(|g| LibraryGroup {
        detail: Some(version),
        note: Some(jdk.home.display().to_string()),
        ..g
    })
}

pub(crate) fn release_value(release: &str, key: &str) -> Option<String> {
    let line = release.lines().find_map(|l| l.trim().strip_prefix(key)?.strip_prefix('='))?;
    Some(line.trim().trim_matches('"').to_owned()).filter(|v| !v.is_empty())
}

/// IDEA's name for a detected JDK, from its `release` file: the vendor's short name and the
/// feature version (`temurin-17`, `corretto-21`, `corretto-1.8`); `None` for an unknown vendor.
pub(crate) fn jdk_suggested_name(release: &str) -> Option<String> {
    let implementor = release_value(release, "IMPLEMENTOR").unwrap_or_default();
    let implementor_version = release_value(release, "IMPLEMENTOR_VERSION").unwrap_or_default();
    let vendor = match implementor.as_str() {
        "Eclipse Adoptium" => "temurin",
        "Amazon.com Inc." => "corretto",
        "Azul Systems, Inc." => "azul",
        "BellSoft" => "liberica",
        "Microsoft" => "ms",
        "SAP SE" => "sap",
        "JetBrains s.r.o." => "jbr",
        "Alibaba" => "dragonwell",
        "Tencent" => "kona",
        "GraalVM Community" => "graalvm-ce",
        "AdoptOpenJDK" if release_value(release, "JVM_VARIANT").is_some_and(|v| v.eq_ignore_ascii_case("openj9")) => {
            "adopt-openj9"
        }
        "AdoptOpenJDK" => "adopt",
        "International Business Machines Corporation" | "IBM Corporation" if implementor_version.contains("Semeru") => {
            "semeru"
        }
        "International Business Machines Corporation" | "IBM Corporation" => "ibm",
        "Oracle Corporation" if release.contains("GRAALVM_VERSION") => "graalvm",
        "Oracle Corporation" if release_value(release, "BUILD_TYPE").as_deref() == Some("commercial") => "oracle",
        "Oracle Corporation" => "openjdk",
        _ => return None,
    };
    let version = release_value(release, "JAVA_VERSION")?;
    let feature = match version.strip_prefix("1.") {
        Some(rest) => format!("1.{}", rest.split(['.', '_']).next()?),
        None => version.split(['.', '+', '-']).next()?.to_owned(),
    };
    (!feature.is_empty()).then(|| format!("{vendor}-{feature}"))
}

/// `temurin-21` for `…/temurin-21.jdk/Contents/Home` (macOS bundles) or `…/temurin-21`.
pub(crate) fn jdk_name(home: &Path) -> Option<String> {
    let dir = if home.ends_with("Contents/Home") { home.parent()?.parent()? } else { home };
    let name = dir.file_name()?.to_string_lossy();
    Some(name.strip_suffix(".jdk").unwrap_or(&name).to_owned())
}

pub fn dependency_groups(root: &Path, s: &Settings, deps: &[BuildDependency]) -> Vec<LibraryGroup> {
    if deps.is_empty() {
        return Vec::new();
    }
    let maven_repo = crate::apply::maven_local_repository(root, s).or_else(crate::apply::default_maven_repository);
    // The home Gradle runs with, not just the one this process inherited.
    let gradle_home = crate::apply::setting_path(root, &s.languages.java.gradle.user_home).or_else(gradle_user_home);
    let files: Vec<PathBuf> = JAVA_MANIFESTS.iter().map(|n| root.join(n)).collect();
    let key = format!("{maven_repo:?}\n{gradle_home:?}\n{deps:?}");
    let id = (root.to_path_buf(), "buildDependencies");
    let cached = CACHE.lock().get(&id).filter(|c| c.key == key).map(|c| (c.stamp.clone(), c.groups.clone()));
    if let Some((then, groups)) = cached
        && then == stamp(&then.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>())
    {
        return groups;
    }
    // A sync can download a jar without changing a manifest. A miss tracks the version folders
    // and any existing Gradle hash folders where the jar could land. A removed jar can keep
    // showing until a manifest or a tracked folder changes.
    let mut now = stamp(&files);
    let mut deps: Vec<&BuildDependency> = deps.iter().collect();
    deps.sort();
    deps.dedup();
    let groups: Vec<LibraryGroup> = deps
        .into_iter()
        .filter_map(|d| {
            let mut folders = stamp(&version_folders(d, maven_repo.as_deref(), gradle_home.as_deref()));
            let library = dependency_library(d, maven_repo.as_deref(), gradle_home.as_deref(), &mut folders);
            if library.is_none() {
                now.extend(folders);
            }
            library
        })
        .collect();
    CACHE.lock().insert(id, Cached { key, stamp: now, groups: groups.clone() });
    groups
}

/// The folders `d`'s jar is looked up in (see [`maven_jar`], [`gradle_jar`]).
fn version_folders(d: &BuildDependency, maven_repo: Option<&Path>, gradle_home: Option<&Path>) -> Vec<PathBuf> {
    if !valid_coordinate(d) {
        return Vec::new();
    }
    let maven = maven_repo.map(|r| r.join(d.group.replace('.', "/")).join(&d.artifact).join(&d.version));
    let gradle =
        gradle_home.map(|h| h.join("caches/modules-2/files-2.1").join(&d.group).join(&d.artifact).join(&d.version));
    maven.into_iter().chain(gradle).collect()
}

/// `$GRADLE_USER_HOME`, else `~/.gradle`: what Gradle uses when Settings › Gradle ›
/// user home is empty.
pub(crate) fn gradle_user_home() -> Option<PathBuf> {
    std::env::var_os("GRADLE_USER_HOME").map(PathBuf::from).or_else(|| Some(crate::home_dir()?.join(".gradle")))
}

/// `d`'s group, when its jar is in a local repository.
fn dependency_library(
    d: &BuildDependency,
    maven_repo: Option<&Path>,
    gradle_home: Option<&Path>,
    folders: &mut Stamp,
) -> Option<LibraryGroup> {
    let maven = || maven_repo.and_then(|r| maven_jar(r, d));
    let mut gradle = || gradle_home.and_then(|h| gradle_jar(h, d, folders));
    let jar = if d.gradle { gradle().or_else(maven) } else { maven().or_else(gradle) }?;
    let tool = if d.gradle { "Gradle" } else { "Maven" };
    let name = jar.file_name()?.to_string_lossy().into_owned();
    group(
        format!("{tool}: {}:{}:{}", d.group, d.artifact, d.version),
        &tool.to_lowercase(),
        vec![LibraryRoot { name, path: ide_vfs::archive_root(&jar).into() }],
    )
}

/// The `.toml` of a version catalog published as `group:artifact:version` (Gradle's
/// `version-catalog` plugin) that a build imports with `from("…")`: from Gradle's cache, else
/// the local Maven repository. `None` until a build has downloaded it.
pub fn published_version_catalog(root: &Path, s: &Settings, coordinates: &str) -> Option<PathBuf> {
    let mut parts = coordinates.trim().split(':');
    let d = BuildDependency {
        gradle: true,
        group: parts.next()?.to_owned(),
        artifact: parts.next()?.to_owned(),
        version: parts.next()?.to_owned(),
    };
    if parts.next().is_some() || !valid_coordinate(&d) {
        return None;
    }
    let file = format!("{}-{}.toml", d.artifact, d.version);
    let gradle = crate::apply::setting_path(root, &s.languages.java.gradle.user_home).or_else(gradle_user_home);
    let cached = gradle.and_then(|home| {
        let dir = home.join("caches/modules-2/files-2.1").join(&d.group).join(&d.artifact).join(&d.version);
        let mut found: Vec<PathBuf> =
            std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path().join(&file)).filter(|p| p.is_file()).collect();
        found.sort();
        found.into_iter().next()
    });
    cached.or_else(|| {
        let repo = crate::apply::maven_local_repository(root, s).or_else(crate::apply::default_maven_repository)?;
        let path = repo.join(d.group.replace('.', "/")).join(&d.artifact).join(&d.version).join(&file);
        path.is_file().then_some(path)
    })
}

/// No path separators, interpolations or `..` segments (coordinates become paths).
fn valid_coordinate(d: &BuildDependency) -> bool {
    [&d.group, &d.artifact, &d.version]
        .iter()
        .all(|p| !p.is_empty() && !p.contains(['/', '\\', '$']) && !p.split('.').any(str::is_empty))
}

/// `<repo>/<group as path>/<artifact>/<version>/<artifact>-<version>(-sources).jar`.
pub(crate) fn maven_jar(repo: &Path, d: &BuildDependency) -> Option<PathBuf> {
    if !valid_coordinate(d) {
        return None;
    }
    let dir = repo.join(d.group.replace('.', "/")).join(&d.artifact).join(&d.version);
    [".jar", "-sources.jar"]
        .iter()
        .map(|suffix| dir.join(format!("{}-{}{suffix}", d.artifact, d.version)))
        .find(|p| p.is_file())
}

/// `<gradle home>/caches/modules-2/files-2.1/<group>/<artifact>/<version>/<hash>/<artifact>-<version>(-sources).jar`.
pub(crate) fn gradle_jar(home: &Path, d: &BuildDependency, folders: &mut Stamp) -> Option<PathBuf> {
    if !valid_coordinate(d) {
        return None;
    }
    let dir = home.join("caches/modules-2/files-2.1").join(&d.group).join(&d.artifact).join(&d.version);
    let mut hashes: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).collect();
    hashes.sort();
    let find = || {
        [".jar", "-sources.jar"].iter().find_map(|suffix| {
            let file = format!("{}-{}{suffix}", d.artifact, d.version);
            hashes.iter().map(|h| h.join(&file)).find(|p| p.is_file())
        })
    };
    find().or_else(|| {
        folders.extend(stamp(&hashes));
        // The jar can be published between the lookup and the metadata read.
        find()
    })
}

/// One `Maven: g:a:v` / `Gradle: g:a:v` group per dependency whose jar is in a
/// local repository, its root being the binary jar so Java classes open through JDT's source provider.
#[cfg(test)]
pub(crate) fn dependency_libraries(
    deps: &[BuildDependency],
    maven_repo: Option<&Path>,
    gradle_home: Option<&Path>,
) -> Vec<LibraryGroup> {
    let mut deps: Vec<&BuildDependency> = deps.iter().collect();
    deps.sort();
    deps.dedup();
    deps.into_iter().filter_map(|d| dependency_library(d, maven_repo, gradle_home, &mut Vec::new())).collect()
}

#[cfg(test)]
mod jdk_tests {
    use super::*;

    /// The JDK is listed for Java modules only; the configured JDK picks which one.
    #[test]
    fn jdk_is_listed_for_java_modules_only() {
        let write = |root: &Path, rel: &str, text: &str| {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let java_iml = r#"<module type="JAVA_MODULE" version="4" />"#;
        // (case, files, module checked, source roots, expects the JDK)
        type Case<'a> = (&'a str, &'a [(&'a str, &'a str)], &'a str, &'a [&'a str], bool);
        let cases: &[Case] = &[
            ("Rust only", &[("Cargo.toml", "[package]"), ("src/main.rs", "")], ".", &[], false),
            ("Rust with a source root", &[("Cargo.toml", "[package]"), ("src/main.rs", "")], ".", &["src"], false),
            ("Rust, .java in a hidden folder", &[("Cargo.toml", ""), (".gen/A.java", "")], ".", &[], false),
            ("Go .idea (no Java SDK)", &[("go.mod", ""), (".idea/misc.xml", "<project/>")], ".", &[], false),
            ("Maven", &[("pom.xml", "<project/>")], ".", &[], true),
            ("Gradle", &[("build.gradle.kts", "")], ".", &[], true),
            ("Eclipse .classpath only", &[(".classpath", "<classpath/>")], ".", &[], true),
            ("Eclipse .project only", &[(".project", "<projectDescription/>")], ".", &[], true),
            (
                "Java .idea misc.xml",
                &[(".idea/misc.xml", r#"<component project-jdk-type="JavaSDK"/>"#)],
                ".",
                &[],
                true,
            ),
            ("Java .iml", &[(".idea/modules.xml", "<project/>"), ("app.iml", java_iml)], ".", &[], true),
            ("Bare folder with .java", &[("Main.java", "class Main {}")], ".", &[], true),
            ("Java source root", &[("code/a/B.java", "")], ".", &["code"], true),
            ("Monorepo: Rust root", &[("Cargo.toml", ""), ("service/pom.xml", "")], ".", &[], false),
            ("Monorepo: Java module", &[("Cargo.toml", ""), ("service/pom.xml", "")], "service", &[], true),
        ];
        for (case, files, module, source_roots, expected) in cases {
            let tmp = tempfile::tempdir().unwrap();
            let project = tmp.path().canonicalize().unwrap();
            let jdk = project.join("jdk1.8.0_331");
            std::fs::create_dir_all(jdk.join("bin")).unwrap();
            crate::java::write_test_java(&jdk);
            std::fs::write(jdk.join("release"), "JAVA_VERSION=\"1.8.0_331\"\n").unwrap();
            for (rel, text) in *files {
                write(&project, rel, text);
            }
            let mut s = Settings::default();
            // As global settings carry it into every project.
            s.languages.java.jdk = jdk.to_string_lossy().into_owned();
            s.project_structure.source_roots = source_roots.iter().map(|r| (*r).to_owned()).collect();
            let groups = jdk_groups(&project.join(module), &project, &s, &CancellationToken::new());
            assert_eq!(groups.iter().any(|g| g.kind == "jdk"), *expected, "{case}: {groups:?}");
        }
    }
}

#[cfg(test)]
mod idea_project_tests {
    use super::*;

    #[test]
    fn an_idea_folder_marks_a_java_project_only_when_it_declares_java() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        assert!(!idea_java_project(root));
        // GoLand / PyCharm write `.idea` without any Java in it.
        std::fs::create_dir_all(root.join(".idea")).unwrap();
        std::fs::write(root.join(".idea/misc.xml"), r#"<project version="4"><component name="GOROOT" /></project>"#)
            .unwrap();
        std::fs::write(root.join(".idea/demo.iml"), r#"<module type="WEB_MODULE" version="4" />"#).unwrap();
        assert!(!idea_java_project(root));
        // A Java module file, at the root or in `.idea`.
        std::fs::write(root.join("app.iml"), r#"<module type="JAVA_MODULE" version="4" />"#).unwrap();
        assert!(idea_java_project(root));
        std::fs::remove_file(root.join("app.iml")).unwrap();
        // The project JDK in misc.xml.
        std::fs::write(
            root.join(".idea/misc.xml"),
            r#"<project version="4"><component name="ProjectRootManager" languageLevel="JDK_17" project-jdk-name="17" project-jdk-type="JavaSDK" /></project>"#,
        )
        .unwrap();
        assert!(idea_java_project(root));
    }
}
