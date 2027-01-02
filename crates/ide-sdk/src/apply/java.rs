//! The project's JDK, the compiler settings of jdtls and what java-analyzer is sent.

use super::*;

/// A JDK setting: a JDK home, its `bin` or its `bin/java`.
fn jdk_setting(root: &Path, value: &str) -> Option<Result<crate::java::Jdk, PathBuf>> {
    let p = setting_path(root, value)?;
    Some(p.ancestors().take(3).find_map(crate::java::jdk_at).ok_or(p))
}

/// The project JDK (`languages.java.jdk`), else the JDK the project pins for mise / asdf.
pub fn project_jdk(root: &Path, s: &Settings) -> Option<crate::java::Jdk> {
    match jdk_setting(root, &s.languages.java.jdk) {
        Some(jdk) => jdk.inspect_err(|p| tracing::warn!("project JDK {}", not_a_jdk(p))).ok(),
        None => pinned::pinned_install(root, Tool::Java).and_then(|(dir, _)| pinned::jdk_in_install(&dir)),
    }
}

/// Module-specific JDK from `projectStructure.modules`, falling back to [`project_jdk`].
pub fn module_jdk(root: &Path, module: &Path, s: &Settings) -> Option<crate::java::Jdk> {
    let module_cfg = s.project_structure.module_settings(root, module);
    if let Some(cfg) = module_cfg
        && let Some(jdk) = jdk_setting(root, &cfg.jdk)
    {
        return jdk.inspect_err(|p| tracing::warn!("module JDK {}", not_a_jdk(p))).ok();
    }
    project_jdk(root, s)
}

/// Effective Java language level (`8`, `11`, `17`, `21`, `25`) for `module`, checking
/// `projectStructure.modules` first, then `languages.java.languageLevel`.
pub fn effective_java_language_level<'a>(root: &Path, module: &Path, s: &'a Settings) -> Option<&'a str> {
    let module_level = s.project_structure.module_settings(root, module).and_then(|m| non_empty(&m.language_level));
    module_level.or_else(|| non_empty(&s.languages.java.language_level))
}

/// The JDK chosen to run jdtls (`languages.java.jdtlsJdk`): `Ok(None)` when not
/// set, `Err` (the message) when it is not a JDK home.
pub fn jdtls_jdk(root: &Path, s: &Settings) -> Result<Option<crate::java::Jdk>, String> {
    match jdk_setting(root, &s.languages.java.jdtls_jdk) {
        None => Ok(None),
        Some(Ok(jdk)) if !ide_core::java_runtime::supports_java_bundles(&jdk.home) => {
            Err(crate::java::server_jdk_incomplete_message(&jdk, jdk.major.max(crate::java::JDTLS_MIN_JAVA)))
        }
        Some(Ok(jdk)) => match crate::java::java_execution_error(&crate::java::java_executable(&jdk.home)) {
            Some(error) => Err(error),
            None => Ok(Some(jdk)),
        },
        Some(Err(p)) => {
            Err(format!("The language server JDK {} (Settings › Languages & Frameworks › Java).", not_a_jdk(&p)))
        }
    }
}

/// JDKs to try for a custom JDBC driver process, best first: the project JDK, the one the
/// Java language server runs on, then every discovered one. The caller applies its minimum.
pub fn jdbc_jdks(root: &Path, s: &Settings, data_dir: &Path) -> Vec<crate::java::Jdk> {
    let found = crate::java::jdtls_jdks(crate::java::JDTLS_MIN_JAVA, data_dir);
    let server = jdtls_jdk(root, s)
        .ok()
        .flatten()
        .or_else(|| crate::java::jdtls_runtime(&found, crate::java::JDTLS_MIN_JAVA).cloned());
    project_jdk(root, s).into_iter().chain(server).chain(found.iter().cloned()).collect()
}

/// Why the configured JDK path `p` is not used: gone (e.g. a version manager removed
/// it on upgrade) or not a JDK.
fn not_a_jdk(p: &Path) -> String {
    if p.exists() {
        format!("{} is not a JDK home", p.display())
    } else {
        format!("{} does not exist; choose another JDK or clear the setting to detect one", p.display())
    }
}

