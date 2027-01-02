//! The Maven command, its settings files and repository, and the options of a run.

use super::*;

/// `mvn` of the configured Maven home (`languages.java.maven.home`): the
/// executable itself, `<home>/bin/mvn` or `<bin>/mvn`; else of the Maven the project
/// pins for mise / asdf when it has no Maven wrapper. With `maven.daemon` on, the
/// Maven Daemon (`mvnd`) replaces all of that — it embeds its own Maven — unless
/// it is not installed or the runner JRE is older than the Java 17 its daemon
/// needs, in which case the build stays on mvn (with a logged warning).
pub fn maven_command(root: &Path, s: &Settings) -> Option<PathBuf> {
    if s.languages.java.maven.daemon {
        match mvnd_command(root, s) {
            // Without a selected JDK, mvnd picks its own Java, which may still be new enough.
            Some(mvnd) if maven_jdk(root, s, None).is_none_or(|j| j.major >= 17) => return Some(mvnd),
            Some(_) => tracing::warn!(
                "Maven daemon: the runner JRE is older than the Java 17 its daemon needs; building with mvn"
            ),
            None => tracing::warn!("Maven daemon is enabled but mvnd was not found; building with mvn"),
        }
    }
    plain_maven(root, s)
}

/// [`maven_command`] without the Maven Daemon.
pub(crate) fn plain_maven(root: &Path, s: &Settings) -> Option<PathBuf> {
    let Some(p) = setting_path(root, &s.languages.java.maven.home) else {
        if root.join("mvnw").is_file() || root.join("mvnw.cmd").is_file() {
            return None;
        }
        let (dir, _) = pinned::pinned_install(root, Tool::Maven)?;
        let homes = std::iter::once(dir.clone()).chain(std::fs::read_dir(&dir).ok()?.flatten().map(|e| e.path()));
        return homes.map(|h| h.join("bin").join(MVN)).find(|c| c.is_file());
    };
    configured_maven(p)
}

pub(crate) const MVN: &str = if cfg!(windows) { "mvn.cmd" } else { "mvn" };

pub(crate) fn configured_maven(p: PathBuf) -> Option<PathBuf> {
    let found = [p.clone(), p.join("bin").join(MVN), p.join(MVN)].into_iter().find(|c| c.is_file());
    if found.is_none() {
        tracing::warn!("Maven home {} has no {MVN}", p.display());
    }
    found
}

/// The sbt launcher of Settings › sbt: `home` itself, `<home>/bin/sbt` or `<home>/sbt`.
/// `None` = no home set (or none of those exists): the build's own launcher stays.
pub fn sbt_command(root: &Path, s: &Settings) -> Option<PathBuf> {
    let name = if cfg!(windows) { "sbt.bat" } else { "sbt" };
    let p = setting_path(root, &s.languages.sbt.home)?;
    let found = [p.clone(), p.join("bin").join(name), p.join(name)].into_iter().find(|c| c.is_file());
    if found.is_none() {
        tracing::warn!("sbt home {} has no {name}", p.display());
    }
    found
}

/// The `mvnd` executable when the Maven Daemon is enabled: the configured home
/// (`languages.java.maven.mvndHome`, the executable itself or `<home>/bin/mvnd`),
/// else `$MVND_HOME`, else `mvnd` on `PATH`, else the common Homebrew / sdkman
/// locations. `None` = not found; the caller falls back to `mvn`.
pub fn mvnd_command(root: &Path, s: &Settings) -> Option<PathBuf> {
    let name = if cfg!(windows) { "mvnd.cmd" } else { "mvnd" };
    if let Some(p) = setting_path(root, &s.languages.java.maven.mvnd_home) {
        let found = [p.clone(), p.join("bin").join(name), p.join(name)].into_iter().find(|c| c.is_file());
        if found.is_none() {
            tracing::warn!("Maven Daemon home {} has no {name}", p.display());
        }
        return found;
    }
    if let Some(home) = std::env::var_os("MVND_HOME").map(PathBuf::from) {
        let found = [home.join("bin").join(name), home.join(name)].into_iter().find(|c| c.is_file());
        if found.is_none() {
            tracing::warn!("MVND_HOME {} has no {name}", home.display());
        }
        return found;
    }
    if let Some(found) = crate::exec::which(name) {
        return Some(found);
    }
    if let Some(home) = crate::home_dir() {
        let sdkman = home.join(".sdkman/candidates/mvnd/current");
        let candidates = [
            sdkman.join("bin").join(name),
            PathBuf::from("/opt/homebrew/opt/mvnd").join("bin").join(name),
            PathBuf::from("/usr/local/opt/mvnd").join("bin").join(name),
        ];
        return candidates.into_iter().find(|c| c.is_file());
    }
    None
}

/// Settings › Build Tools › Maven › Automatically download sources and Always update
/// snapshots → jdtls `java.maven.downloadSources` / `java.maven.updateSnapshots`.
pub fn configure_maven_sources(cfg: &mut LanguageServerConfig, s: &Settings) {
    if cfg.name != "jdtls" {
        return;
    }
    let m = &s.languages.java.maven;
    merge(
        cfg.settings.get_or_insert_with(|| json!({})),
        json!({"java": {"maven": {"downloadSources": m.download_sources, "updateSnapshots": m.update_snapshots}}}),
    );
}

/// Maven options from settings, placed before the goals: `-s <settings.xml>`,
/// `-t <toolchains.xml>`, `-Dmaven.repo.local=<dir>`, `-T <count>`, `-P <profiles>` and `-U`.
pub fn maven_options(root: &Path, s: &Settings) -> Vec<String> {
    let m = &s.languages.java.maven;
    let mut out = Vec::new();
    if let Some(file) = setting_path(root, &m.user_settings) {
        out.extend(["-s".to_owned(), file.to_string_lossy().into_owned()]);
    }
    if let Some(file) = setting_path(root, &m.toolchains) {
        out.extend(["-t".to_owned(), file.to_string_lossy().into_owned()]);
    }
    if let Some(dir) = setting_path(root, &m.local_repository) {
        out.push(format!("-Dmaven.repo.local={}", dir.to_string_lossy()));
    }
    if let Some(threads) = m.thread_count() {
        out.extend(["-T".to_owned(), threads.to_owned()]);
    }
    if let Some(profiles) = non_empty(&m.active_profiles) {
        out.extend(["-P".to_owned(), profiles.to_owned()]);
    }
    if m.update_snapshots {
        out.push("-U".to_owned());
    }
    out
}

fn maven_settings_prefixes(args: &[String]) -> Vec<usize> {
    let mut prefixes = vec![0];
    let mut i = 0;
    while i < args.len() {
        let Some(n) = maven_option_len(&args[i..]) else { break };
        i += n;
        prefixes.push(i);
    }
    prefixes
}

pub(crate) fn generated_maven_goal(config: &RunConfig) -> bool {
    config.id.starts_with("maven:goal:") && config.extras.params.is_empty()
}

pub(crate) fn maven_goal_prefix(config: &RunConfig) -> Option<usize> {
    let (_, goals) = config.id.split_once(".xml:")?;
    maven_settings_prefixes(&config.args)
        .into_iter()
        .find(|&start| (start + 1..=config.args.len()).any(|end| config.args[start..end].join(" ") == goals))
}

/// Applies the current Maven settings at launch, including temporary configurations
/// made before build-tool defaults stopped being stored in their command and arguments.
pub fn prepare_maven_run(config: &mut RunConfig, root: &Path, s: &Settings) {
    prepare_maven_run_in(config, root, None, s)
}

/// [`prepare_maven_run`] with the primary project and its settings: a workspace member that
/// chooses no Maven runner JRE and no JDK of its own runs on the primary project's.
pub fn prepare_maven_run_in(config: &mut RunConfig, root: &Path, fallback: Option<(&Path, &Settings)>, s: &Settings) {
    let mut detected = config.detected;
    if generated_maven_goal(config) {
        // The id records the user's original goals; only the settings prefix before them is derived.
        if let Some(prefix) = maven_goal_prefix(config) {
            config.args.drain(..prefix);
        }
        let name = config.command.rsplit(['/', '\\']).next().unwrap_or_default().to_ascii_lowercase();
        if !matches!(name.as_str(), "mvnw" | "mvnw.cmd" | "mvnw.bat") {
            config.command = "mvn".into();
            if maven_command(root, s).is_none() {
                let cwd = config.cwd.as_ref().map_or_else(|| root.to_path_buf(), |dir| root.join(dir.as_ref()));
                for dir in cwd.ancestors().take_while(|dir| dir.starts_with(root)) {
                    let wrapper = dir.join(if cfg!(windows) { "mvnw.cmd" } else { "mvnw" });
                    if wrapper.is_file() {
                        config.command = wrapper.to_string_lossy().into_owned();
                        break;
                    }
                }
            }
        }
    } else if config.detected || config.id.starts_with("context:") {
        let saved = ide_run::load_user_configs(root).unwrap_or_default();
        let id = config
            .id
            .strip_prefix("context:target:context:")
            .or_else(|| config.id.strip_prefix("context:"))
            .unwrap_or(&config.id);
        let id = id.strip_prefix("workspace:").and_then(|id| id.split_once(':')).map_or(id, |(_, id)| id);
        let source = ide_run::detect(root)
            .into_iter()
            .chain(saved.iter().cloned())
            .filter(|base| base.kind == "maven" && (id == base.id || id.starts_with(&format!("{}:", base.id))))
            .max_by_key(|base| base.id.len())
            .filter(|base| !saved.iter().any(|user| user.id == base.id));
        if let Some(base) = source.filter(|_| config.extras.params.is_empty()) {
            if let Some(prefix) = maven_settings_prefixes(&config.args)
                .into_iter()
                .find(|&start| config.args[start..].starts_with(&base.args))
            {
                config.args.drain(..prefix);
            }
            config.command = base.command;
        } else {
            detected = false;
        }
    }
    let original = config.detected;
    config.detected = detected;
    apply_to_run_configs_in(std::slice::from_mut(config), root, fallback.map(|(root, _)| root), s);
    if let Some((fallback_root, fallback_settings)) = fallback
        && config.kind == "maven"
        && s.languages.java.maven.runner_jre.trim().is_empty()
        && project_jdk(root, s).is_none()
    {
        let env = maven_build_env(fallback_root, fallback_settings, None);
        apply_java_home(config, &env, java_home_is_derived(config));
        for (key, value) in env {
            config.env.entry(key).or_insert(value);
        }
    }
    config.detected = original;
}

