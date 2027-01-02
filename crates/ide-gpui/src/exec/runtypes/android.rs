//! Android and Flutter configurations.

use super::*;

/// The environment variable with the IDE's process id in an Android run and its Stop. The state of a run is named after
/// it: otherwise Stop in one IDE ends the build another one runs for the same app and device.
pub const IDE_PID: &str = "OPENIDEA_IDE_PID";

/// Builds an Android app module, installs its APK on the device `ANDROID_SERIAL` names (adb's own variable) and
/// starts it, then runs while the app does. Arguments: Gradle, its task, the APK folder, the package, the launch
/// (`default`, `activity` or `none`), the activity, adb, and `true` to debug: the app then waits for a debugger, its
/// JDWP port is forwarded to a free local one, announced as a JVM agent announces its port, and removed at the end.
/// A ninth argument names the APK selector. It leaves its state where [`ANDROID_STOP_SCRIPT`] finds it, by [`IDE_PID`].
pub const ANDROID_SCRIPT: &str = r#"gradle=$1 task=$2 apks=$3 package=$4 launch=$5 activity=$6 adb=$7 debug=$8
# What a Stop finds (see ANDROID_STOP_SCRIPT): this run's process group, whether it started the app, its forward.
state=${TMPDIR:-/tmp}/openidea-android-$(id -u)-${OPENIDEA_IDE_PID:-any}-${ANDROID_SERIAL:-any}-$package
rm -f "$state.launched" "$state.port"
echo $$ > "$state.pid"
port=
trap 'if [ -n "$port" ]; then "$adb" forward --remove "tcp:$port" >/dev/null 2>&1; fi; rm -f "$state.pid" "$state.launched" "$state.port"' EXIT
trap 'exit 130' INT TERM HUP
case $package in
  *[!A-Za-z0-9_.]*|.*|*.|*..*|[0-9_]*|"") echo "Not a valid application ID: $package" >&2; exit 1 ;;
esac
if [ "$launch" = activity ]; then case $activity in
  *[!A-Za-z0-9_.\$]*|*.|*..*|"") echo "Not a valid activity name: $activity" >&2; exit 1 ;;
esac; fi
# One argument for the device's shell, which joins and re-reads what adb shell passes it.
quote() { printf "'%s'" "$(printf '%s' "$1" | sed "s/'/'\\\\''/g")"; }
if [ -f "$gradle" ] && [ ! -x "$gradle" ]; then sh "$gradle" "$task"; else "$gradle" "$task"; fi || exit
if [ -f "$apks/output-metadata.json" ] || [ -f "$apks/base-master.apk" ]; then
  abis=$("$adb" shell getprop ro.product.cpu.abilist | tr -d '\r')
  density=$("$adb" shell wm density 2>/dev/null | tr -d '\r')
  locale=$("$adb" shell getprop persist.sys.locale 2>/dev/null | tr -d '\r')
  names=$("$9" --openidea-android-apks "$apks" "$abis" "$density" "$locale") || exit
  set --
  while IFS= read -r name; do set -- "$@" "$apks/$name"; done <<APKS
$names
APKS
  if [ "$#" -gt 1 ]; then install=install-multiple; else install=install; fi
  echo "Installing $*"
  "$adb" "$install" -r -t "$@" || exit
else
  newest() { ls -t "$@" 2>/dev/null | head -n 1; }
  all=$(newest "$apks"/*.apk)
  if [ -z "$all" ]; then echo "No APK in $apks" >&2; exit 1; fi
  apk=$all
  # Several APKs: per-ABI splits of one variant; install the one the device runs, else a universal one.
  if [ "$(ls "$apks"/*.apk | wc -l)" -gt 1 ]; then
    apk=
    for abi in $("$adb" shell getprop ro.product.cpu.abilist 2>/dev/null | tr -d '\r' | tr ',' ' '); do
      apk=$(newest "$apks"/*-"$abi"-*.apk "$apks"/*-"$abi".apk)
      [ -n "$apk" ] && break
    done
    [ -n "$apk" ] || apk=$(newest "$apks"/*-universal-*.apk "$apks"/*-universal.apk)
    if [ -z "$apk" ]; then
      apk=$(ls -t "$apks"/*.apk | grep -v -E -e '-(armeabi|armeabi-v7a|arm64-v8a|x86|x86_64)[-.][^/]*$' | head -n 1)
    fi
    if [ -z "$apk" ]; then echo "No APK in $apks for the device's ABIs" >&2; exit 1; fi
  fi
  echo "Installing $apk"
  "$adb" install -r -t "$apk" || exit
fi
case $launch in
  none) exit 0 ;;
  activity) component=$package/$activity ;;
  *) component=$("$adb" shell cmd package resolve-activity --brief -c android.intent.category.LAUNCHER "$(quote "$package")" 2>/dev/null | tail -n 1 | tr -d '\r') ;;
esac
case $component in
  */*)
    if [ "$debug" = true ]; then wait=-D; else wait=; fi
    started=$("$adb" shell am start $wait -n "$(quote "$component")" 2>&1) ;;
  "") echo "No launcher activity in $package" >&2; exit 1 ;;
  *) [ "$debug" = true ] && { echo "No launcher activity in $package to debug" >&2; exit 1; }
    started=$("$adb" shell monkey -p "$(quote "$package")" -c android.intent.category.LAUNCHER 1 2>&1) ;;