/// Maven runner JRE, falling back to the project JDK and then the POM's Java version.
pub fn maven_jdk(root: &Path, s: &Settings, release: Option<u32>) -> Option<crate::java::Jdk> {
    match jdk_setting(root, &s.languages.java.maven.runner_jre) {
        Some(jdk) => jdk.inspect_err(|p| tracing::warn!("Maven runner JRE {}", not_a_jdk(p))).ok(),
        None => project_jdk(root, s).or_else(|| {
            let installed = crate::java::installed_jdks();
            release.and_then(|r| crate::java::pick_jdk(&installed, Some(r))).cloned()
        }),
    }
}

/// Default environment shared by Maven sync, builds and run configurations: the runner
/// JRE as `JAVA_HOME`, and the settings' VM options as `MAVEN_OPTS` (or `MVND_OPTS` under
/// the Maven Daemon, which reads no `MAVEN_OPTS`; a plain `mvn` ignores the extra variable).
pub fn maven_build_env(root: &Path, s: &Settings, release: Option<u32>) -> std::collections::BTreeMap<String, String> {
    let mut env = maven_jdk(root, s, release)
        .map(|jdk| std::collections::BTreeMap::from([("JAVA_HOME".into(), jdk.home.to_string_lossy().into_owned())]))
        .unwrap_or_default();
    let vm = s.languages.java.maven.vm_options.trim();
    if !vm.is_empty() {
        env.insert("MAVEN_OPTS".into(), vm.to_owned());
        env.insert("MVND_OPTS".into(), vm.to_owned());
    }
    env
}

/// Editor › Inspections › Java: "Serializable class without 'serialVersionUID'" (off by default,
/// as in IntelliJ IDEA). ECJ reports it, so it is a compiler option rather than a filter.
pub const SERIAL_VERSION_INSPECTION: &str = "java:missing-serial-version";

/// ECJ's level for a missing `serialVersionUID`, from the inspection profile in effect.
fn missing_serial_version(inspections: &InspectionSettings) -> Option<&'static str> {
    let o = inspections.active().get(SERIAL_VERSION_INSPECTION)?;
    if o.enabled != Some(true) {
        return None;
    }
    Some(match o.severity {
        Some(InspectionLevel::Error) => "error",
        None | Some(InspectionLevel::Warning) => "warning",
        Some(_) => "info",
    })
}

/// Workspace compiler defaults; Eclipse project preferences still take precedence.
/// Each variant has its own file, so changing an inspection restarts the server with it.
pub fn configure_java_compiler(cfg: &mut LanguageServerConfig, data_dir: &Path, inspections: &InspectionSettings) {
    configure_java_compiler_with_level(cfg, data_dir, inspections, None);
}

/// A Java language level as (file-name tag, JDT compliance value): `6` / `1.6` → `("6", "1.6")`,
/// `17` → `("17", "17")`. Levels 5–8 use JDT's `1.x` spelling; unknown values are ignored.
fn java_compliance(level: &str) -> Option<(String, String)> {
    let level = level.trim();
    let major: u32 = level.strip_prefix("1.").unwrap_or(level).parse().ok()?;
    match major {
        5..=8 => Some((major.to_string(), format!("1.{major}"))),
        9..=99 if !level.starts_with("1.") => Some((major.to_string(), major.to_string())),
        _ => None,
    }
}

/// Like [`configure_java_compiler`], also applying the Project Structure Java language level
/// (`source`, `compliance`, `codegen.targetPlatform`) when configured.
pub fn configure_java_compiler_with_level(
    cfg: &mut LanguageServerConfig,
    data_dir: &Path,
    inspections: &InspectionSettings,
    language_level: Option<&str>,
) {
    const DEFAULTS: &str = "org.eclipse.jdt.core.compiler.problem.forbiddenReference=warning\n\
org.eclipse.jdt.core.compiler.problem.discouragedReference=warning\n";
    let serial = missing_serial_version(inspections);
    let normalized_level = language_level.and_then(java_compliance);
    let mut stem = "compiler-defaults".to_owned();
    let mut content = DEFAULTS.to_owned();
    if let Some(level) = serial {
        stem.push_str(&format!("-serial-{level}"));
        content.push_str(&format!("org.eclipse.jdt.core.compiler.problem.missingSerialVersion={level}\n"));
    }
    if let Some((tag, jdt_ver)) = normalized_level {
        stem.push_str(&format!("-level-{tag}"));
        content.push_str(&format!(
            "org.eclipse.jdt.core.compiler.source={jdt_ver}\n\
org.eclipse.jdt.core.compiler.compliance={jdt_ver}\n\
org.eclipse.jdt.core.compiler.codegen.targetPlatform={jdt_ver}\n"
        ));
    }
    let name = format!("{stem}.prefs");
    let file = data_dir.join("lsp/jdtls").join(name);
    let write = || -> ide_core::IdeResult<()> {
        std::fs::create_dir_all(file.parent().expect("compiler preferences directory"))?;
        if std::fs::read_to_string(&file).ok().as_deref() != Some(content.as_str()) {
            ide_vfs::write_atomic(&file, content.as_bytes())?;
        }
        Ok(())
    };
    if let Err(e) = write() {
        tracing::warn!("jdtls: cannot write compiler defaults: {e}");
        return;
    }
    // A `file:` URI: jdtls parses the setting as a URI when matching watched-file
    // changes, which fails on a bare path with spaces. Explicit server settings win later.
    let url = url::Url::from_file_path(&file).map_or_else(|()| file.to_string_lossy().into_owned(), String::from);
    let defaults = json!({"settings": {"java": {"settings": {"url": url}}}});
    let existing = cfg.initialization_options.clone();
    merge_init_options(cfg, defaults);
    if let Some(existing) = existing {
        merge_init_options(cfg, serde_json::to_value(existing).expect("TOML initialization options"));
    }
}