/// The user `settings.xml` from settings, else the existing one `-s` in `.mvn/maven.config`
/// names, as `mvn` reads it; `None` = Maven's default (`~/.m2/settings.xml`).
pub(crate) fn maven_user_settings(root: &Path, m: &ide_core::settings::MavenSettings) -> Option<PathBuf> {
    maven_user_settings_in(root, root, m)
}

/// [`maven_user_settings`] of the Maven project in `dir`, one of those of the project at `root`.
fn maven_user_settings_in(root: &Path, dir: &Path, m: &ide_core::settings::MavenSettings) -> Option<PathBuf> {
    setting_path(root, &m.user_settings).or_else(|| ide_core::maven_config::MavenConfig::user_settings_in(dir))
}

/// The local repository the Maven options of the project at `root` name
/// ([`MavenConfig::local_repository_in`]). Gradle builds don't read them.
///
/// [`MavenConfig::local_repository_in`]: ide_core::maven_config::MavenConfig::local_repository_in
pub fn project_maven_repository(root: &Path) -> Option<PathBuf> {
    if is_gradle_build(root) { None } else { maven_options_repository(root) }
}

/// The local repository the options of a Maven run in `root` name.
fn maven_options_repository(root: &Path) -> Option<PathBuf> {
    let var = |name: &str| ide_core::process::host_var_os_in(root, name);
    ide_core::maven_config::MavenConfig::local_repository_in(root, &crate::home_dir()?, var)
}

/// The Maven local repository: the one configured in Settings, else the one the project's Maven
/// options name, else the one the `settings.xml` files name ([`settings_repository`]);
/// `None` = the default of the user ([`default_maven_repository`]).
pub fn maven_local_repository(root: &Path, s: &Settings) -> Option<PathBuf> {
    maven_local_repository_in(root, root, s)
}

/// [`maven_local_repository`] of the Maven project in `dir`, one of those of the project at `root`.
pub fn maven_local_repository_in(root: &Path, dir: &Path, s: &Settings) -> Option<PathBuf> {
    let m = &s.languages.java.maven;
    // Another folder than `root` is known to be a Maven project's, also with a `pom-*.xml` beside a Gradle build.
    let own = || if dir == root { project_maven_repository(root) } else { maven_options_repository(dir) };
    setting_path(root, &m.local_repository)
        .or_else(own)
        .or_else(|| settings_repository(root, dir, s, &crate::home_dir()?))
}

/// `<localRepository>` as Maven merges its settings: the user `settings.xml`
/// ([`maven_user_settings`], else `~/.m2/settings.xml`) wins over the installation's
/// ([`maven_global_settings`]), which Gradle doesn't read. When neither names one, `~/.m2/repository`
/// for the former user settings (Maven reads no others then) and `None` for the latter.
pub(crate) fn settings_repository(root: &Path, dir: &Path, s: &Settings, home: &Path) -> Option<PathBuf> {
    let installed = || {
        let maven = dir != root || !is_gradle_build(root);
        maven.then(|| maven_global_settings(root, s))?.and_then(|file| settings_local_repository(&file, home))
    };
    let m2 = home.join(".m2");
    match maven_user_settings_in(root, dir, &s.languages.java.maven) {
        Some(file) => {
            Some(settings_local_repository(&file, home).or_else(installed).unwrap_or_else(|| m2.join("repository")))
        }
        None if settings_local_repository(&m2.join("settings.xml"), home).is_some() => None,
        None => installed(),
    }
}

/// The local repository a plain `mvn` uses when nothing is configured: `<localRepository>` of
/// `~/.m2/settings.xml`, else `~/.m2/repository`.
pub fn default_maven_repository() -> Option<PathBuf> {
    default_maven_repository_in(&crate::home_dir()?)
}

pub(crate) fn default_maven_repository_in(home: &Path) -> Option<PathBuf> {
    let m2 = home.join(".m2");
    Some(settings_local_repository(&m2.join("settings.xml"), home).unwrap_or_else(|| m2.join("repository")))
}

/// Use the build model's expansion but don't pass unresolved placeholders to language servers.
fn settings_local_repository(file: &Path, home: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(file).ok()?;
    let repo = crate::java::xml_value(&crate::lombok::strip_xml_comments(&text), "localRepository")?;
    let repo = ide_core::maven_config::expand_local_repository(&repo, home);
    (!repo.is_empty() && !repo.contains("${")).then(|| PathBuf::from(repo))
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// `settings_xml` with `<localRepository>` set to `repo`: an existing one is replaced, else
/// one goes right after the `<settings>` open tag. `None` without a `<settings>` element.
pub(crate) fn with_local_repository(settings_xml: &str, repo: &str) -> Option<String> {
    use crate::maven_profiles::{find_tag, mask_comments};
    let masked = mask_comments(settings_xml);
    let element = format!("<localRepository>{}</localRepository>", xml_escape(repo));
    if let Some(start) = find_tag(&masked, "<localRepository", 0) {
        let open_end = start + masked[start..].find('>')?;
        let end = if masked[..open_end].ends_with('/') {
            open_end + 1
        } else {
            let close = open_end + masked[open_end..].find("</localRepository")?;
            close + masked[close..].find('>')? + 1
        };
        return Some(format!("{}{element}{}", &settings_xml[..start], &settings_xml[end..]));
    }
    let start = find_tag(&masked, "<settings", 0)?;
    let end = start + masked[start..].find('>')?;
    if let Some(open) = masked[..end].strip_suffix('/') {
        let open = settings_xml[..open.len()].trim_end();
        return Some(format!("{open}>{element}</settings>{}", &settings_xml[end + 1..]));
    }
    Some(format!("{}{element}{}", &settings_xml[..=end], &settings_xml[end + 1..]))
}

/// The user settings m2e (the JDTLS Maven import) reads, as a file and its text: the user
/// `settings.xml` ([`maven_user_settings`]), else `~/.m2/settings.xml`, with the local
/// repository of Settings or the project's Maven options as its `<localRepository>`. m2e reads
/// mirrors, servers and the local repository from this file only, never from `-Dmaven.repo.local`, which is how the IDE's
/// own `mvn` runs get the configured repository (#1739). The file is `None` when there is none.
pub(crate) fn m2e_user_settings(root: &Path, s: &Settings, home: &Path) -> (Option<PathBuf>, String) {
    let m = &s.languages.java.maven;
    let file =
        maven_user_settings(root, m).or_else(|| Some(home.join(".m2").join("settings.xml")).filter(|f| f.is_file()));
    let text = file
        .as_ref()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .unwrap_or_else(|| "<settings>\n</settings>\n".into());
    match setting_path(root, &m.local_repository).or_else(|| project_maven_repository(root)) {
        Some(repo) => {
            let merged = with_local_repository(&text, &repo.to_string_lossy());
            (file, merged.unwrap_or(text))
        }
        None => (file, text),
    }
}

fn write_m2e_settings(root: &Path, text: &str) -> Option<PathBuf> {
    let file = ide_core::project_dir::path(root, "maven-settings.xml");
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).ok()?;
    }
    match std::fs::read_to_string(&file) {
        Ok(existing) if existing == text => {}
        _ => std::fs::write(&file, text).ok()?,
    }
    Some(file)
}

/// The user settings file m2e should read (see [`m2e_user_settings`]): the user
/// `settings.xml` as it is when no local repository is configured or it already names that
/// one, else a derived copy under `<root>/.openidea/`. `None` = m2e's default applies.
pub fn maven_user_settings_for_m2e(root: &Path, s: &Settings) -> Option<PathBuf> {
    maven_user_settings_for_m2e_in(root, s, &crate::home_dir().unwrap_or_default())
}

/// The user `settings.xml` java-analyzer should use for Maven imports. When the IDE overrides
/// the local repository, use the derived settings file that preserves mirrors and credentials
/// while pointing Maven at that repository; otherwise pass through the settings file selected
/// by Settings or `.mvn/maven.config`.
pub fn maven_user_settings_for_java_analyzer(root: &Path, s: &Settings) -> Option<PathBuf> {
    if setting_path(root, &s.languages.java.maven.local_repository).is_some() {
        maven_user_settings_for_m2e(root, s)
    } else {
        maven_user_settings(root, &s.languages.java.maven)
    }
}

