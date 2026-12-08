//! The "Android App" run configuration with a fake adb and a fake Gradle wrapper: detected for an app module,
//! Run builds, installs and starts the app on the device Logcat watches, Stop force-stops it.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::run::Run;
use ide_gpui::workspace::ToolId;
use ide_run::RunConfig;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

/// The fake adb's folder (`tests/data/adb`), shared by the tests of this file: adb is found once per process.
fn fake() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap().keep();
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/adb");
        for entry in std::fs::read_dir(&data).unwrap() {
            let entry = entry.unwrap();
            std::fs::copy(entry.path(), dir.join(entry.file_name())).unwrap();
        }
        // SAFETY: set once, before any adb lookup, by the first test that gets here.
        unsafe { std::env::set_var("OPENIDEA_ADB", dir.join("fake-adb")) };
        dir
    })
}

fn lock() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    for name in ["calls", "install.exit", "app-running"] {
        let _ = std::fs::remove_file(fake().join(name));
    }
    guard
}

/// A Gradle wrapper that logs its arguments and leaves the debug APK where the Android Gradle plugin does.
const GRADLEW: &[u8] = b"echo \"$*\" >> gradle-calls
mkdir -p app/build/outputs/apk/debug
echo apk > app/build/outputs/apk/debug/app-debug.apk
echo 'BUILD SUCCESSFUL in 1s'
";

fn project(cx: &mut TestAppContext) -> Rig {
    let mut rig = rig_with(
        cx,
        &[
            ("settings.gradle.kts", b"include(\":app\", \":lib\")\n"),
            ("gradlew", GRADLEW),
            (
                "app/build.gradle.kts",
                b"plugins { id(\"com.android.application\") }\nandroid {\n    namespace = \"com.example.app\"\n    defaultConfig { applicationId = \"com.example.app\" }\n}\n",
            ),
            ("lib/build.gradle.kts", b"plugins { id(\"com.android.library\") }\n"),
        ],
    );
    rig.trust();
    rig
}

fn run(rig: &Rig) -> Entity<Run> {
    rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone())
}

fn detected(rig: &mut Rig) -> RunConfig {
    let run = run(rig);
    let r = run.clone();
    rig.until("the Android configuration", move |cx| {
        r.read_with(cx, |r, _| r.configs().iter().any(|c| c.kind == "android"))
    });
    let android: Vec<RunConfig> =
        run.read_with(&rig.cx, |r, _| r.configs().iter().filter(|c| c.kind == "android").cloned().collect());
    assert_eq!(android.len(), 1, "the app module only, not the library: {android:#?}");
    android[0].clone()
}

/// Opens Logcat, which watches the first online device of the fake (`0a1b2c3d`).
fn watch_phone(rig: &mut Rig) {
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_tool(ToolId::Logcat, window, cx)));
    let logcat = rig.ws.read_with(&rig.cx, |w, _| w.logcat());
    rig.until("the phone", move |cx| logcat.read_with(cx, |l, _| l.serial() == Some("0a1b2c3d")));
    // The panel's own `adb logcat` starts in the background: let it, before a test reads the calls of a run.
    rig.until("its log", |_| calls().iter().any(|c| c.contains(" logcat ")));
}

fn text(rig: &Rig, run: &Entity<Run>) -> String {
    run.read_with(&rig.cx, |r, cx| r.view(0).map(|v| v.read(cx).text()).unwrap_or_default())
}

fn wait_text(rig: &mut Rig, run: &Entity<Run>, needle: &str) {
    let r = run.clone();
    rig.until(needle, move |cx| r.read_with(cx, |r, cx| r.view(0).is_some_and(|v| v.read(cx).text().contains(needle))));
}

fn wait_exit(rig: &mut Rig, run: &Entity<Run>) -> Option<i32> {
    let r = run.clone();
    rig.until("the exit", move |cx| r.read_with(cx, |r, _| r.exit_code(0).is_some()));
    run.read_with(&rig.cx, |r, _| r.exit_code(0).unwrap())
}

fn calls() -> Vec<String> {
    std::fs::read_to_string(fake().join("calls")).unwrap_or_default().lines().map(str::to_owned).collect()
}