esac
status=$?
echo "$started"
[ $status -eq 0 ] || exit $status
# Older devices end adb shell with 0 whatever the command did: their diagnostics start a line.
if printf '%s\n' "$started" | grep -q -e '^Error' -e '^\*\* No activities found'; then exit 1; fi
touch "$state.launched"
# The process the activity runs in: `android:process` can name another one than the package, private to it
# (`<package>:name`) or global (`com.example.remote`). Without a process name from the device, the package's.
process=
case $component in */*)
  process=$("$adb" shell cmd package resolve-activity -n "$(quote "$component")" 2>/dev/null | tr -d '\r' \
    | sed -n 's/^ *processName=\([^ ]*\).*/\1/p' | head -n 1) ;;
esac
case $process in ""|[!A-Za-z]*|*[!A-Za-z0-9_.:]*|*:*:*|*:|*.) process=$package ;; esac
if [ "$debug" = true ]; then
  # pidof can return several PIDs, including ones that have not yet registered with JDWP.
  debug_pid() {
    pids=$("$adb" shell pidof "$(quote "$process")" 2>/dev/null) || return 1
    advertised=$("$adb" jdwp 2>/dev/null) || return 1
    printf '%s\n' "$advertised" | tr -d '\r' | awk -v pids="$(printf '%s' "$pids" | tr -d '\r')" '
      BEGIN { n = split(pids, ids, " ") }
      /^[0-9]+$/ { for (i = 1; i <= n; i++) if ($0 == ids[i]) { print $0; exit } }
    '
  }
  tries=0
  while [ -z "$port" ] && [ "$tries" -lt 20 ]; do
    tries=$((tries + 1))
    pid=$(debug_pid)
    if [ -z "$pid" ]; then sleep 1; continue; fi
    forwarded=$("$adb" forward tcp:0 "jdwp:$pid" 2>&1)
    status=$?
    forwarded=$(printf '%s' "$forwarded" | tr -d '\r')
    case $forwarded in ''|*[!0-9]*|0) status=1 ;; esac
    if [ "$status" -ne 0 ]; then
      [ "$(debug_pid)" = "$pid" ] || continue
      echo "Cannot forward the debug port of $process: $forwarded" >&2
      exit 1
    fi
    port=$forwarded
    echo "$port" > "$state.port"
    # The process can exit or lose its JDWP registration before the forward completes.
    if [ "$(debug_pid)" != "$pid" ]; then
      "$adb" forward --remove "tcp:$port" >/dev/null 2>&1
      port=
      rm -f "$state.port"
    fi
  done
  if [ -z "$port" ]; then echo "No debuggable process for $process" >&2; exit 1; fi
  echo "Listening for transport dt_socket at address: $port"
fi
sleep 1
# Until the app ends, or the IDE that started this is gone.
while kill -0 "$PPID" 2>/dev/null && "$adb" shell pidof "$(quote "$process")" >/dev/null 2>&1; do sleep 1; done
echo "$package is no longer running""#;

/// The Stop of an Android run. Arguments: adb and the package. Before the run started the app it cancels the build
/// or install (an instance already open on the device stays); after, it force-stops the app. Either way it removes
/// the run's debug forward, which a run killed outright cannot do itself.
pub const ANDROID_STOP_SCRIPT: &str = r#"adb=$1 package=$2
state=${TMPDIR:-/tmp}/openidea-android-$(id -u)-${OPENIDEA_IDE_PID:-any}-${ANDROID_SERIAL:-any}-$package
if [ -f "$state.launched" ]; then
  "$adb" shell am force-stop "'$package'"