pub(crate) fn maven_user_settings_for_m2e_in(root: &Path, s: &Settings, home: &Path) -> Option<PathBuf> {
    let m = &s.languages.java.maven;
    setting_path(root, &m.local_repository)?;
    let configured = maven_user_settings(root, m);
    let (file, text) = m2e_user_settings(root, s, home);
    if file.as_ref().and_then(|f| std::fs::read_to_string(f).ok()).is_some_and(|original| original == text) {
        return file;
    }
    write_m2e_settings(root, &text).or(configured)
}

/// `conf/settings.xml` of the Maven installation the IDE's `mvn` runs use (Settings ›
/// Maven home, a version manager's pin, else `mvn` on `PATH`; none with a project wrapper):
/// `mvn` reads its mirrors and repositories as global settings, m2e only when told to.
pub fn maven_global_settings(root: &Path, s: &Settings) -> Option<PathBuf> {
    let mvn = match maven_command(root, s) {
        Some(mvn) => mvn,
        None if root.join("mvnw").is_file() || root.join("mvnw.cmd").is_file() => return None,
        None => crate::exec::which("mvn")?,
    };
    let mvn = dunce::canonicalize(&mvn).unwrap_or(mvn);
    let file = mvn.parent()?.parent()?.join("conf").join("settings.xml");
    file.is_file().then_some(file)
}