/// Earlier versions offered java-analyzer as a second Java server, and it took over where settings turn JDT LS off.
/// Whether that is what `s` says, rather than no Java server or another one; `installed` is whether its program is there.
pub fn chose_java_analyzer(s: &Settings, installed: impl FnOnce() -> bool) -> bool {
    let off = |name: &str| s.language_servers.get(name).is_some_and(|ls| !ls.enabled);
    let own_server = || s.language_servers.values().any(|ls| ls.enabled && ls.languages.iter().any(|l| l == "java"));
    let named = || s.language_servers.contains_key("java-analyzer") || s.tool_path("java-analyzer").is_some();
    off("jdtls") && !off("java-analyzer") && !own_server() && (named() || installed())
}

/// Records the Project Structure libraries in a java-analyzer's configuration, which sends them
/// with `java-analyzer/replaceLibraries`; jdtls takes them as `referencedLibraries`.
pub fn configure_java_analyzer_libraries(cfg: &mut LanguageServerConfig, root: &Path, libraries: &[ProjectLibrary]) {
    if cfg.name != "java-analyzer" {
        return;
    }
    let mut seen = std::collections::HashSet::new();
    let entries: Vec<Value> = libraries
        .iter()
        .flat_map(|library| {
            // java-analyzer hides a `test` library from main code, which `provided` ones are for;
            // runs drop them from the classpath themselves.
            let test = library.scope == DependencyScope::Test;
            library
                .classes
                .iter()
                .flat_map(|entry| crate::libraries::library_class_paths(root, entry))
                .map(move |path| (path, test))
        })
        .filter(|entry| seen.insert(entry.clone()))
        .map(|(path, test)| json!({ "path": path, "test": test }))
        .collect();
    // Absent, not empty, without libraries: a server nobody configured is left alone.
    if !entries.is_empty() {
        let settings = cfg.settings.get_or_insert_with(|| json!({}));
        let own = object_at(settings, &["openidea"]);
        own.insert("libraries".into(), Value::Array(entries));
        own.insert("modules".into(), json!(build_module_dirs(root)));
    }
}

/// Has java-analyzer not look for projects in `folders` (absolute), besides those its own options
/// name. An empty list is sent too: leaving it out would keep the previous one.
pub fn configure_java_analyzer_exclusions(cfg: &mut LanguageServerConfig, folders: Vec<PathBuf>) {
    const KEY: &str = "excludedFolders";
    if cfg.name != "java-analyzer" || cfg.settings.as_ref().is_some_and(|s| !s.is_object()) {
        return;
    }
    let own = cfg.settings.as_ref().and_then(|s| s.get(KEY)).cloned().or_else(|| {
        let options = serde_json::to_value(cfg.initialization_options.as_ref()?).ok()?;
        options.get(KEY).cloned()
    });
    let mut all = own.and_then(|own| own.as_array().cloned()).unwrap_or_default();
    all.extend(folders.into_iter().map(|folder| json!(folder)));
    let settings = cfg.settings.get_or_insert_with(|| json!({}));
    settings[KEY] = Value::Array(all);
}

