//! The init scripts of Gradle debug and profile launches in a build with and without Isolated Projects.
//! Needs `JAVA_HOME` and Gradle 8.8+ (`OPENIDEA_TEST_GRADLE`, else `gradle` on the search path); skipped without them.

use ide_gpui::{exec::profiler, lang::jvm::jvmagent};
use std::path::{Path, PathBuf};
use std::process::Command;

const MAIN: &str = r#"package a;
public class Main {
    public static void main(String[] args) { System.out.println("APP vm=" + System.getProperty("openidea.vm")); }
}
"#;

fn gradle() -> Option<PathBuf> {
    ide_core::needs::java_home()?;
    let gradle =
        std::env::var_os("OPENIDEA_TEST_GRADLE").map(PathBuf::from).or_else(|| ide_core::needs::program("gradle"))?;
    let out = Command::new(&gradle).arg("--version").output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let version = text.lines().find_map(|l| l.strip_prefix("Gradle "))?.trim().to_owned();
    let mut parts = version.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    let recent = (parts.next()?, parts.next().unwrap_or(0)) >= (8, 8);
    if !recent {
        ide_core::needs::skipped("gradle-8.8", &format!("Gradle {version} has no Isolated Projects"));
    }
    recent.then_some(gradle)
}

/// Gradle's list of its daemons in the build's own folder. The builds of a user share one, and when it becomes
/// unreadable for a moment, every daemon still waiting for its build stops: "Timeout waiting to connect".
pub(crate) fn own_registry(root: &Path) -> String {
    format!("-Dorg.gradle.daemon.registry.base={}", root.join("daemons").display())
}

fn run(gradle: &Path, root: &Path, script: &str, args: &[&str]) -> String {
    let file = root.join("openidea.init.gradle");
    std::fs::write(&file, script).unwrap();
    let out = Command::new(gradle)
        .args(["--console=plain", "--init-script"])
        .arg(&file)
        .arg(own_registry(root))
        .args(args)
        .current_dir(root)
        .output()
        .unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{args:?}:\n{text}");
    text
}

#[test]
fn debug_and_profile_scripts_configure_each_project() {
    let Some(gradle) = gradle() else { return };
    let temp = tempfile::tempdir().unwrap();
    let profile = profiler::gradle_script(&["-Dopenidea.vm=1".to_owned()]);
    let isolated = "org.gradle.configuration-cache=true\norg.gradle.unsafe.isolated-projects=true\n";
    std::thread::scope(|scope| {
        for (name, properties) in [("plain", ""), ("isolated", isolated)] {
            let (root, gradle, profile) = (temp.path().join(name), &gradle, &profile);
            scope.spawn(move || {
                for (rel, text) in [
                    ("gradle.properties", format!("org.gradle.daemon=false\n{properties}").as_str()),
                    ("settings.gradle", "include 'app'\n"),
                    ("app/build.gradle", "plugins { id 'application' }\napplication { mainClass = 'a.Main' }\n"),
                    ("app/src/main/java/a/Main.java", MAIN),
                ] {
                    let path = root.join(rel);
                    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    std::fs::write(path, text).unwrap();
                }
                let out = run(gradle, &root, profile, &[":app:run"]);
                assert!(out.contains("APP vm=1"), "{name}: the JVM starts with the profiler's options\n{out}");
                // The debugged JVM would wait for a debugger: configuring the build is what Isolated Projects refused.
                run(gradle, &root, &jvmagent::gradle_script(), &[":app:run", "--dry-run"]);
            });
        }
    });
}
