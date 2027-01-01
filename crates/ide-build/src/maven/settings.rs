//! Maven's user settings: the local repository and its profiles.

use crate::maven::model::MavenProfile;
use crate::xml;
use ide_core::maven_config::MavenConfig;
use std::path::{Path, PathBuf};

/// `~/.m2/repository`, or `<localRepository>` from `~/.m2/settings.xml`.
pub fn default_local_repo() -> Option<PathBuf> {
    let m2 = dirs::home_dir()?.join(".m2");
    local_repository_of(&m2.join("settings.xml")).or(Some(m2.join("repository")))
}

/// The user `settings.xml` a build reads: the configured one (`~/` and project-relative
/// paths allowed), else the one `-s` in `.mvn/maven.config` names, else `~/.m2/settings.xml`.
pub fn user_settings_file(root: &Path, settings: &ide_core::settings::MavenSettings) -> Option<PathBuf> {
    let configured = settings.user_settings.trim();
    if configured.is_empty() {
        return MavenConfig::user_settings_in(root)
            .or_else(|| Some(dirs::home_dir()?.join(".m2").join("settings.xml")));
    }
    let path = match configured.strip_prefix("~/") {
        Some(rest) => dirs::home_dir()?.join(rest),
        None => PathBuf::from(configured),
    };
    Some(if path.is_absolute() { path } else { root.join(path) })
}

/// The profiles a `settings.xml` defines, for the Profiles list beside the POMs' own (as
/// IDEA lists them): checked by default when `<activeProfiles>` names them or they are
/// `activeByDefault`.
pub fn settings_profiles(settings: &Path) -> Vec<MavenProfile> {
    let Some(root) = xml::read_text(settings).as_deref().and_then(xml::parse) else {
        return Vec::new();
    };
    let active: Vec<String> =
        root.list("activeProfiles", "activeProfile").iter().map(|e| e.text.trim().to_owned()).collect();
    let mut profiles: Vec<MavenProfile> = Vec::new();
    for profile in root.list("profiles", "profile") {
        let Some(id) = profile.text_of("id") else { continue };
        if profiles.iter().any(|p| p.id == id) {
            continue;
        }
        let by_default =
            profile.at("activation/activeByDefault").is_some_and(|e| e.text.trim().eq_ignore_ascii_case("true"));
        profiles.push(MavenProfile { active_by_default: by_default || active.contains(&id), id, ..Default::default() });
    }
    profiles
}

/// Profile IDs listed under `<activeProfiles>` in `settings.xml` (may refer to profiles defined in POMs).
pub fn settings_active_profiles(settings: &Path) -> Vec<String> {
    let Some(root) = xml::read_text(settings).as_deref().and_then(xml::parse) else {
        return Vec::new();
    };
    root.list("activeProfiles", "activeProfile")
        .iter()
        .map(|e| e.text.trim().to_owned())
        .filter(|id| !id.is_empty())
        .collect()
}

/// `<localRepository>` of a settings file, when it names one: the repository a build
/// with `-s <file>` resolves into, which is not necessarily the user's default.
pub fn local_repository_of(settings: &Path) -> Option<PathBuf> {
    let text = xml::read_text(settings)?;
    let root = xml::parse(&text)?;
    let repo = root.text_of("localRepository")?;
    let repo = ide_core::maven_config::expand_local_repository(&repo, &dirs::home_dir().unwrap_or_default());
    (!repo.is_empty()).then(|| PathBuf::from(repo))
}

/// The local repository a Maven run with these options resolves into: `-Dmaven.repo.local=`
/// first, then `<localRepository>` of the `-s` settings, then the user's default.
pub fn local_repository_for(options: &[String]) -> Option<PathBuf> {
    if let Some(repo) = ide_core::maven_config::local_repository_option(options) {
        return Some(PathBuf::from(repo));
    }
    let mut args = options.iter();
    while let Some(arg) = args.next() {
        let path = match arg.as_str() {
            "-s" | "--settings" => args.next().map(String::as_str),
            _ => arg.strip_prefix("-s=").or_else(|| arg.strip_prefix("--settings=")),
        };
        if let Some(path) = path {
            return local_repository_of(Path::new(path)).or_else(default_local_repo);
        }
    }
    default_local_repo()
}