#[gpui_kit::test]
fn run_builds_installs_and_starts_the_app_on_the_watched_device_and_stop_force_stops_it(cx: &mut TestAppContext) {
    let _guard = lock();
    let mut rig = project(cx);
    let config = detected(&mut rig);
    assert_eq!((config.id.as_str(), config.name.as_str()), ("android::app", "app"));
    let params = &config.extras.params;
    assert_eq!(params.get("package").map(String::as_str), Some("com.example.app"));
    assert_eq!(params.get("module").map(String::as_str), Some(":app"));
    assert_eq!(params.get("wrapper").map(String::as_str), Some("true"));
    let adb = fake().join("fake-adb").display().to_string();
    assert_eq!(config.extras.stop_command, Some(format!("{adb} shell am force-stop com.example.app")));

    watch_phone(&mut rig);
    let _ = std::fs::remove_file(fake().join("calls"));
    let run = run(&rig);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config, cx)));
    wait_text(&mut rig, &run, "Starting: Intent { cmp=com.example.app/.MainActivity }");
    let shown = text(&rig, &run);
    assert!(shown.contains("./gradlew :app:assembleDebug, adb install, start com.example.app"), "{shown}");
    assert!(shown.contains("BUILD SUCCESSFUL") && shown.contains("Success"), "{shown}");
    let root = rig.ws.read_with(&rig.cx, |w, _| w.project().unwrap().root.clone());
    assert_eq!(std::fs::read_to_string(root.join("gradle-calls")).unwrap(), ":app:assembleDebug\n");
    let rig_calls = calls();
    let apk = "app/build/outputs/apk/debug/app-debug.apk";
    assert_eq!(
        rig_calls[..3],
        [
            format!("[0a1b2c3d] install -r -t {apk}"),
            "[0a1b2c3d] shell cmd package resolve-activity --brief -c android.intent.category.LAUNCHER com.example.app"
                .to_owned(),
            "[0a1b2c3d] shell am start -n com.example.app/.MainActivity".to_owned(),
        ],
        "{rig_calls:#?}"
    );
    assert!(run.read_with(&rig.cx, |r, _| r.exit_code(0).is_none()), "the run lasts while the app does");

    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.stop(0, cx)));
    assert_eq!(wait_exit(&mut rig, &run), Some(0));
    wait_text(&mut rig, &run, "com.example.app is no longer running");
    assert!(calls().contains(&"[0a1b2c3d] shell am force-stop com.example.app".to_owned()), "{:#?}", calls());
}

#[gpui_kit::test]
fn a_failed_install_shows_what_adb_said(cx: &mut TestAppContext) {
    let _guard = lock();
    std::fs::copy(fake().join("install-failure.txt"), fake().join("install.exit")).unwrap();
    let mut rig = project(cx);
    let mut config = detected(&mut rig);
    config.env.insert("ANDROID_SERIAL".into(), "emulator-5554".into());
    let run = run(&rig);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config, cx)));
    assert_eq!(wait_exit(&mut rig, &run), Some(1));
    let shown = text(&rig, &run);
    assert!(shown.contains("INSTALL_FAILED_UPDATE_INCOMPATIBLE"), "{shown}");
    assert!(!calls().iter().any(|c| c.contains("am start")), "nothing is started: {:#?}", calls());
    assert!(calls().iter().all(|c| c.starts_with("[emulator-5554] ")), "the configured device: {:#?}", calls());
}

#[gpui_kit::test]
fn the_form_edits_the_variant_the_launch_and_the_device(cx: &mut TestAppContext) {
    let _guard = lock();
    let mut rig = project(cx);
    let config = detected(&mut rig);
    let kind = ide_gpui::runtypes::type_for("android").unwrap();
    let mut params = kind.form_params(&config).unwrap();
    params.insert("variant".into(), "freeRelease".into());
    params.insert("launch".into(), "activity".into());
    assert_eq!(kind.missing(&params).iter().map(|f| f.key).collect::<Vec<_>>(), ["activity"]);
    params.insert("activity".into(), ".SettingsActivity".into());
    params.insert("device".into(), "R58M42ABCDE".into());
    let edited = kind.apply(config, params);
    assert_eq!(
        edited.args[3..9],
        [
            "./gradlew",
            ":app:assembleFreeRelease",
            "app/build/outputs/apk/free/release",
            "com.example.app",
            "activity",
            ".SettingsActivity"
        ]
    );
    assert_eq!(edited.extras.params.get("device").map(String::as_str), Some("R58M42ABCDE"));
}

#[gpui_kit::test]
fn the_device_field_wins_over_the_watched_device(cx: &mut TestAppContext) {
    let _guard = lock();
    let mut rig = project(cx);
    let config = detected(&mut rig);
    watch_phone(&mut rig);
    let kind = ide_gpui::runtypes::type_for("android").unwrap();
    let mut params = kind.form_params(&config).unwrap();
    params.insert("device".into(), "emulator-5554".into());
    params.insert("launch".into(), "none".into());
    let config = kind.apply(config, params);
    let _ = std::fs::remove_file(fake().join("calls"));
    let run = run(&rig);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config, cx)));
    assert_eq!(wait_exit(&mut rig, &run), Some(0), "installed, nothing started: {}", text(&rig, &run));
    assert_eq!(calls(), ["[emulator-5554] install -r -t app/build/outputs/apk/debug/app-debug.apk"]);
}
