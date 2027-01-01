//! Whether a Gradle build has an Android plugin, told from its scripts alone.

use std::path::Path;

/// An Android Gradle plugin id, the plugin's artifact, or a version catalog alias of the plugin.
const ANDROID_PLUGIN_NAMES: &[&str] = &[
    "com.android.application",
    "com.android.library",
    "com.android.test",
    "com.android.dynamic-feature",
    "com.android.kotlin.multiplatform.library",
    "com.android.tools.build:gradle",
    "plugins.android.application",
    "plugins.android.library",
    "plugins.android.test",
    "plugins.android.dynamic.feature",
    "plugins.android.kotlin.multiplatform.library",
    "plugins.androidApplication",
    "plugins.androidLibrary",
    "plugins.androidTest",
    "plugins.androidDynamicFeature",
    "plugins.androidKotlinMultiplatformLibrary",
];

/// Whether the settings or a build script of the Gradle build in `dir` (its modules included)
/// names an Android plugin, before any sync tells. Version catalog aliases of an Android plugin
/// count whatever their name (`alias(libs.plugins.mobileApp)`).
pub fn build_names_android_plugin(dir: &Path) -> bool {
    let names = plugin_names(dir);
    crate::gradle::scripts(dir).iter().any(|script| names_any(script, &names))
}

/// [`ANDROID_PLUGIN_NAMES`] and the accessors (`plugins.mobile.app`) of the build's version
/// catalog aliases of an Android plugin.
fn plugin_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = ANDROID_PLUGIN_NAMES.iter().map(|n| (*n).to_owned()).collect();
    let catalog = std::fs::read_to_string(dir.join("gradle/libs.versions.toml")).ok();
    let plugins = catalog.as_deref().and_then(|t| t.parse::<toml::Table>().ok()).and_then(|mut t| t.remove("plugins"));
    for (alias, plugin) in plugins.as_ref().and_then(toml::Value::as_table).into_iter().flatten() {
        let id = plugin.as_str().map(|s| s.split(':').next().unwrap_or(s)).or_else(|| plugin.get("id")?.as_str());
        if id.is_some_and(|id| ANDROID_PLUGIN_NAMES[..5].contains(&id)) {
            names.push(format!("plugins.{}", alias.replace(['-', '_'], ".")));
        }
    }
    names
}

/// `id("com.android.application")`, `alias(libs.plugins.android.library)`,
/// `alias(libs.plugins.androidApplication)`, `com.android.tools.build:gradle`: whole names only,
/// so `com.android.volley` or `com.android.library.x` do not count.
#[cfg(test)]
fn names_android_plugin(script: &str) -> bool {
    names_any(script, &ANDROID_PLUGIN_NAMES.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>())
}

/// Whether `script` holds one of `names` as a whole name.
fn names_any(script: &str, names: &[String]) -> bool {
    let part_of_name = |c: char| c.is_alphanumeric() || matches!(c, '.' | '_' | '-');
    names.iter().any(|name| {
        script.match_indices(name).any(|(i, _)| {
            let before = script[..i].chars().next_back();
            let after = script[i + name.len()..].chars().next();
            // A catalog alias follows `libs.` (any catalog name); an id or artifact stands alone.
            let starts = if name.starts_with("plugins.") {
                before.is_none_or(|c| c == '.' || !part_of_name(c))
            } else {
                !before.is_some_and(part_of_name)
            };
            starts && !after.is_some_and(part_of_name)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_build_scripts_are_recognised_before_a_sync() {
        assert!(names_android_plugin(r#"plugins { id("com.android.application") version "9.5.3" apply false }"#));
        assert!(names_android_plugin("plugins { alias(libs.plugins.android.library) apply false }"));
        assert!(names_android_plugin("plugins { alias(libs.plugins.androidApplication) apply false }"));
        assert!(names_android_plugin(r#"plugins { id 'com.android.dynamic-feature' }"#));
        assert!(names_android_plugin("classpath 'com.android.tools.build:gradle:8.13.2'"));
        assert!(!names_android_plugin(r#"plugins { kotlin("jvm") version "2.3.0"; application }"#));
        assert!(!names_android_plugin(r#"implementation("com.android.volley:volley:1.2.1")"#), "a library, not AGP");
        assert!(!names_android_plugin("plugins { alias(libs.plugins.androidLibraryLint) }"));
        assert!(!names_android_plugin("val androidLibrary = true // com.android.libraryx"));
        assert!(!names_android_plugin("alias(myplugins.android.application)"), "plugins. needs a left boundary");
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("build.gradle.kts"), r#"plugins { kotlin("jvm") }"#).unwrap();
        assert!(!build_names_android_plugin(dir.path()));
        std::fs::write(dir.path().join("build.gradle.kts"), r#"plugins { id("com.android.library") }"#).unwrap();
        assert!(build_names_android_plugin(dir.path()));
    }
}