/// Has java-analyzer wrap lines at `columns`, the Hard wrap at set for Java, where neither the server's
/// own options nor the file's `.editorconfig` name a width. Unset, it wraps nothing, so the general
/// Hard wrap at isn't passed.
pub fn configure_java_analyzer_hard_wrap(cfg: &mut LanguageServerConfig, columns: Option<u32>) {
    if cfg.name != "java-analyzer" || cfg.settings.as_ref().is_some_and(|s| !s.is_object()) {
        return;
    }
    let Some(columns) = columns else { return };
    let options = cfg.initialization_options.as_ref().and_then(|v| serde_json::to_value(v).ok());
    // It trims the names and reads them in any case, as in `.editorconfig`.
    let names_width = |own: &Value| {
        let format = own.get("format").and_then(Value::as_object);
        format.is_some_and(|format| format.keys().any(|key| key.trim().eq_ignore_ascii_case("max_line_length")))
    };
    if cfg.settings.as_ref().is_some_and(names_width) || options.as_ref().is_some_and(names_width) {
        return;
    }
    merge(cfg.settings.get_or_insert_with(|| json!({})), json!({ "format": { "max_line_length": columns } }));
}

/// Folders below `root` with a Maven or Gradle build file. java-analyzer gives a library only to
/// the module a request names (a parent's submodules don't inherit it), so each one is named.
fn build_module_dirs(root: &Path) -> Vec<PathBuf> {
    use ide_core::project_roots::{is_linked_worktree, is_skipped_dir};
    // Bound wide monorepos as well as deep ones, as for tsconfig plugin discovery.
    let mut walker = ignore::WalkBuilder::new(root);
    walker.max_depth(Some(7)).follow_links(false).filter_entry(|entry| {
        entry.depth() == 0
            || !entry.file_type().is_some_and(|ty| ty.is_dir())
            || (entry.file_name() != "src"
                && !is_skipped_dir(&entry.file_name().to_string_lossy())
                && !is_linked_worktree(entry.path()))
    });
    let mut dirs: Vec<_> = walker
        .build()
        .take(50_000)
        .flatten()
        .filter(|e| matches!(e.file_name().to_str(), Some("pom.xml" | "build.gradle" | "build.gradle.kts")))
        .filter_map(|e| e.path().parent().map(Path::to_path_buf))
        .collect();
    dirs.sort();
    dirs.dedup();
    dirs
}

#[cfg(test)]
mod java_library_tests {
    use super::*;

    #[test]
    fn project_libraries_skip_build_output_and_nested_worktrees() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        for dir in ["app", "app/sub", "target/output", "out/generated", "copy", "copy/app"] {
            let path = root.join(dir);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join("pom.xml"), "").unwrap();
        }
        std::fs::write(root.join("copy/.git"), "gitdir: ../.git/worktrees/copy").unwrap();
        std::fs::write(root.join("app/build.gradle.kts"), "").unwrap();
        assert_eq!(build_module_dirs(root), [root.join("app"), root.join("app/sub")]);
    }
}

#[cfg(test)]
mod java_compiler_tests {
    use super::*;

    fn options(cfg: &LanguageServerConfig) -> Value {
        serde_json::to_value(cfg.initialization_options.as_ref().unwrap()).unwrap()
    }

    fn prefs_path(options: &Value) -> PathBuf {
        let url = options.pointer("/settings/java/settings/url").unwrap().as_str().unwrap();
        url::Url::parse(url).unwrap().to_file_path().unwrap()
    }

    #[test]
    fn serial_version_inspection_sets_the_compiler_option() {
        let tmp = tempfile::tempdir().unwrap();
        let url = |inspections: &InspectionSettings| {
            let mut cfg = custom_server("jdtls", &LanguageServerSettings::default());
            configure_java_compiler(&mut cfg, tmp.path(), inspections);
            prefs_path(&options(&cfg))
        };
        let set = |o: ide_core::settings::InspectionOverride| {
            let mut s = InspectionSettings::default();
            s.default.insert(SERIAL_VERSION_INSPECTION.into(), o);
            s
        };
        let off = url(&InspectionSettings::default());
        assert!(!std::fs::read_to_string(&off).unwrap().contains("missingSerialVersion"));
        let on = url(&set(ide_core::settings::InspectionOverride { enabled: Some(true), ..Default::default() }));
        assert_ne!(on, off, "a new file, so the server restarts with it");
        assert!(std::fs::read_to_string(&on).unwrap().ends_with("compiler.problem.missingSerialVersion=warning\n"));
        let error = url(&set(ide_core::settings::InspectionOverride {
            enabled: Some(true),
            severity: Some(InspectionLevel::Error),
            ..Default::default()
        }));
        assert!(std::fs::read_to_string(error).unwrap().ends_with("missingSerialVersion=error\n"));
        let weak = url(&set(ide_core::settings::InspectionOverride {
            enabled: Some(true),
            severity: Some(InspectionLevel::WeakWarning),
            ..Default::default()
        }));
        assert!(std::fs::read_to_string(weak).unwrap().ends_with("missingSerialVersion=info\n"));
        let severity_only = url(&set(ide_core::settings::InspectionOverride {
            severity: Some(InspectionLevel::Error),
            ..Default::default()
        }));
        assert_eq!(severity_only, off, "off by default");
    }