else
  pid=$(cat "$state.pid" 2>/dev/null)
  if [ -n "$pid" ]; then kill -TERM "-$pid" 2>/dev/null; fi
fi
port=$(cat "$state.port" 2>/dev/null)
if [ -n "$port" ]; then "$adb" forward --remove "tcp:$port" >/dev/null 2>&1; fi
exit 0"#;

/// Whether `id` can be an application ID: dot-separated Java identifiers, at least two, each starting with a letter.
pub fn valid_application_id(id: &str) -> bool {
    let parts: Vec<&str> = id.split('.').collect();
    parts.len() >= 2
        && parts.iter().all(|s| {
            s.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
                && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
}

/// Whether `name` can be an activity: a class name, relative to the package when it starts with a dot. Nested
/// classes use `$`.
pub fn valid_activity(name: &str) -> bool {
    let name = name.strip_prefix('.').unwrap_or(name);
    !name.is_empty()
        && name.split('.').all(|s| {
            s.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$')
                && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
        })
}

/// What is wrong with an Android configuration's application ID or activity, by field key.
pub fn android_errors(q: &Params) -> Vec<(&'static str, &'static str)> {
    let mut errors = Vec::new();
    let package = p(q, "package").trim();
    if !package.is_empty() && !valid_application_id(package) {
        errors.push(("package", "Not a valid application ID"));
    }
    let activity = p(q, "activity").trim();
    if p(q, "launch") == "activity" && !activity.is_empty() && !valid_activity(activity) {
        errors.push(("activity", "Not a valid activity name"));
    }
    errors
}

/// Why `config` cannot start on this platform; `debug` for the steps of a Debug, `has_sh` whether the run finds `sh`.
/// An Android App run's build, install, launch and debug forward are a POSIX shell script: on Windows Git's `sh`
/// builds, installs and starts the app, but the script takes the IDE for gone at once, so a debug session would lose
/// its forward.
pub fn unavailable(
    config: &RunConfig,
    debug: bool,
    windows: bool,
    has_sh: impl FnOnce() -> bool,
) -> Option<&'static str> {
    if config.kind != "android" || !windows {
        return None;
    }
    // A Debug without before launch steps starts the run with the debug field set.
    if debug || p(&config.extras.params, "debug") == "true" {
        return Some(
            "Android Debug is not available on Windows yet. To debug an app already running on the device, use \
             Attach Debugger to Android Process.",
        );
    }
    (!has_sh()).then_some(
        "Android Run on Windows needs sh. Install Git for Windows and add its bin folder (usually \
         C:\\Program Files\\Git\\bin) to PATH.",
    )
}

/// Whether `sh` is on the `PATH` a run of `config` gets, in its directory or else in `root`.
pub fn finds_sh(config: &RunConfig, root: &std::path::Path) -> bool {
    let dir = config.cwd.as_deref().map_or_else(|| root.to_path_buf(), |d| root.join(d));
    ide_core::process::find_executable("sh", &ide_run::wrap::search_path_in(config, &dir)).is_some()
}

/// The Stop of an Android run as one command line for the platform shell; none for an invalid application ID.
pub(super) fn android_stop(package: &str) -> Option<String> {
    android_stop_with(&adb(), package, cfg!(windows))
}

fn android_stop_with(adb: &str, package: &str, windows: bool) -> Option<String> {
    if !valid_application_id(package) {
        return None;
    }
    if windows {
        // cmd takes `\` as it is: only the path is quoted (an application ID has nothing to quote).
        return Some(format!("\"{adb}\" shell am force-stop {package}"));
    }
    let words = ["sh", "-c", ANDROID_STOP_SCRIPT, "android-stop", adb, package];
    Some(words.iter().map(|w| sh_quote(w)).collect::<Vec<_>>().join(" "))
}

/// `word` as one POSIX shell word.
pub(super) fn sh_quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// `freeDebug` → `free/debug`: where the Android Gradle plugin puts a variant's APKs under `build/outputs/apk`.
pub fn apk_dir(variant: &str) -> String {
    let split = variant.rfind(|c: char| c.is_ascii_uppercase());
    match split {
        Some(i) if i > 0 => format!("{}/{}", &variant[..i], variant[i..].to_ascii_lowercase()),
        _ => variant.to_ascii_lowercase(),
    }
}

/// `:app` and `freeDebug` → `:app:assembleFreeDebug`.
pub fn assemble_task(module: &str, variant: &str) -> String {
    let mut chars = variant.chars();
    let variant = chars.next().map(|c| c.to_ascii_uppercase().to_string() + chars.as_str()).unwrap_or_default();
    format!("{}:assemble{variant}", module.trim_end_matches(':'))
}

fn android_variant(q: &Params) -> &str {
    Some(p(q, "variant").trim()).filter(|v| !v.is_empty()).unwrap_or("debug")
}

/// The adb the IDE uses (the SDK's, found the way Logcat finds it), or `adb` from `PATH`.
pub fn adb() -> String {
    ide_android::adb_executable().map_or_else(|| "adb".to_owned(), |p| p.display().to_string())
}

pub(super) static FLUTTER: Type = Type {
    id: "flutter",
    label: "Flutter",
    owns_cwd: false,
    defaults: &[("entry", "lib/main.dart"), ("mode", "debug")],
    fields: &[
        req("entry", "Dart entrypoint"),
        f("device", "Device ID"),
        sel("mode", "Build mode", &[("debug", "Debug"), ("profile", "Profile"), ("release", "Release")]),
        f("flavor", "Flavor"),
        f("arguments", "Additional run arguments"),
        f("attachArguments", "Additional attach arguments"),
    ],
    line: |q| line("flutter", crate::lang::mobile::flutter::arguments(q)),
    from: crate::lang::mobile::flutter::form,
};

pub(super) static ANDROID: Type = Type {
    id: "android",
    label: "Android App",
    owns_cwd: true,
    defaults: &[("variant", "debug"), ("launch", "default"), ("wrapper", "true")],
    fields: &[
        f("projectDir", "Gradle project"),
        req("module", "Module"),
        req("package", "Application ID"),
        f("variant", "Build variant"),
        sel(
            "launch",
            "Launch",
            &[("default", "Default Activity"), ("activity", "Specified Activity"), ("none", "Nothing")],
        ),
        only(req("activity", "Activity"), |q| p(q, "launch") == "activity"),
        f("device", "Device serial"),
        check("wrapper", "Use the Gradle wrapper"),
    ],
    line: |q| {
        let gradle = if p(q, "wrapper") == "true" { "./gradlew" } else { "gradle" };
        let module = p(q, "module").trim();
        let folder = module.trim_matches(':').replace(':', "/");
        let apks = format!(
            "{}build/outputs/apk/{}",
            if folder.is_empty() { String::new() } else { folder + "/" },
            apk_dir(android_variant(q))
        );
        let args = [
            "-c",
            ANDROID_SCRIPT,
            "android-run",
            gradle,
            &assemble_task(module, android_variant(q)),
            &apks,
            p(q, "package").trim(),
            p(q, "launch"),
            p(q, "activity").trim(),
            &adb(),
            p(q, "debug"),
            crate::lang::mobile::android::apk::executable(),
        ];
        Line {
            command: "sh".into(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            cwd: cwd_of(q, "projectDir"),
        }
    },
    from: |_| None,
};

/// What the console shows for an Android run in place of its script.
pub fn android_display(q: &Params) -> String {
    let gradle = if p(q, "wrapper") == "true" { "./gradlew" } else { "gradle" };
    format!(
        "{gradle} {}, adb install, start {}",
        assemble_task(p(q, "module").trim(), android_variant(q)),
        p(q, "package").trim()
    )
}

/// The Android run and stop scripts against a fake adb that logs its calls.
#[cfg(all(test, unix))]
mod android_script {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    use std::time::{Duration, SystemTime};

    /// Answers from files next to it: `started` (and `start.exit`) for `am start`, `resolved` for a component's
    /// resolution, `process` is the one `pidof` finds while `running` exists.
    const FAKE_ADB: &str = r#"#!/bin/sh
d=$(dirname "$0")
echo "$*" >> "$d/calls"
last=$(eval echo "\${$#}" | tr -d "'")
case "$*" in
  "shell getprop ro.product.cpu.abilist") echo "arm64-v8a,armeabi-v7a" ;;
  install*) echo Success ;;
  "shell cmd package resolve-activity --brief "*) echo "$last/.MainActivity" ;;
  "shell cmd package resolve-activity -n "*) cat "$d/resolved" 2>/dev/null ;;
  "shell am start "*)
    if [ -f "$d/started" ]; then cat "$d/started"; else echo "Starting: Intent { cmp=$last }"; fi
    exit "$(cat "$d/start.exit" 2>/dev/null || echo 0)" ;;
  "shell pidof "*) [ -f "$d/running" ] && [ "$last" = "$(cat "$d/process")" ] && { cat "$d/pids" 2>/dev/null || echo 4242; } || exit 1 ;;
  jdwp)
    if [ -f "$d/first-jdwp" ]; then cat "$d/first-jdwp"; rm "$d/first-jdwp"
    else cat "$d/jdwp" 2>/dev/null || echo 4242; fi ;;
  "forward tcp:0 "*) echo 45123 ;;
