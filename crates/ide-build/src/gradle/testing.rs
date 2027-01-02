//! Gradle builds for the tests of this crate.

use std::path::{Path, PathBuf};

/// A real Gradle for tests (`OPENIDEA_TEST_GRADLE`, else `gradle` on the search path) and its
/// version as (major, minor); `None` without it or without `JAVA_HOME`.
pub(crate) fn test_gradle() -> Option<(PathBuf, (u32, u32))> {
    use ide_core::needs;
    needs::java_home()?;
    let gradle = std::env::var_os("OPENIDEA_TEST_GRADLE").map(PathBuf::from).or_else(|| needs::program("gradle"))?;
    let out = std::process::Command::new(&gradle).arg("--version").output().ok();
    let text = out.map(|out| String::from_utf8_lossy(&out.stdout).into_owned()).unwrap_or_default();
    let Some(version) = text.lines().find_map(|l| l.strip_prefix("Gradle ")).map(|v| v.trim().to_owned()) else {
        needs::skipped("gradle", &format!("{} --version names no version", gradle.display()));
        return None;
    };
    let mut parts = version.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    Some((gradle.clone(), (parts.next()?, parts.next().unwrap_or(0))))
}

/// Runs a planned Gradle command in `root`; its output, or the failure with it.
pub(crate) fn run_test_gradle(root: &Path, cwd: &str, command: &str, args: &[String]) -> Result<String, String> {
    let out = std::process::Command::new(command).args(args).current_dir(root.join(cwd)).output().unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    if out.status.success() { Ok(text) } else { Err(text) }
}

/// Two builds for init-script tests, each with `files` under `app`: one in the Groovy DSL without
/// Isolated Projects, one in the Kotlin DSL with it (and so the configuration cache).
pub(crate) fn write_test_builds(
    base: &Path,
    groovy: &str,
    kotlin: &str,
    files: &[(&str, &str)],
) -> [(PathBuf, bool); 2] {
    let plain = base.join("plain");
    let isolated = base.join("isolated");
    // Several of these builds run at once. A daemon looks at the others in its registry to decide whether to stop,
    // even one still waiting for its client, so each test keeps a registry of its own.
    let registry = base.join("daemons").to_string_lossy().replace('\\', "/");
    let own = format!("org.gradle.daemon=false\norg.gradle.daemon.registry.base={registry}\n");
    let mut all = vec![
        (plain.join("gradle.properties"), own.clone()),
        (plain.join("settings.gradle"), "rootProject.name = 'plain'\ninclude 'app'\n".to_owned()),
        (plain.join("app/build.gradle"), groovy.to_owned()),
        (
            isolated.join("gradle.properties"),
            own + "org.gradle.configuration-cache=true\n\
                   org.gradle.isolated-projects=true\norg.gradle.unsafe.isolated-projects=true\n",
        ),
        (
            isolated.join("settings.gradle.kts"),
            "rootProject.name = \"isolated\"\ninclude(\"app\")\nincludeBuild(\"inc\")\n".to_owned(),
        ),
        // An included build with a project at the same path, whose tasks are realized early.
        (isolated.join("inc/settings.gradle.kts"), "rootProject.name = \"inc\"\ninclude(\"app\")\n".to_owned()),
        (isolated.join("inc/app/build.gradle.kts"), "plugins { java }\ntasks.all {}\n".to_owned()),
        (isolated.join("app/build.gradle.kts"), kotlin.to_owned()),
    ];
    for (rel, text) in files {
        all.push((plain.join("app").join(rel), text.to_string()));
        all.push((isolated.join("app").join(rel), text.to_string()));
    }
    for (path, text) in all {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    [(plain, false), (isolated, true)]
}