    #[test]
    fn compiler_defaults_live_in_the_cache_and_preserve_other_options() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join("cache with spaces 测试");
        let mut cfg = custom_server("jdtls", &LanguageServerSettings::default());
        merge_init_options(&mut cfg, json!({"settings": {"java": {"format": {"tabSize": 4}}}}));
        configure_java_compiler(&mut cfg, &cache, &InspectionSettings::default());
        let options = options(&cfg);
        let url = options.pointer("/settings/java/settings/url").unwrap().as_str().unwrap();
        assert!(url.starts_with("file://") && !url.contains(' '), "{url}");
        let path = prefs_path(&options);
        assert!(path.starts_with(&cache));
        let prefs = std::fs::read_to_string(&path).unwrap();
        assert_eq!(prefs.lines().count(), 2);
        for problem in ["forbiddenReference", "discouragedReference"] {
            assert!(prefs.contains(&format!("org.eclipse.jdt.core.compiler.problem.{problem}=warning\n")));
        }
        assert_eq!(options.pointer("/settings/java/format/tabSize"), Some(&json!(4)));
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        configure_java_compiler(&mut cfg, &cache, &InspectionSettings::default());
        assert_eq!(std::fs::metadata(path).unwrap().modified().unwrap(), modified);
        assert_eq!(self::options(&cfg), options);
    }

    #[test]
    fn explicit_compiler_settings_keep_priority() {
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = custom_server("jdtls", &LanguageServerSettings::default());
        merge_init_options(&mut cfg, json!({"settings": {"java": {"settings": {"url": "own.prefs"}}}}));
        configure_java_compiler(&mut cfg, tmp.path(), &InspectionSettings::default());
        assert_eq!(options(&cfg).pointer("/settings/java/settings/url"), Some(&json!("own.prefs")));

        for settings in [
            json!({"java": {"settings": {"url": "custom.prefs"}}}),
            json!({"settings": {"java": {"settings": {"url": "custom.prefs"}}}}),
        ] {
            cfg.settings = None;
            let mut s = Settings::default();
            s.language_servers.insert(
                "jdtls".into(),
                LanguageServerSettings { settings: Some(settings.clone()), ..Default::default() },
            );
            server_protocol_overrides(&mut cfg, &s);
            assert_eq!(cfg.settings, Some(settings));
        }
        let mut s = Settings::default();
        s.language_servers.insert(
            "jdtls".into(),
            LanguageServerSettings {
                initialization_options: Some(json!({"settings": {"java": {"settings": {"url": "user.prefs"}}}})),
                ..Default::default()
            },
        );
        server_protocol_overrides(&mut cfg, &s);
        assert_eq!(options(&cfg).pointer("/settings/java/settings/url"), Some(&json!("user.prefs")));
    }
}

#[cfg(test)]
mod java_compliance_tests {
    #[test]
    fn maps_every_java_language_level_to_jdt_compliance() {
        let c = |l: &str| super::java_compliance(l);
        assert_eq!(c("6"), Some(("6".into(), "1.6".into())));
        assert_eq!(c("1.7"), Some(("7".into(), "1.7".into())));
        assert_eq!(c("8"), Some(("8".into(), "1.8".into())));
        assert_eq!(c(" 1.8 "), Some(("8".into(), "1.8".into())));
        assert_eq!(c("14"), Some(("14".into(), "14".into())));
        assert_eq!(c("25"), Some(("25".into(), "25".into())));
        assert_eq!(c("1.14"), None);
        assert_eq!(c("4"), None);
        assert_eq!(c(""), None);
        assert_eq!(c("latest"), None);
    }
}