esac
"#;

    struct Device(tempfile::TempDir);

    impl Device {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let adb = dir.path().join("adb");
            ide_core::script::write_executable_script(&adb, FAKE_ADB);
            std::fs::create_dir_all(dir.path().join("apks")).unwrap();
            std::fs::write(dir.path().join("process"), "com.example.app").unwrap();
            Self(dir)
        }

        fn path(&self, name: &str) -> std::path::PathBuf {
            self.0.path().join(name)
        }

        fn write(&self, name: &str, text: &str) {
            std::fs::write(self.path(name), text).unwrap();
        }

        /// An APK built `age` seconds ago.
        fn apk(&self, name: &str, age: u64) {
            let path = self.path("apks").join(name);
            let file = std::fs::File::create(&path).unwrap();
            file.set_modified(SystemTime::now() - Duration::from_secs(age)).unwrap();
        }

        fn calls(&self) -> Vec<String> {
            std::fs::read_to_string(self.path("calls")).unwrap_or_default().lines().map(str::to_owned).collect()
        }

        fn command(&self, script: &str, name: &str, args: &[&str]) -> Command {
            let mut cmd = Command::new("sh");
            cmd.arg("-c").arg(script).arg(name).args(args);
            cmd.current_dir(self.0.path()).env("TMPDIR", self.0.path()).env("ANDROID_SERIAL", "s1").env(IDE_PID, "1");
            cmd
        }

        fn run(&self, launch: &str, activity: &str, debug: &str) -> Command {
            let adb = self.path("adb").display().to_string();
            self.command(
                ANDROID_SCRIPT,
                "android-run",
                &["true", ":app:assembleDebug", "apks", "com.example.app", launch, activity, &adb, debug],
            )
        }

        /// Runs the configuration's Stop as the process manager of IDE `ide` does: its line through `sh -c`.
        fn stop(&self, ide: &str) {
            let mut q = Params::new();
            q.insert("module".into(), ":app".into());
            q.insert("package".into(), "com.example.app".into());
            let mut config = ANDROID.apply(
                RunConfig {
                    id: "a".into(),
                    name: "a".into(),
                    kind: "android".into(),
                    command: String::new(),
                    args: Vec::new(),
                    cwd: None,
                    env: Default::default(),
                    detected: false,
                    is_test: false,
                    debug_adapter: None,
                    allow_parallel: false,
                    extras: Default::default(),
                },
                q,
            );
            let line = config.extras.stop_command.take().unwrap();
            let line = line.replacen(&sh_quote(&adb()), &sh_quote(&self.path("adb").display().to_string()), 1);
            let status = self.command(&line, "stop", &[]).env(IDE_PID, ide).status().unwrap();
            assert!(status.success());
        }
    }

    #[test]
    fn a_nested_activity_reaches_am_start_as_one_device_shell_word() {
        let device = Device::new();
        device.apk("app-debug.apk", 0);
        let status = device.run("activity", ".Outer$Inner", "false").status().unwrap();
        assert!(status.success());
        assert!(
            device.calls().contains(&"shell am start -n 'com.example.app/.Outer$Inner'".to_owned()),
            "{:#?}",
            device.calls()
        );
    }

    #[test]
    fn an_activity_or_application_id_with_shell_operators_is_refused() {
        let device = Device::new();
        device.apk("app-debug.apk", 0);
        let status = device.run("activity", ".Main;reboot", "false").status().unwrap();
        assert!(!status.success());
        assert!(device.calls().iter().all(|c| !c.starts_with("shell am start")), "{:#?}", device.calls());

        let mut q = Params::new();
        q.insert("package".into(), "com.example;reboot".into());
        q.insert("launch".into(), "activity".into());
        q.insert("activity".into(), ".Outer$Inner".into());
        assert_eq!(android_errors(&q), [("package", "Not a valid application ID")]);
        assert_eq!(android_stop("com.example;reboot"), None);
        assert_eq!(android_stop_with("adb", "com.example;reboot", true), None);
        assert!(valid_application_id("com.example.app_2") && !valid_application_id("app") && !valid_activity("a b"));
    }

    /// cmd runs the Stop on Windows: `\` stays single, as the path is written there.
    #[test]
    fn the_windows_android_stop_is_a_cmd_line_with_the_path_as_written() {
        let adb = r"C:\Users\me\AppData\Local\Android\Sdk\platform-tools\adb.exe";
        assert_eq!(
            android_stop_with(adb, "com.example.app", true).unwrap(),
            format!("\"{adb}\" shell am force-stop com.example.app")
        );
    }

    #[test]
    fn an_activity_named_error_that_started_is_a_successful_launch() {
        let device = Device::new();
        device.apk("app-debug.apk", 0);
        let status = device.run("activity", ".ErrorActivity", "false").status().unwrap();
        assert_eq!(status.code(), Some(0));
    }

    #[test]
    fn adb_failing_to_start_the_app_fails_the_run() {
        let device = Device::new();
        device.apk("app-debug.apk", 0);
        device.write("started", "error: device offline\n");
        device.write("start.exit", "1");
        assert_eq!(device.run("default", "", "false").status().unwrap().code(), Some(1));
        // An older device ends adb shell with 0 and says what went wrong at the start of a line.
        device.write("started", "Starting: Intent { cmp=com.example.app/.Main }\nError type 3\n");
        device.write("start.exit", "0");
        assert_eq!(device.run("default", "", "false").status().unwrap().code(), Some(1));
    }

    #[test]
    fn the_apk_for_the_devices_abi_is_installed_rather_than_the_newest() {
        let device = Device::new();
        device.apk("app-arm64-v8a-debug.apk", 60);
        device.apk("app-x86_64-debug.apk", 0);
        assert!(device.run("none", "", "false").status().unwrap().success());
        assert!(
            device.calls().contains(&"install -r -t apks/app-arm64-v8a-debug.apk".to_owned()),
            "{:#?}",
            device.calls()
        );
    }

    #[test]
    fn debug_retries_a_disappearing_jdwp_process_and_never_forwards_a_non_debuggable_pid() {
        let device = Device::new();
        device.apk("app-debug.apk", 0);
        device.write("running", "");
        device.write("pids", "42 4242 8989\r\n");
        device.write("first-jdwp", "4242\r\n");
        device.write("jdwp", "8989\r\n");
        let mut child = device.run("default", "", "true").stdout(Stdio::piped()).spawn().unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap()).lines();
        assert!(out.by_ref().map_while(Result::ok).any(|l| l == "Listening for transport dt_socket at address: 45123"));
        std::fs::remove_file(device.path("running")).unwrap();
        assert!(child.wait().unwrap().success());
        let forwards: Vec<_> = device.calls().into_iter().filter(|c| c.starts_with("forward ")).collect();
        assert_eq!(
            forwards,
            [
                "forward tcp:0 jdwp:4242",
                "forward --remove tcp:45123",
                "forward tcp:0 jdwp:8989",
                "forward --remove tcp:45123"
            ]
        );
    }

    #[test]
    fn debug_forwards_the_process_the_activity_runs_in() {
        let device = Device::new();
        device.apk("app-debug.apk", 0);
        device.write("resolved", "  name=.MainActivity\n  processName=com.example.app:ui\n");
        device.write("process", "com.example.app:ui");
        device.write("running", "");
        let mut child = device.run("default", "", "true").stdout(Stdio::piped()).spawn().unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let announced =
            out.lines().map_while(Result::ok).any(|l| l == "Listening for transport dt_socket at address: 45123");
        assert!(announced, "{:#?}", device.calls());
        assert!(device.calls().contains(&"forward tcp:0 jdwp:4242".to_owned()), "{:#?}", device.calls());
        assert!(device.path(&format!("openidea-android-{}-1-s1-com.example.app.port", uid())).exists());
        // Stop force-stops the app it started and removes the forward.
        device.stop("1");
        std::fs::remove_file(device.path("running")).unwrap();
        child.wait().unwrap();
        let calls = device.calls();
        assert!(calls.contains(&"shell am force-stop 'com.example.app'".to_owned()), "{calls:#?}");
        assert!(calls.contains(&"forward --remove tcp:45123".to_owned()), "{calls:#?}");
    }

    #[test]
    fn debug_forwards_an_activity_in_a_process_with_a_global_name() {
        let device = Device::new();
        device.apk("app-debug.apk", 0);
        device.write("resolved", "  name=.MainActivity\n  processName=com.example.remote\n");
        device.write("process", "com.example.remote");
        device.write("running", "");
        let mut child = device.run("default", "", "true").stdout(Stdio::piped()).spawn().unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap()).lines();
        let announced =
            out.by_ref().map_while(Result::ok).any(|l| l == "Listening for transport dt_socket at address: 45123");
        assert!(announced, "{:#?}", device.calls());
        std::fs::remove_file(device.path("running")).unwrap();
        assert!(child.wait().unwrap().success());
        let calls = device.calls();
        assert!(calls.contains(&"shell pidof 'com.example.remote'".to_owned()), "{calls:#?}");
        assert!(calls.contains(&"forward tcp:0 jdwp:4242".to_owned()), "{calls:#?}");
    }

    #[test]
    fn a_process_name_the_device_cannot_give_falls_back_to_the_package() {
        let answers = [
            None,
            Some("/system/bin/sh: cmd: not found\n"),
            Some("  processName=\n"),
            Some("  processName=:ui\n"),
            Some("  processName=com.example.app:\n"),
            Some("  processName=1st.process\n"),
            Some("  processName=com.example;reboot\n"),
            Some("  processName=$(reboot)\n"),
        ];
        let runs: Vec<_> = answers
            .iter()
            .map(|answer| {
                let device = Device::new();
                device.apk("app-debug.apk", 0);
                if let Some(answer) = answer {
                    device.write("resolved", answer);
                }
                let child = device.run("default", "", "false").stdout(Stdio::null()).spawn().unwrap();
                (device, child)
            })
            .collect();
        for ((device, mut child), answer) in runs.into_iter().zip(answers) {
            assert!(child.wait().unwrap().success(), "{answer:?}");
            let watched: Vec<_> = device.calls().into_iter().filter(|c| c.starts_with("shell pidof ")).collect();
            assert_eq!(watched, ["shell pidof 'com.example.app'"], "{answer:?}");
        }
    }

    /// A build that lasts until it is stopped, in its own process group as the process manager starts a run.
    fn long_build(device: &Device) -> std::process::Child {
        use std::os::unix::process::CommandExt;
        device.write("gradle", "#!/bin/sh\necho > building\nexec sleep 30\n");
        ide_core::script::make_executable(&device.path("gradle"));
        let adb = device.path("adb").display().to_string();
        let args = ["./gradle", ":app:assembleDebug", "apks", "com.example.app", "default", "", &adb, "false"];
        let build = device.command(ANDROID_SCRIPT, "android-run", &args).process_group(0).spawn().unwrap();
        while !device.path("building").exists() {
            std::thread::sleep(Duration::from_millis(20));
        }
        build
    }

    #[test]
    fn stop_during_the_build_cancels_it_and_leaves_the_app_alone() {
        let device = Device::new();
        let mut build = long_build(&device);
        device.stop("1");
        let ended = build.wait().unwrap();
        assert!(!ended.success(), "the build was cancelled");
        assert!(device.calls().iter().all(|c| !c.contains("force-stop")), "{:#?}", device.calls());
    }

    #[test]
    fn stop_in_another_ide_leaves_the_build_of_this_one_alone() {
        let device = Device::new();
        let mut build = long_build(&device);
        device.stop("2");
        // A signal would have ended it by then: `sleep` does not hold one back.
        std::thread::sleep(Duration::from_millis(300));
        assert!(build.try_wait().unwrap().is_none(), "the build of IDE 1 goes on");
        device.stop("1");
        assert!(!build.wait().unwrap().success(), "its own Stop cancels it");
    }

    fn uid() -> String {
        let out = Command::new("id").arg("-u").output().unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    #[test]
    fn the_stop_line_quotes_each_argument_for_the_shell() {
        assert_eq!(sh_quote("it's"), r"'it'\''s'");
    }
}