/// Excludes project-relative Maven POM paths and the project's excluded folders (everything
/// below them, such as checkouts in `.worktrees`) from JDTLS import, preserving user exclusions.
/// `build_files` (`file:` URIs), when given, are the only build files jdtls imports: the
/// exclusions cannot leave out a module of a reactor jdtls imports, and its folder scan
/// doesn't reach a POM linked below another Maven project's folder.
pub fn configure_maven_import(
    cfg: &mut LanguageServerConfig,
    root: &Path,
    excluded_poms: &[PathBuf],
    excluded_folders: &[String],
    build_files: Option<&[String]>,
) {
    if cfg.name != "jdtls" {
        return;
    }
    let mut options =
        cfg.initialization_options.as_ref().and_then(|v| serde_json::to_value(v).ok()).unwrap_or_else(|| json!({}));
    if let Some(settings) = &cfg.settings {
        merge(&mut options, settings.clone());
    }
    let mut exclusions = options
        .pointer("/java/import/exclusions")
        .or_else(|| options.pointer("/settings/java/import/exclusions"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_else(|| {
            vec![
                json!("**/node_modules/**"),
                json!("**/.metadata/**"),
                json!("**/archetype-resources/**"),
                json!("**/META-INF/maven/**"),
            ]
        });
    // Java NIO glob syntax treats these characters specially even in literal paths.
    let glob = |directory: &Path| -> String {
        let directory = directory.to_string_lossy().replace('\\', "/");
        directory.chars().flat_map(|c| if "*?[]{}\\".contains(c) { vec!['\\', c] } else { vec![c] }).collect()
    };
    for pom in excluded_poms {
        exclusions.push(json!(glob(root.join(pom).parent().unwrap_or(root))));
    }
    // Builds below an excluded folder repeat the coordinates of the project's own builds (a
    // checkout of the same repository) and would take their place: one project per name.
    for folder in excluded_folders.iter().map(|f| f.trim_matches('/')).filter(|f| !f.is_empty()) {
        let folder = glob(&root.join(folder));
        exclusions.push(json!(format!("{folder}/**")));
        exclusions.push(json!(folder));
    }
    if let Some(files) = build_files {
        merge_init_options(cfg, json!({"projectConfigurations": files}));
    }
    if !excluded_poms.is_empty() || !excluded_folders.is_empty() {
        merge_init_options(cfg, json!({"settings": {"java": {"import": {"exclusions": exclusions}}}}));
        if let Some(settings) = &mut cfg.settings {
            merge(
                settings,
                json!({"java": {"import": {"exclusions": exclusions}}, "settings": {"java": {"import": {"exclusions": exclusions}}}}),
            );
        }
        // A fresh workspace cannot retain Maven projects imported before unlinking.
        if let Some(index) = cfg.args.iter().position(|arg| arg == "-data")
            && let Some(workspace) = cfg.args.get_mut(index + 1)
        {
            let mut hash = 0xcbf29ce484222325u64;
            let excluded = excluded_poms.iter().map(|pom| pom.to_string_lossy()).chain(
                // Folders hash apart from POMs of the same name; projects without excluded
                // folders keep the workspace their unlinked POMs already had.
                excluded_folders.iter().map(|f| format!("folder:{f}").into()),
            );
            for path in excluded {
                for byte in path.bytes().chain([0]) {
                    hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
                }
            }
            *workspace = format!("{workspace}-maven-{hash:016x}");
        }
    }
}

pub(crate) fn maven_option_flag(arg: &str) -> Option<&'static str> {
    for (short, long) in
        [("-s", "--settings"), ("-t", "--toolchains"), ("-T", "--threads"), ("-P", "--activate-profiles")]
    {
        if arg.starts_with(short) || arg == long || arg.starts_with(&format!("{long}=")) {
            return Some(short);
        }
    }
    if arg == "-U" || arg == "--update-snapshots" {
        return Some("-U");
    }
    arg.starts_with("-Dmaven.repo.local=").then_some("-Dmaven.repo.local")
}

fn maven_option_len(args: &[String]) -> Option<usize> {
    let arg = args.first()?;
    maven_option_flag(arg)?;
    let separate = matches!(
        arg.as_str(),
        "-s" | "--settings" | "-t" | "--toolchains" | "-T" | "--threads" | "-P" | "--activate-profiles"
    );
    Some(if separate { 2.min(args.len()) } else { 1 })
}

/// [`maven_options`] grouped with each option's value.
pub(crate) fn maven_option_groups(options: &[String]) -> Vec<&[String]> {
    let mut groups = Vec::new();
    let mut i = 0;
    while i < options.len() {
        let n = maven_option_len(&options[i..]).unwrap_or(1);
        groups.push(&options[i..i + n]);
        i += n;
    }
    groups
}

/// Whether the configuration sets the same option, including attached and long forms.
fn sets_maven_option(args: &[String], group: &[String]) -> bool {
    let Some(flag) = group.first().and_then(|a| maven_option_flag(a)) else { return true };
    if flag == "-Dmaven.repo.local" {
        return ide_core::maven_config::local_repository_option(args).is_some();
    }
    args.iter().any(|a| maven_option_flag(a) == Some(flag))
}

/// Settings options precede the goals. Tool-window checkbox profiles are additive;
/// profiles explicitly typed in the configuration replace the Settings profiles.
pub(crate) fn add_maven_options(args: &mut Vec<String>, options: &[String], additive_profiles: bool) {
    let missing: Vec<String> = maven_option_groups(options)
        .into_iter()
        .filter(|g| {
            if additive_profiles && g[0] == "-P" {
                !args.windows(g.len()).any(|w| w == *g)
            } else {
                !sets_maven_option(args, g)
            }
        })
        .flatten()
        .cloned()
        .collect();
    args.splice(0..0, missing);
}

/// The Maven environment from Settings (the runner JRE), applied to `c`: a derived `JAVA_HOME`
/// is replaced, an explicit one stays (see [`apply_java_home`]).
pub fn apply_maven_env(c: &mut RunConfig, root: &Path, s: &Settings) {
    let env = maven_build_env(root, s, None);
    apply_java_home(c, &env, java_home_is_derived(c));
    for (key, value) in env {
        c.env.entry(key).or_insert(value);
    }
}

#[cfg(test)]
mod maven_linkage_tests {
    use super::*;

    #[test]
    fn hybrid_vtsls_gets_one_server_a_full_heap_and_no_type_acquisition() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        // The Vue package the hybrid block finds through the command's package dir.
        let bin = root.join("tools/node_modules/.bin/vue-language-server");
        let pkg = root.join("tools/node_modules/@vue/language-server/package.json");
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        std::fs::create_dir_all(pkg.parent().unwrap()).unwrap();
        std::fs::write(&bin, "#!/bin/sh\n").unwrap();
        std::fs::write(&pkg, "{}").unwrap();
        let mut s = Settings::default();
        s.tools
            .insert(vue::SERVER.into(), ide_core::settings::ToolSettings { path: bin.to_string_lossy().into_owned() });
        std::fs::write(root.join("package.json"), r#"{"dependencies":{"vue":"^3.5.0"}}"#).unwrap();
        std::fs::write(root.join("tsconfig.json"), "{}").unwrap();
        let mut cfg = custom_server("vtsls", &LanguageServerSettings::default());
        configure_server(&mut cfg, root, root, &s);
        let options = serde_json::to_value(cfg.initialization_options).unwrap();
        assert_eq!(options.pointer("/typescript/tsserver/useSyntaxServer"), Some(&json!("never")));
        assert_eq!(options.pointer("/typescript/tsserver/maxTsServerMemory"), Some(&json!(8192)));
        assert_eq!(options.pointer("/typescript/disableAutomaticTypeAcquisition"), Some(&json!(true)));
        // A user-set limit wins over the automatic one.
        s.languages.typescript.tsserver_max_memory = 6144;
        let mut cfg = custom_server("vtsls", &LanguageServerSettings::default());
        configure_server(&mut cfg, root, root, &s);
        let options = serde_json::to_value(cfg.initialization_options).unwrap();
        assert_eq!(options.pointer("/typescript/tsserver/maxTsServerMemory"), Some(&json!(6144)));
    }

    #[test]
    fn vtsls_offers_move_to_file_and_logs_only_when_asked() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = Settings::default();
        let options = |s: &Settings| {
            let mut cfg = custom_server("vtsls", &LanguageServerSettings::default());
            configure_server(&mut cfg, tmp.path(), tmp.path(), s);
            serde_json::to_value(cfg.initialization_options).unwrap()
        };
        let off = options(&s);
        assert_eq!(off.pointer("/vtsls/enableMoveToFileCodeAction"), Some(&json!(true)));
        assert!(off.pointer("/typescript/tsserver/log").is_none());
        s.languages.typescript.tsserver_log = TsServerLog::Verbose;
        assert_eq!(options(&s).pointer("/typescript/tsserver/log"), Some(&json!("verbose")));
    }

    #[test]
    fn vtsls_probes_the_tsconfig_plugins_but_not_its_global_ones() {
        let tmp = tempfile::tempdir().unwrap();
        let (root, data) = (tmp.path().join("app"), tmp.path().join("data"));
        std::fs::create_dir_all(root.join("node_modules/next")).unwrap();
        std::fs::create_dir_all(root.join("node_modules/@vue/typescript-plugin")).unwrap();
        let vtsls = || {
            let mut cfg = custom_server("vtsls", &LanguageServerSettings::default());
            cfg.tsserver_project = true;
            merge_init_options(
                &mut cfg,
                json!({ "vtsls": { "tsserver": { "globalPlugins": [{ "name": vue::PLUGIN }] } } }),
            );
            cfg
        };
        let probed = |cfg: &LanguageServerConfig| {
            serde_json::to_value(&cfg.initialization_options)
                .unwrap()
                .pointer("/typescript/tsserver/pluginPaths")
                .cloned()
        };
        std::fs::write(root.join("tsconfig.json"), r#"{"compilerOptions":{"strict":true}}"#).unwrap();
        let mut cfg = vtsls();
        assert!(!configure_tsconfig_plugins(&mut cfg, &root, &data));
        assert_eq!(probed(&cfg), None);

        let plugins = format!(r#"[{{"name":"next"}},{{"name":"{}"}}]"#, vue::PLUGIN);
        std::fs::write(root.join("tsconfig.json"), format!(r#"{{"compilerOptions":{{"plugins":{plugins}}}}}"#))
            .unwrap();
        let mut cfg = vtsls();
        assert!(configure_tsconfig_plugins(&mut cfg, &root, &data));
        let location = PathBuf::from(probed(&cfg).unwrap()[0].as_str().unwrap());
        assert!(location.starts_with(&data) && location.join("node_modules/next/index.js").is_file());
        // The IDE's Vue plugin is not replaced by the project's.
        assert!(!location.join("node_modules").join(vue::PLUGIN).exists());
        // TypeScript 7's native server hosts no plugins.
        let mut native = vtsls();
        native.tsserver_project = false;
        assert!(!configure_tsconfig_plugins(&mut native, &root, &data));
    }

    fn vue_install(prefix: &Path) -> (PathBuf, PathBuf) {
        let bin = crate::tests::npm_shim(&prefix.join("bin"), vue::SERVER);
        let package = prefix.join("lib").join("node_modules").join("@vue/language-server");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(package.join("package.json"), "{}").unwrap();
        (bin, package)
    }

    #[test]
    fn vtsls_finds_vue_beside_the_selected_node() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let node = root.join("node");
        let (_, package) = vue_install(&node);
        let mut s = Settings::default();
        s.languages.node.interpreter = node.join("bin").join(exe("node")).to_string_lossy().into_owned();
        let native = workspace_typescript_7(root, &mut s);
        let mut plain = crate::tests::server("vtsls");
        configure_server(&mut plain, root, root, &s);
        assert_eq!(Path::new(&plain.command), native);

        std::fs::write(root.join("Panel.vue"), "<template/>").unwrap();
        let mut cfg = crate::tests::server("vtsls");
        configure_server(&mut cfg, root, root, &s);
        assert_eq!(cfg.command, "vtsls");
        assert_eq!(global_plugins(&cfg).unwrap()[0], vue::tsserver_plugin(&package));
    }

    #[test]
    fn vtsls_finds_vue_at_the_language_server_command() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("Panel.vue"), "<template/>").unwrap();
        let mut s = Settings::default();
        let (tool, tools_package) = vue_install(&root.join("tools"));
        s.tools
            .insert(vue::SERVER.into(), ide_core::settings::ToolSettings { path: tool.to_string_lossy().into_owned() });
        let (command, package) = vue_install(&root.join("other"));
        let plugin = |s: &Settings| {
            let mut cfg = crate::tests::server("vtsls");
            configure_server(&mut cfg, root, root, s);
            global_plugins(&cfg).unwrap()[0].clone()
        };
        s.language_servers.entry(vue::SERVER.into()).or_default().command = command.to_string_lossy().into_owned();
        assert_eq!(plugin(&s), vue::tsserver_plugin(&package));
        let default = vue::tsserver_plugin(&tools_package);
        s.language_servers.get_mut(vue::SERVER).unwrap().enabled = false;
        assert_eq!(plugin(&s), default);
        let entry = s.language_servers.get_mut(vue::SERVER).unwrap();
        entry.enabled = true;
        entry.command = "  ".into();
        assert_eq!(plugin(&s), default);
        let wrapper = crate::tests::npm_shim(root, "wrapper");
        s.language_servers.get_mut(vue::SERVER).unwrap().command = wrapper.to_string_lossy().into_owned();
        assert_eq!(plugin(&s), default);
    }

    #[test]
    fn typescript_7_keeps_vtsls_when_the_vue_server_is_installed() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        // The Vue server, as the hybrid block finds it through the tool's package dir.
        let bin = root.join("tools/node_modules/.bin/vue-language-server");
        let pkg = root.join("tools/node_modules/@vue/language-server/package.json");
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        std::fs::create_dir_all(pkg.parent().unwrap()).unwrap();
        std::fs::write(&bin, "#!/bin/sh\n").unwrap();
        std::fs::write(&pkg, "{}").unwrap();
        let mut s = Settings::default();
        s.tools
            .insert(vue::SERVER.into(), ide_core::settings::ToolSettings { path: bin.to_string_lossy().into_owned() });
        // A Vue project whose TypeScript is 7: the native executable would take over.
        std::fs::write(root.join("package.json"), r#"{"dependencies":{"vue":"^3.0.0"}}"#).unwrap();
        let native = workspace_typescript_7(root, &mut s);

        // vtsls hosts the Vue plugin's tsserver; the native server cannot, so it loses.
        let mut cfg = crate::tests::server("vtsls");
        configure_server(&mut cfg, root, root, &s);
        assert_eq!(cfg.command, "vtsls");
        assert_eq!(
            serde_json::to_value(cfg.initialization_options).unwrap().pointer("/vtsls/tsserver/globalPlugins/0/name"),
            Some(&json!("@vue/typescript-plugin"))
        );
        assert_eq!(cfg.tsserver_project_extras.extensions, [vue::EXTENSION.to_string()]);

        // typescript-language-server gets no plugin route: the native server still applies.
        let mut cfg = crate::tests::server("typescript-language-server");
        configure_server(&mut cfg, root, root, &s);
        assert_eq!(Path::new(&cfg.command), native);
    }

    /// TypeScript 7 installed in `root`'s `node_modules` and selected; its native executable.
    fn workspace_typescript_7(root: &Path, s: &mut Settings) -> PathBuf {
        let modules = root.join("node_modules");
        let os = match std::env::consts::OS {
            "macos" => "darwin",
            "windows" => "win32",
            os => os,
        };
        let arch = match std::env::consts::ARCH {
            "aarch64" => "arm64",
            "x86_64" => "x64",
            arch => arch,
        };
        std::fs::create_dir_all(modules.join("typescript/lib")).unwrap();
        std::fs::write(modules.join("typescript/package.json"), r#"{"name":"typescript","version":"7.0.2"}"#).unwrap();
        let native = modules.join(format!("@typescript/typescript-{os}-{arch}/lib")).join(crate::exe("tsc"));
        std::fs::create_dir_all(native.parent().unwrap()).unwrap();
        std::fs::write(&native, "").unwrap();
        s.languages.typescript.version = "workspace".into();
        native
    }

    /// The Svelte server tool under `root/tools`, with `typescript-svelte-plugin` when `plugin`.
    fn svelte_tool(root: &Path, plugin: bool) -> Settings {
        let bin = root.join("tools/node_modules/.bin/svelteserver");
        for file in [&bin, &root.join("tools/node_modules/svelte-language-server/package.json")] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "{}").unwrap();
        }
        if plugin {
            let manifest = root.join("tools/node_modules").join(svelte::PLUGIN).join("package.json");
            std::fs::create_dir_all(manifest.parent().unwrap()).unwrap();
            std::fs::write(manifest, "{}").unwrap();
        }
        let mut s = Settings::default();
        s.tools.insert(
            svelte::COMMAND.into(),
            ide_core::settings::ToolSettings { path: bin.to_string_lossy().into_owned() },
        );
        s
    }

    fn global_plugins(cfg: &LanguageServerConfig) -> Option<Value> {
        serde_json::to_value(&cfg.initialization_options).unwrap().pointer("/vtsls/tsserver/globalPlugins").cloned()
    }

    #[test]
    fn typescript_7_wins_over_the_svelte_plugin() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut s = svelte_tool(root, true);
        std::fs::write(root.join("package.json"), r#"{"devDependencies":{"svelte":"^5.0.0"}}"#).unwrap();
        let native = workspace_typescript_7(root, &mut s);

        // The TypeScript 7 the user chose serves the project; it has no plugin host, and
        // `.svelte` files keep the Svelte language server.
        for name in ["vtsls", "typescript-language-server"] {
            let mut cfg = crate::tests::server(name);
            configure_server(&mut cfg, root, root, &s);
            assert_eq!(Path::new(&cfg.command), native, "{name}");
            assert_eq!(global_plugins(&cfg), None, "{name}");
            assert!(cfg.tsserver_project_extras.extensions.is_empty(), "{name}");
        }
    }

    #[test]
    fn the_svelte_plugin_loads_in_svelte_projects_only() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let s = svelte_tool(root, true);
        let vtsls = || {
            let mut cfg = custom_server("vtsls", &LanguageServerSettings::default());
            configure_server(&mut cfg, root, root, &s);
            cfg
        };
        std::fs::write(root.join("package.json"), r#"{"dependencies":{"react":"^19.0.0"}}"#).unwrap();
        let cfg = vtsls();
        assert_eq!(global_plugins(&cfg), None);
        assert!(cfg.tsserver_project_extras.extensions.is_empty());

        std::fs::write(root.join("package.json"), r#"{"devDependencies":{"@sveltejs/kit":"^2.0.0"}}"#).unwrap();
        let cfg = vtsls();
        let plugins = global_plugins(&cfg).unwrap();
        assert_eq!(plugins.as_array().unwrap().len(), 1);
        assert_eq!(plugins[0]["name"], svelte::PLUGIN);
        assert_eq!(plugins[0]["location"], root.join("tools").to_string_lossy().as_ref());
        assert_eq!(plugins[0]["enableForWorkspaceTypeScriptVersions"], true);
        assert_eq!(cfg.tsserver_project_extras.extensions, [svelte::EXTENSION.to_string()]);
        // Unlike Vue's hybrid mode, the syntax server and the heap stay as they are.
        let options = serde_json::to_value(&cfg.initialization_options).unwrap();
        assert!(options.pointer("/typescript/tsserver/useSyntaxServer").is_none());
        assert!(options.pointer("/typescript/tsserver/maxTsServerMemory").is_none());

        // Other servers of the language get nothing.
        let mut other = crate::tests::server("typescript-language-server");
        configure_server(&mut other, root, root, &s);
        assert_eq!(global_plugins(&other), None);

        // An existing install of the server without the plugin: no plugin, no error.
        let s = svelte_tool(&root.join("old"), false);
        let mut cfg = custom_server("vtsls", &LanguageServerSettings::default());
        configure_server(&mut cfg, root, root, &s);
        assert_eq!(global_plugins(&cfg), None);
        assert!(cfg.launch_error.is_none());
    }

    #[test]
    fn a_project_using_vue_and_svelte_gets_both_plugins() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut s = svelte_tool(root, true);
        let bin = root.join("tools/node_modules/.bin/vue-language-server");
        let pkg = root.join("tools/node_modules/@vue/language-server/package.json");
        std::fs::create_dir_all(pkg.parent().unwrap()).unwrap();
        std::fs::write(&bin, "#!/bin/sh\n").unwrap();
        std::fs::write(&pkg, "{}").unwrap();
        s.tools
            .insert(vue::SERVER.into(), ide_core::settings::ToolSettings { path: bin.to_string_lossy().into_owned() });
        std::fs::write(root.join("package.json"), r#"{"dependencies":{"vue":"^3.5.0","svelte":"^5.0.0"}}"#).unwrap();
        let mut cfg = custom_server("vtsls", &LanguageServerSettings::default());
        configure_server(&mut cfg, root, root, &s);
        let plugins = global_plugins(&cfg).unwrap();
        let names: Vec<_> = plugins.as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect();
        assert_eq!(names, [vue::PLUGIN, svelte::PLUGIN]);
        assert_eq!(cfg.tsserver_project_extras.extensions, [vue::EXTENSION, svelte::EXTENSION]);
    }

    #[test]
    fn hybrid_without_a_config_keeps_type_acquisition_and_plain_vtsls_stays_default() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let bin = root.join("tools/node_modules/.bin/vue-language-server");
        let pkg = root.join("tools/node_modules/@vue/language-server/package.json");
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        std::fs::create_dir_all(pkg.parent().unwrap()).unwrap();
        std::fs::write(&bin, "#!/bin/sh\n").unwrap();
        std::fs::write(&pkg, "{}").unwrap();
        let mut s = Settings::default();
        s.tools
            .insert(vue::SERVER.into(), ide_core::settings::ToolSettings { path: bin.to_string_lossy().into_owned() });
        // Non-Vue projects do not receive Vue plugins or the 8 GB hybrid heap cap even when
        // vue-language-server is installed.
        std::fs::write(root.join("package.json"), r#"{"dependencies":{"react":"^19.0.0"}}"#).unwrap();
        let mut cfg = custom_server("vtsls", &LanguageServerSettings::default());
        configure_server(&mut cfg, root, root, &s);
        let options = serde_json::to_value(cfg.initialization_options).unwrap();
        assert!(options.pointer("/vtsls/tsserver/globalPlugins").is_none());
        assert!(options.pointer("/typescript/tsserver/useSyntaxServer").is_none());
        assert!(options.pointer("/typescript/tsserver/maxTsServerMemory").is_none());
        assert!(cfg.tsserver_project_extras.extensions.is_empty());

        // Vue project without tsconfig/jsconfig: hybrid mode applies, and inferred projects
        // still keep automatic type acquisition.
        std::fs::write(root.join("package.json"), r#"{"dependencies":{"vue":"^3.5.0"}}"#).unwrap();
        let mut cfg = custom_server("vtsls", &LanguageServerSettings::default());
        configure_server(&mut cfg, root, root, &s);
        let options = serde_json::to_value(cfg.initialization_options).unwrap();
        assert!(options.pointer("/typescript/disableAutomaticTypeAcquisition").is_none());
        assert_eq!(options.pointer("/typescript/tsserver/maxTsServerMemory"), Some(&json!(8192)));
        // Without the Vue package there is no hybrid mode: nothing is injected. The
        // command points at a bare binary, so the package lookup finds nothing
        // (a bare name would resolve on the host's PATH and break the test).
        std::fs::write(root.join("bare-vue-language-server"), "#!/bin/sh\n").unwrap();
        s.tools
            .insert(vue::SERVER.into(), ide_core::settings::ToolSettings { path: "bare-vue-language-server".into() });
        let mut cfg = custom_server("vtsls", &LanguageServerSettings::default());
        configure_server(&mut cfg, root, root, &s);
        let options = serde_json::to_value(cfg.initialization_options).unwrap();
        assert!(options.pointer("/typescript/tsserver/useSyntaxServer").is_none());
        assert!(options.pointer("/typescript/tsserver/maxTsServerMemory").is_none());
        // A user-set limit applies to plain TypeScript projects too.
        s.languages.typescript.tsserver_max_memory = 12288;
        let mut cfg = custom_server("vtsls", &LanguageServerSettings::default());
        configure_server(&mut cfg, root, root, &s);
        let options = serde_json::to_value(cfg.initialization_options).unwrap();
        assert_eq!(options.pointer("/typescript/tsserver/maxTsServerMemory"), Some(&json!(12288)));
        assert!(options.pointer("/typescript/tsserver/useSyntaxServer").is_none());
    }

    #[test]
    fn default_maven_repository_reads_the_user_settings() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        assert_eq!(default_maven_repository_in(home), Some(home.join(".m2/repository")));
        std::fs::create_dir_all(home.join(".m2")).unwrap();
        let settings = home.join(".m2/settings.xml");
        std::fs::write(
            &settings,
            "<settings><!-- <localRepository>/old</localRepository> --><localRepository>/repo</localRepository></settings>",
        )
        .unwrap();
        assert_eq!(default_maven_repository_in(home), Some(PathBuf::from("/repo")));
        std::fs::write(&settings, "<settings><localRepository>${user.home}/m2repo</localRepository></settings>")
            .unwrap();
        assert_eq!(default_maven_repository_in(home), Some(home.join("m2repo")));
        std::fs::write(
            &settings,
            "<settings><localRepository>${env.OPENIDEA_TEST_UNSET_MAVEN_REPOSITORY}</localRepository></settings>",
        )
        .unwrap();
        assert_eq!(default_maven_repository_in(home), Some(home.join(".m2/repository")));
    }

    #[test]
    fn maven_sources_download_follows_the_setting() {
        let mut settings = Settings::default();
        let mut cfg = custom_server("jdtls", &LanguageServerSettings::default());
        cfg.settings = Some(json!({"java": {"maven": {"downloadSources": true, "updateSnapshots": false}}}));
        configure_maven_sources(&mut cfg, &settings);
        assert_eq!(
            cfg.settings,
            Some(json!({"java": {"maven": {"downloadSources": false, "updateSnapshots": false}}}))
        );
        settings.languages.java.maven.download_sources = true;
        settings.languages.java.maven.update_snapshots = true;
        configure_maven_sources(&mut cfg, &settings);
        assert_eq!(cfg.settings.unwrap()["java"]["maven"], json!({"downloadSources": true, "updateSnapshots": true}));

        let mut other = custom_server("kotlin", &LanguageServerSettings::default());
        configure_maven_sources(&mut other, &settings);
        assert_eq!(other.settings, None);
    }

    #[test]
    fn maven_vm_options_reach_both_maven_and_the_daemon() {
        let tmp = tempfile::tempdir().unwrap();
        let (root, mut s) = (tmp.path(), Settings::default());
        // Empty keeps the environment's own MAVEN_OPTS: the variables stay unset.
        assert!(maven_build_env(root, &s, None).keys().all(|k| k != "MAVEN_OPTS" && k != "MVND_OPTS"));
        s.languages.java.maven.vm_options = "  -Xmx2g -Dfile.encoding=UTF-8  ".into();
        let env = maven_build_env(root, &s, None);
        // mvnd reads MVND_OPTS instead of MAVEN_OPTS; a plain mvn ignores the extra variable.
        assert_eq!(env["MAVEN_OPTS"], "-Xmx2g -Dfile.encoding=UTF-8");
        assert_eq!(env["MVND_OPTS"], "-Xmx2g -Dfile.encoding=UTF-8");
        // A run configuration's own MAVEN_OPTS wins over the settings default.
        let mut config = RunConfig {
            id: "maven:goal:x".into(),
            name: "x".into(),
            kind: "maven".into(),
            command: "mvn".into(),
            args: vec!["compile".into()],
            cwd: None,
            env: std::collections::BTreeMap::from([("MAVEN_OPTS".into(), "-Xmx512m".into())]),
            detected: true,
            is_test: false,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        };
        apply_maven_env(&mut config, root, &s);
        assert_eq!(config.env["MAVEN_OPTS"], "-Xmx512m");
        assert_eq!(config.env["MVND_OPTS"], "-Xmx2g -Dfile.encoding=UTF-8");
    }

    #[test]
    fn gradle_import_runs_the_gradle_the_ide_builds_with() {
        let root = Path::new("/p");
        let mut cfg = custom_server("jdtls", &LanguageServerSettings::default());
        cfg.settings = Some(json!({"java": {"import": {"gradle": {"enabled": true}}}}));
        let initial = cfg.clone();
        let mut settings = Settings::default();
        configure_gradle_runtime(&mut cfg, root, root, &settings);
        assert_eq!(cfg, initial, "no Gradle settings: jdtls keeps its own defaults and the wrapper");

        let g = &mut settings.languages.java.gradle;
        g.distribution = ide_core::settings::GradleDistribution::Local;
        g.home = "tools/gradle-5.2.1".into();
        g.user_home = "/caches/gradle".into();
        g.jvm = "/jdk/8".into();
        configure_gradle_runtime(&mut cfg, root, root, &settings);
        let gradle = &cfg.settings.as_ref().unwrap()["java"]["import"]["gradle"];
        assert_eq!(gradle["enabled"], json!(true), "merged, not replaced");
        let resolved = |s: &str| json!(setting_path(root, s).unwrap().to_string_lossy());
        assert_eq!(gradle["home"], json!(root.join("tools/gradle-5.2.1").to_string_lossy()));
        assert_eq!(gradle["wrapper"]["enabled"], json!(false));
        assert_eq!(gradle["user"]["home"], resolved("/caches/gradle"));
        assert_eq!(gradle["java"]["home"], resolved("/jdk/8"));

        // The wrapper distribution keeps the wrapper even with a home left over.
        let mut cfg = initial.clone();
        settings.languages.java.gradle.distribution = ide_core::settings::GradleDistribution::Wrapper;
        configure_gradle_runtime(&mut cfg, root, root, &settings);
        let gradle = &cfg.settings.as_ref().unwrap()["java"]["import"]["gradle"];
        assert!(gradle.get("home").is_none() && gradle.get("wrapper").is_none());
        assert_eq!(gradle["user"]["home"], resolved("/caches/gradle"));
    }

    #[test]
    fn gradle_import_adds_the_projects_a_source_set_compiles_against() {
        let temp = tempfile::tempdir().unwrap();
        let spaced = temp.path().join("Application Support").join("gradle");
        let plain = temp.path().join("cache").join("gradle");
        let mut cfg = custom_server("jdtls", &LanguageServerSettings::default());
        cfg.settings = Some(json!({"java": {"import": {"gradle": {"enabled": true}}}}));
        configure_gradle_classpath(&mut cfg, &[spaced.clone(), plain.clone()]);
        let gradle = &cfg.settings.as_ref().unwrap()["java"]["import"]["gradle"];
        assert_eq!(gradle["enabled"], json!(true), "merged, not replaced");
        let args = gradle["arguments"].as_array().unwrap();
        assert_eq!(args[0], json!("--init-script"));
        let script = PathBuf::from(args[1].as_str().unwrap());
        assert_eq!(script.parent(), Some(plain.as_path()), "Buildship splits arguments at spaces");
        assert!(!spaced.exists());
        let text = std::fs::read_to_string(&script).unwrap();
        assert!(text.contains("compileClasspath") && text.contains("whenMerged"));

        let mut other = custom_server("pyright", &LanguageServerSettings::default());
        configure_gradle_classpath(&mut other, &[plain]);
        assert!(other.settings.is_none(), "only jdtls imports Gradle builds");

        let mut nowhere = custom_server("jdtls", &LanguageServerSettings::default());
        configure_gradle_classpath(&mut nowhere, &[spaced]);
        assert!(nowhere.settings.is_none(), "no usable directory: the import runs without it");
    }

    #[test]
    fn gradle_classpath_script_applies_plugins_to_the_project() {
        // Inside the script's closures a bare `apply` is the init script's own: on Gradle 7 the
        // Eclipse plugin then fails to start and the whole import fails.
        let script = include_str!("gradle-classpath.init.gradle");
        let bare: Vec<&str> = script.lines().filter(|line| line.trim_start().starts_with("apply ")).collect();
        assert!(bare.is_empty(), "{bare:?}");
        assert!(script.contains("project.apply plugin: 'eclipse'"));
    }

    /// A Gradle wrapper of `version` in `dir`, so the Gradle on the machine (whose versions run
    /// on other JDKs) does not decide the test.
    fn gradle_wrapper(dir: &Path, version: &str) {
        std::fs::create_dir_all(dir.join("gradle/wrapper")).unwrap();
        std::fs::write(dir.join(if cfg!(windows) { "gradlew.bat" } else { "gradlew" }), "").unwrap();
        std::fs::write(dir.join("gradle/wrapper/gradle-wrapper.jar"), "").unwrap();
        let url = format!("distributionUrl=https\\://services.gradle.org/distributions/gradle-{version}-bin.zip\n");
        std::fs::write(dir.join("gradle/wrapper/gradle-wrapper.properties"), url).unwrap();
    }

    #[test]
    fn jdbc_drivers_try_the_project_jdk_then_the_server_jdk_then_discovery() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let home = |name: &str, major: u32| {
            let home = root.join(name);
            std::fs::create_dir_all(home.join("bin")).unwrap();
            std::fs::write(home.join("bin").join(crate::exe("javac")), "").unwrap();
            crate::java::write_test_java(&home);
            std::fs::write(home.join("release"), format!("JAVA_VERSION=\"{major}\"\nMODULES=\"java.base java.compiler jdk.compiler jdk.jdi jdk.unsupported\"\n")).unwrap();
            home.to_string_lossy().into_owned()
        };
        let mut settings = Settings::default();
        settings.languages.java.jdk = home("project", 11);
        settings.languages.java.jdtls_jdk = home("server", 25);
        let jdks = jdbc_jdks(root, &settings, &root.join("data"));
        let name = |i: usize| jdks[i].home.file_name().unwrap().to_string_lossy().into_owned();
        // The project's 11 stays first in the list; the bridge's minimum of 17 passes over it.
        assert_eq!((name(0), name(1)), ("project".into(), "server".into()));
        assert!(jdks.len() >= 2 + crate::java::installed_jdks().len());
        assert_eq!(crate::java::java_runtime(&jdks, 17), Some(&jdks[1]));
    }

    #[test]
    fn gradle_import_of_a_gradle_build_runs_on_the_project_jdk_like_the_ides_builds() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::write(root.join("build.gradle"), "plugins { id 'java' }").unwrap();
        gradle_wrapper(root, "8.14.3");
        let jdk = root.join("jdk11");
        std::fs::create_dir_all(jdk.join("bin")).unwrap();
        std::fs::write(jdk.join("bin").join(crate::exe("java")), "").unwrap();
        std::fs::write(jdk.join("release"), "JAVA_VERSION=\"11.0.2\"\n").unwrap();
        let mut settings = Settings::default();
        settings.languages.java.jdk = jdk.to_string_lossy().into_owned();
        let mut cfg = custom_server("jdtls", &LanguageServerSettings::default());
        configure_gradle_runtime(&mut cfg, root, root, &settings);
        let gradle = &cfg.settings.as_ref().unwrap()["java"]["import"]["gradle"];
        let expected =
            gradle_build_env(root, root, &gradle_command(root, root, &settings).to_string_lossy(), &settings, None);
        assert_eq!(gradle["java"]["home"], json!(expected["JAVA_HOME"]));
        assert!(expected["JAVA_HOME"].ends_with("jdk11"));
        assert!(gradle.get("wrapper").is_none(), "the wrapper stays on");

        // An explicit Gradle JVM wins over the Project JDK.
        settings.languages.java.gradle.jvm = "/gradle-jdk".into();
        let mut cfg = custom_server("jdtls", &LanguageServerSettings::default());
        configure_gradle_runtime(&mut cfg, root, root, &settings);
        let gradle = &cfg.settings.as_ref().unwrap()["java"]["import"]["gradle"];
        assert_eq!(gradle["java"]["home"], json!(setting_path(root, "/gradle-jdk").unwrap().to_string_lossy()));
    }

    #[test]
    fn a_kotlin_file_run_gets_the_project_jdk_and_saving_drops_it() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let jdk = root.join("jdk21");
        std::fs::create_dir_all(jdk.join("bin")).unwrap();
        std::fs::write(jdk.join("bin").join(crate::exe("java")), "").unwrap();
        std::fs::write(jdk.join("release"), "JAVA_VERSION=\"21.0.1\"\n").unwrap();
        let mut settings = Settings::default();
        settings.languages.java.jdk = jdk.to_string_lossy().into_owned();
        let config = RunConfig {
            id: "context:file:A.kt:AKt".into(),
            name: "A.kt".into(),
            kind: "kotlin-file".into(),
            command: "java".into(),
            args: vec!["-cp".into(), "a.jar".into(), "AKt".into()],
            cwd: None,
            env: Default::default(),
            detected: false,
            is_test: false,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        };
        let mut applied = config.clone();
        apply_to_run_configs(std::slice::from_mut(&mut applied), root, &settings);
        assert!(applied.env["JAVA_HOME"].ends_with("jdk21"), "{:?}", applied.env);
        assert!(applied.command.contains("jdk21"), "{}", applied.command);

        let saved = without_derived(&applied, root, &settings);
        assert!(!saved.env.contains_key("JAVA_HOME"), "{:?}", saved.env);
        assert_eq!(saved.command, "java");

        let mut own = config;
        own.env.insert("JAVA_HOME".into(), "/mine".into());
        apply_to_run_configs(std::slice::from_mut(&mut own), root, &settings);
        assert_eq!(own.env["JAVA_HOME"], "/mine");
    }

    #[test]
    fn kotlin_lsp_imports_gradle_on_the_jdk_the_ides_gradle_runs_use() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::write(root.join("build.gradle.kts"), "plugins { kotlin(\"jvm\") }").unwrap();
        gradle_wrapper(root, "8.14.3");
        let jdk = root.join("jdk21");
        std::fs::create_dir_all(jdk.join("bin")).unwrap();
        std::fs::write(jdk.join("bin").join(crate::exe("java")), "").unwrap();
        std::fs::write(jdk.join("release"), "JAVA_VERSION=\"21.0.1\"\n").unwrap();
        let mut settings = Settings::default();
        settings.languages.java.jdk = jdk.to_string_lossy().into_owned();
        let mut cfg = custom_server("kotlin-lsp", &LanguageServerSettings::default());
        kotlin_gradle_jvm(&mut cfg, root, root, &settings, None);
        assert!(cfg.env["JAVA_HOME"].ends_with("jdk21"), "{:?}", cfg.env);

        // A shell JAVA_HOME this Gradle runs on stays.
        let shell = crate::java::jdk_at(&jdk);
        let mut kept = custom_server("kotlin-lsp", &LanguageServerSettings::default());
        kotlin_gradle_jvm(&mut kept, root, root, &settings, shell);
        assert!(!kept.env.contains_key("JAVA_HOME"), "{:?}", kept.env);

        let mut own = custom_server("kotlin-lsp", &LanguageServerSettings::default());
        own.env.insert("JAVA_HOME".into(), "/mine".into());
        kotlin_gradle_jvm(&mut own, root, root, &settings, None);
        assert_eq!(own.env["JAVA_HOME"], "/mine");

        let mut other = custom_server("jdtls", &LanguageServerSettings::default());
        configure_kotlin_gradle_jvm(&mut other, root, root, &settings);
        assert!(!other.env.contains_key("JAVA_HOME"));
    }

    #[test]
    fn jdtls_gradle_import_waits_for_the_toolchain_jdk() {
        let dir = tempfile::tempdir().unwrap();
        let mut held = custom_server("jdtls", &LanguageServerSettings::default());
        std::fs::write(dir.path().join("build.gradle.kts"), "kotlin { jvmToolchain(99) }").unwrap();
        hold_gradle_import_without_toolchain(&mut held, dir.path());
        assert_eq!(held.settings.unwrap().pointer("/java/import/gradle/enabled"), Some(&json!(false)));
        assert_eq!(held.env["OPENIDEA_GRADLE_IMPORT_HELD"], "1");
        let mut free = custom_server("jdtls", &LanguageServerSettings::default());
        std::fs::write(dir.path().join("build.gradle.kts"), "plugins { java }").unwrap();
        hold_gradle_import_without_toolchain(&mut free, dir.path());
        assert!(free.settings.is_none() && free.env.is_empty());
    }

    #[test]
    fn gradle_classpath_script_exposes_kotlin_classes_and_keeps_jdtls_output_out_of_the_sources() {
        let script = include_str!("gradle-classpath.init.gradle");
        assert!(script.contains("classes/kotlin/main") && script.contains("exported = true"));
        assert!(script.contains("baseSourceOutputDir") && script.contains("defaultOutputDir"));
    }

    #[test]
    fn gradle_import_drops_a_project_jdk_this_gradle_cannot_run_on() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::write(root.join("build.gradle.kts"), "").unwrap();
        std::fs::write(root.join(if cfg!(windows) { "gradlew.bat" } else { "gradlew" }), "").unwrap();
        std::fs::create_dir_all(root.join("gradle/wrapper")).unwrap();
        std::fs::write(root.join("gradle/wrapper/gradle-wrapper.jar"), "").unwrap();
        std::fs::write(
            root.join("gradle/wrapper/gradle-wrapper.properties"),
            "distributionUrl=https\\://services.gradle.org/distributions/gradle-8.10-bin.zip\n",
        )
        .unwrap();
        let jdk = root.join("jdk25");
        std::fs::create_dir_all(jdk.join("bin")).unwrap();
        std::fs::write(jdk.join("bin").join(crate::exe("java")), "").unwrap();
        std::fs::write(jdk.join("release"), "JAVA_VERSION=\"25.0.1\"\n").unwrap();
        let mut settings = Settings::default();
        settings.languages.java.jdk = jdk.to_string_lossy().into_owned();
        let env = gradle_import_env(root, root, &settings);
        assert!(env.get("JAVA_HOME").is_none_or(|home| !home.ends_with("jdk25")), "{env:?}");
    }

    /// The launcher of an installed tool is a `/bin/sh` script, and dash drops a variable with dots in its name.
    #[cfg(unix)]
    #[test]
    fn kotlin_lsp_gets_the_toolchains_past_the_launcher_of_the_install() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let script = |path: &Path, text: &str| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let (server, launcher) = (dir.path().join("it's dist/intellij-server"), dir.path().join("bin/kotlin-lsp"));
        script(&server, "");
        let quoted = server.to_string_lossy().replace('\'', r"'\''");
        for (text, command) in [
            (format!("#!/bin/sh\nexec '{quoted}' \"$@\"\n"), &*server),
            ("#!/bin/sh\nexport A=1\nexec kotlin \"$@\"\n".to_owned(), &*launcher),
        ] {
            script(&launcher, &text);
            let mut cfg = custom_server("kotlin-lsp", &LanguageServerSettings::default());
            cfg.command = launcher.to_string_lossy().into_owned();
            configure_gradle_toolchains(&mut cfg);
            assert_eq!(Path::new(&cfg.command), command);
        }
    }

    #[test]
    fn gradle_imports_see_every_installed_jdk_and_stale_buildship_arguments_are_rewritten() {
        let mut jdtls = custom_server("jdtls", &LanguageServerSettings::default());
        configure_gradle_toolchains(&mut jdtls);
        let args = jdtls.settings.as_ref().unwrap().pointer("/java/import/gradle/arguments").unwrap().to_string();
        assert!(args.contains("OPENIDEA_JDK_17") && args.contains("OPENIDEA_JDK_21"), "{args}");
        let mut kotlin = custom_server("kotlin-lsp", &LanguageServerSettings::default());
        configure_gradle_toolchains(&mut kotlin);
        let property = &kotlin.env["ORG_GRADLE_PROJECT_org.gradle.java.installations.fromEnv"];
        assert!(property.contains("OPENIDEA_JDK_17") && !property.starts_with('-'), "{property}");

        let temp = tempfile::tempdir().unwrap();
        let settings = temp.path().join(".metadata/.plugins/org.eclipse.core.resources/.projects/gshop/.settings");
        std::fs::create_dir_all(&settings).unwrap();
        let prefs = settings.join("org.eclipse.buildship.core.prefs");
        std::fs::write(
            &prefs,
            "arguments=--init-script /a/init.gradle --init-script /old/openidea-classpath-0123.init.gradle -Porg.gradle.java.installations.fromEnv\\=OPENIDEA_JDK_21\nauto.sync=true\n",
        )
        .unwrap();
        jdtls.args = vec!["-data".into(), temp.path().to_string_lossy().into_owned()];
        merge(
            jdtls.settings.as_mut().unwrap(),
            json!({"java": {"import": {"gradle": {"arguments": ["/new/openidea-classpath-9.init.gradle"]}}}}),
        );
        refresh_buildship_toolchain_args(&jdtls);
        let text = std::fs::read_to_string(&prefs).unwrap();
        assert!(
            text.contains("OPENIDEA_JDK_17,")
                && text.contains("--init-script /a/init.gradle --init-script /new/openidea-classpath-9.init.gradle -P"),
            "{text}"
        );
        assert!(text.ends_with("\nauto.sync=true\n"), "{text}");
    }

    #[test]
    fn gradle_import_chooses_the_jdk_for_the_wrapper_gradle_even_without_the_gradlew_scripts() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::write(root.join("build.gradle"), "plugins { id 'java' }").unwrap();
        std::fs::create_dir_all(root.join("gradle/wrapper")).unwrap();
        std::fs::write(
            root.join("gradle/wrapper/gradle-wrapper.properties"),
            "distributionUrl=https\\://services.gradle.org/distributions/gradle-7.5.1-bin.zip\n",
        )
        .unwrap();
        let mut settings = Settings::default();
        let command = jdtls_gradle_command(root, root, &settings);
        assert_eq!(gradle_distribution_version(root, &command.to_string_lossy()), Some((7, 5)));
        // The IDE's own runs have no script to run: they fall back to another Gradle.
        assert_ne!(gradle_command(root, root, &settings), command);

        // A local distribution is what jdtls runs then.
        settings.languages.java.gradle.distribution = ide_core::settings::GradleDistribution::Local;
        settings.languages.java.gradle.home = "/opt/gradle-8.5".into();
        assert_eq!(jdtls_gradle_command(root, root, &settings), gradle_command(root, root, &settings));
    }

    #[test]
    fn explicit_gradle_links_scope_jdt_import_and_unlink_all_disables_gradle() {
        let mut cfg = custom_server("jdtls", &LanguageServerSettings::default());
        cfg.args = vec!["-data".into(), "/cache/jdtls".into()];
        let files = ["file:///p/a/settings.gradle".to_owned(), "file:///p/maven/pom.xml".to_owned()];
        configure_gradle_import(&mut cfg, Some(&["a".into()]), Some(&files));
        let options = serde_json::to_value(&cfg.initialization_options).unwrap();
        assert_eq!(options["projectConfigurations"], json!(files));
        assert_eq!(options.pointer("/settings/java/import/gradle/enabled"), Some(&json!(true)));
        assert!(cfg.args[1].starts_with("/cache/jdtls-gradle-"));
        let linked_cache = cfg.args[1].clone();
        cfg.args[1] = "/cache/jdtls".into();
        configure_gradle_import(&mut cfg, Some(&[]), Some(&files[1..]));
        let options = serde_json::to_value(&cfg.initialization_options).unwrap();
        assert_eq!(options["projectConfigurations"], json!(&files[1..]));
        assert_eq!(options.pointer("/settings/java/import/gradle/enabled"), Some(&json!(false)));
        assert_ne!(linked_cache, cfg.args[1]);
    }

    #[test]
    fn import_excludes_unlinked_modules_and_changes_persistent_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("a/child")).unwrap();
        std::fs::write(tmp.path().join("a/pom.xml"), "<project><modules><module>child</module></modules></project>")
            .unwrap();
        std::fs::write(tmp.path().join("a/child/pom.xml"), "<project/>").unwrap();
        let mut cfg = custom_server("jdtls", &LanguageServerSettings::default());
        cfg.args = vec!["-data".into(), "/cache/jdtls".into()];
        merge_init_options(&mut cfg, json!({"settings":{"java":{"import":{"exclusions":["**/custom"]}}}}));
        configure_maven_import(&mut cfg, tmp.path(), &["a/child/pom.xml".into(), "a/pom.xml".into()], &[], None);
        let options = serde_json::to_value(cfg.initialization_options).unwrap();
        let exclusions = options.pointer("/settings/java/import/exclusions").unwrap().as_array().unwrap();
        assert!(exclusions.contains(&json!("**/custom")));
        assert!(exclusions.contains(&json!(tmp.path().join("a").to_string_lossy().replace('\\', "/"))));
        assert!(exclusions.contains(&json!(tmp.path().join("a/child").to_string_lossy().replace('\\', "/"))));
        assert!(cfg.args[1].starts_with("/cache/jdtls-maven-"));
        assert!(options.get("projectConfigurations").is_none());
    }

    #[test]
    fn import_excludes_the_projects_excluded_folders_and_changes_persistent_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = |p: &str| tmp.path().join(p).to_string_lossy().replace('\\', "/");
        let workspace = |excluded: &[String]| {
            let mut cfg = custom_server("jdtls", &LanguageServerSettings::default());
            cfg.args = vec!["-data".into(), "/cache/jdtls".into()];
            configure_maven_import(&mut cfg, tmp.path(), &[], excluded, None);
            (serde_json::to_value(cfg.initialization_options).unwrap(), cfg.args[1].clone())
        };
        let (options, data) = workspace(&[".worktrees".into(), "out/[old]".into()]);
        let exclusions = options.pointer("/settings/java/import/exclusions").unwrap().as_array().unwrap();
        // The folder and everything below it; glob characters in the path stay literal.
        assert!(exclusions.contains(&json!(dir(".worktrees"))));
        assert!(exclusions.contains(&json!(format!("{}/**", dir(".worktrees")))));
        assert!(exclusions.contains(&json!(format!("{}/\\[old\\]/**", dir("out")))));
        assert!(exclusions.contains(&json!("**/node_modules/**")));
        assert!(options.get("projectConfigurations").is_none());
        // Projects imported before the folder was excluded stay in the old workspace.
        assert!(data.starts_with("/cache/jdtls-maven-"));
        assert_ne!(data, workspace(&[".other".into()]).1);
        assert_eq!(workspace(&[]).1, "/cache/jdtls");
    }

    #[test]
    fn import_lists_the_build_files_when_given() {
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = custom_server("jdtls", &LanguageServerSettings::default());
        let files = ["file:///p/r/x/pom.xml".to_owned(), "file:///p/build.gradle".to_owned()];
        configure_maven_import(&mut cfg, tmp.path(), &["r/y/pom.xml".into()], &[], Some(&files));
        let options = serde_json::to_value(cfg.initialization_options).unwrap();
        assert_eq!(options["projectConfigurations"], json!(files));
        // Nothing unlinked, but a linked POM the folder scan can't reach: still listed.
        let mut cfg = custom_server("jdtls", &LanguageServerSettings::default());
        configure_maven_import(&mut cfg, tmp.path(), &[], &[], Some(&files));
        assert_eq!(serde_json::to_value(cfg.initialization_options).unwrap()["projectConfigurations"], json!(files));
        let mut cfg = custom_server("jdtls", &LanguageServerSettings::default());
        configure_maven_import(&mut cfg, tmp.path(), &[], &[], None);
        assert!(serde_json::to_value(cfg.initialization_options).unwrap().get("projectConfigurations").is_none());
    }

    #[test]
    fn compose_file_overrides_populate_yaml_schemas_and_typed_exclusions() {
        let root = Path::new("/work");
        let mut s = Settings::default();
        s.files.compose_file_overrides.insert("custom-stack.yml".into(), ide_core::settings::ComposeFileOverride::Kept);
        s.files
            .compose_file_overrides
            .insert("/work/docker/playground-compose.yml".into(), ide_core::settings::ComposeFileOverride::Excluded);
        let mut cfg = custom_server("yaml-language-server", &LanguageServerSettings::default());
        cfg.settings = Some(json!({
            "yaml": {
                "schemas": {
                    ide_language::COMPOSE_SCHEMA_URL: ["compose.yml", "*-compose.yml"]
                }
            }
        }));
        configure_server(&mut cfg, root, root, &s);
        let yaml = &cfg.settings.as_ref().unwrap()["yaml"];
        assert!(yaml.get("disableSchemaDetection").is_none());
        let list = yaml["schemas"][ide_language::COMPOSE_SCHEMA_URL]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>();
        assert!(list.contains(&"compose.yml"));
        assert!(list.contains(&"/work/custom-stack.yml"));
        assert!(list.contains(&"!/work/docker/playground-compose.yml"));
    }
}

#[cfg(test)]
mod sbt_command_tests {
    use super::*;

    #[test]
    fn the_sbt_home_resolves_to_its_launcher_and_empty_keeps_the_builds_own() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let name = if cfg!(windows) { "sbt.bat" } else { "sbt" };
        std::fs::create_dir_all(root.join("tool/bin")).unwrap();
        std::fs::write(root.join("tool/bin").join(name), "").unwrap();
        let mut settings = Settings::default();
        assert_eq!(sbt_command(root, &settings), None);
        settings.languages.sbt.home = "tool".into();
        assert_eq!(sbt_command(root, &settings), Some(root.join("tool/bin").join(name)));
        settings.languages.sbt.home = "missing".into();
        assert_eq!(sbt_command(root, &settings), None);
    }
}
