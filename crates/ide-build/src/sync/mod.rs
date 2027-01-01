//! Reading the effective build from Maven / Gradle itself ("Reload" in the tool
//! windows): `mvn help:effective-pom dependency:tree -Dverbose` and `gradle tasks --all`,
//! run in the background with progress and cancellation. Results are cached
//! per project (`maven.json`, `gradle.json` in the cache directory) and merged
//! into the static model by [`crate::load`]; a changed build file marks them stale.

mod errors;
mod gradle;
mod maven;
mod sbt;
#[cfg(test)]
mod tests;

use crate::process;
use crate::process::Output;
pub(crate) use errors::{error_headline, error_summary, truncation_note};
pub(crate) use gradle::{
    apply_gradle_cache, hash_gradle_files, isolated_projects_failed, reported_android, reported_gradle_projects,
};
pub use gradle::{sync_gradle, sync_gradle_model};
use ide_core::{CancellationToken, IdeError, IdeResult};
pub use maven::{MissingPom, drop_own_missing_poms, sync_maven, sync_maven_skipping};
pub(crate) use maven::{apply_maven_cache, maven_building};
pub use sbt::sync_sbt;
pub(crate) use sbt::{apply_sbt_cache, apply_sbt_dependencies, reported_sbt_projects};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SyncProgress {
    pub message: String,
    /// 0..1, or `None` when indeterminate.
    pub fraction: Option<f32>,
    /// One line of the build tool's output; `message` and `fraction` then carry nothing.
    pub line: Option<String>,
}

impl SyncProgress {
    pub fn step(message: impl Into<String>, fraction: Option<f32>) -> Self {
        Self { message: message.into(), fraction, line: None }
    }

    pub fn line(line: impl Into<String>) -> Self {
        Self { message: String::new(), fraction: None, line: Some(line.into()) }
    }
}

/// `program arg arg`, the first line of a sync's output.
fn command_line(program: &str, args: &[String]) -> String {
    std::iter::once(program).chain(args.iter().map(String::as_str)).collect::<Vec<_>>().join(" ")
}

#[derive(Clone, Debug, Default)]
pub struct SyncOptions {
    pub maven_settings: ide_core::settings::MavenSettings,
    /// `-o` / `--offline`.
    pub offline: bool,
    /// Maven profiles (`-P`), `!id` deactivates.
    pub profiles: Vec<String>,
    /// Extra environment (`JAVA_HOME`).
    pub env: BTreeMap<String, String>,
    /// Major version of the JDK Maven runs on, the same as the model is loaded with.
    pub jdk_version: Option<u32>,
    /// Maven launcher replacing the project's `mvnw` / `mvn` (Settings › Maven home).
    pub maven_command: Option<String>,
    /// Resolved Gradle launcher from Settings.
    pub gradle_command: Option<String>,
    /// Maven options before the goals (`-s`, `-Dmaven.repo.local=`).
    pub maven_options: Vec<String>,
}

const MAVEN_PROFILES: &str = "maven-profiles.json";

const MAVEN_OFFLINE: &str = "maven-offline.json";

/// The Maven profiles (`-P` entries, `!id` deactivates) the project was last synced
/// with: what the IDE resolves it with besides `mvn` (the Java language server, Build Project).
pub fn maven_profiles(cache_dir: &Path) -> Vec<String> {
    read_cache(cache_dir, MAVEN_PROFILES).unwrap_or_default()
}

/// Records the profiles of a sync for [`maven_profiles`]; `true` when they changed.
pub fn save_maven_profiles(cache_dir: &Path, profiles: &[String]) -> IdeResult<bool> {
    save_if_changed(cache_dir, MAVEN_PROFILES, &profiles.to_vec())
}

/// Whether the project was last synced offline (`-o`): the Java language server and the IDE's Maven builds then
/// resolve it offline too.
pub fn maven_offline(cache_dir: &Path) -> bool {
    read_cache(cache_dir, MAVEN_OFFLINE).unwrap_or(false)
}

/// Records the offline mode of a sync for [`maven_offline`]; `true` when it changed.
pub fn save_maven_offline(cache_dir: &Path, offline: bool) -> IdeResult<bool> {
    save_if_changed(cache_dir, MAVEN_OFFLINE, &offline)
}

fn save_if_changed<T: Serialize + DeserializeOwned + PartialEq + Default>(
    dir: &Path,
    name: &str,
    value: &T,
) -> IdeResult<bool> {
    if read_cache::<T>(dir, name).unwrap_or_default() == *value {
        return Ok(false);
    }
    std::fs::create_dir_all(dir)?;
    let json = serde_json::to_vec(value).map_err(|e| IdeError::internal(e.to_string()))?;
    std::fs::write(dir.join(name), json)?;
    Ok(true)
}

pub(crate) fn read_cache<T: DeserializeOwned>(dir: &Path, name: &str) -> Option<T> {
    serde_json::from_slice(&std::fs::read(dir.join(name)).ok()?).ok()
}

pub(crate) fn write_cache<T: Serialize>(dir: &Path, name: &str, value: &T) -> IdeResult<()> {
    std::fs::create_dir_all(dir)?;
    let json = serde_json::to_vec(value).map_err(|e| IdeError::internal(e.to_string()))?;
    let tmp = dir.join(format!("{name}.tmp"));
    std::fs::write(&tmp, json)?;
    ide_core::replace::rename_over(&tmp, &dir.join(name))?;
    Ok(())
}

// ---------------------------------------------------------------- processes

fn run(
    program: &str,
    args: &[String],
    cwd: &Path,
    env: &BTreeMap<String, String>,
    cancel: &CancellationToken,
    mut on_line: impl FnMut(&str),
) -> IdeResult<Output> {
    process::run(program, args, cwd, env, cancel, |_, line| on_line(line))
}

/// Gradle's per-task and per-project lifecycle lines: shown in the sync log, but not parsed or
/// summarized (`error_summary` takes `> ` lines for the causes of a failure).
fn without_gradle_progress(text: &str) -> String {
    let progress =
        |l: &str| ["> Task ", "> Configure project", "> Transform ", "> Resolve "].iter().any(|p| l.starts_with(p));
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n').filter(|l| !progress(l)) {
        out.push_str(line);
    }
    out
}
