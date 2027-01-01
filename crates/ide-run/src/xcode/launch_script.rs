//! Shell scripts that build, install and start an app.

use crate::xcode::settings::xcodebuild;
use std::collections::BTreeMap;
use std::path::Path;

/// Quotes `s` as one `sh` word.
pub(super) fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// The shell of the scripts that `wait` for the app. macOS's `/bin/sh` is bash 3.2, whose `wait`
/// sleeps on when a signal lands just before it blocks: the trap ran only once the app ended, and a
/// Stop did nothing. dash checks for pending signals and starts waiting in one step
/// (`sigsuspend`); macOS ships it.
pub(super) const SCRIPT_SHELL: &str = if cfg!(target_os = "macos") { "/bin/dash" } else { "/bin/sh" };

/// Script line before a Stop's SIGTERM: a child forked at that very moment still has the shell's
/// signal handler until it runs its program, and would drop the signal.
const SETTLE: &str = "sleep 0.1\n";

/// `env` and the variables of `env` that dash drops from its environment (names like
/// `com.example.mode`, which a scheme can set), to put before a launch command.
fn launch_env(env: &BTreeMap<String, String>) -> String {
    let dropped = |k: &str| !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    let vars: String =
        env.iter().filter(|(k, _)| dropped(k)).map(|(k, v)| sh_quote(&format!("{k}={v}")) + " ").collect();
    if vars.is_empty() { vars } else { format!("env {vars}") }
}

/// The script a run executes: build, boot the simulator and show it (Xcode 27 replaced the
/// Simulator app with DeviceHub), install, then launch with the app's output on the console.
/// The app's arguments follow the script as `$@`. `simctl` passes SIGTERM on to the app but not
/// the SIGINT a Stop sends, so the script turns that into a SIGTERM. The trap ends the script itself
/// and is set before the launch, so that no Stop falls between the two. A SIGTERM the app never acts
/// on (a debugger held it) would leave `simctl` waiting for it forever, and the simulator would
/// keep the next launch or test waiting too: after 3 s the app is terminated through the
/// simulator (in the background: that waits too while a debugger holds the app), and after 5 s
/// `simctl` is killed. With `wait_for_debugger` the
/// app stays suspended until a debugger attaches; the script prints `<bundle id>: <pid>` for it
/// (simctl prints that line too, but holds it back until it exits when its output is a pipe).
/// `simctl` exits 0 however the app ended, so the run's exit status comes from the simulator's
/// log, watched from the start so that it is connected by the launch ([`watch_exits`],
/// [`report_exit`]).
pub fn launch_script(
    build_args: &[String],
    udid: &str,
    app: &Path,
    bundle_id: &str,
    wait_for_debugger: bool,
    env: &BTreeMap<String, String>,
) -> String {
    let build: Vec<String> = build_args.iter().map(|a| sh_quote(a)).collect();
    let (udid, app, bundle_id) = (sh_quote(udid), sh_quote(&app.to_string_lossy()), sh_quote(bundle_id));
    format!(
        "{watch}\
         set -e\n\
         {} {} build\n\
         xcrun simctl bootstatus {udid} -b >/dev/null\n\
         open -a Simulator 2>/dev/null || open -a DeviceHub 2>/dev/null || true\n\
         xcrun simctl install {udid} {app}\n\
         set +e\n\
         kill -0 $watcher 2>/dev/null || watch\n\
         tries=0\n\
         while [ ! -s \"$exits\" ] && [ $tries -lt 10 ]; do sleep 0.2; tries=$((tries + 1)); done\n\
         touch \"$launched\"; tracked=$(grep -cF \"Now tracking process: [app<\"{bundle_id}\"(\" \"$exits\")\n\
         status=\n\
         stop() {{\n\
         s=$?; [ -n \"$status\" ] || status=$s\n\
         trap : INT TERM\n\
         launch=$!\n\
         [ \"$launch\" != \"$watcher\" ] || exit 130\n\
         {SETTLE}\
         kill -TERM $launch 2>/dev/null\n\
         tries=0\n\
         while kill -0 $launch 2>/dev/null; do\n\
         tries=$((tries + 1))\n\
         if [ $tries -eq 15 ]; then xcrun simctl terminate {udid} {bundle_id} >/dev/null 2>&1 & fi\n\
         if [ $tries -ge 25 ]; then kill -KILL $launch 2>/dev/null; fi\n\
         sleep 0.2\n\
         done\n\
         wait $launch 2>/dev/null; s=$?; [ $s -eq 127 ] || status=$s\n\
         exit $status\n\
         }}\n\
         trap stop INT TERM\n\
         {env}xcrun simctl launch --console-pty --terminate-running-process{wait} {udid} {bundle_id} \"$@\" &\n\
         launch=$!\n\
         {announce}\
         wait $launch; status=$?\n\
         {report}\
         exit $status\n",
        xcodebuild(),
        build.join(" "),
        env = launch_env(env),
        watch = watch_exits(&udid),
        report = report_exit(&bundle_id),
        wait = if wait_for_debugger { " --wait-for-debugger" } else { "" },
        announce = if wait_for_debugger { announce_suspended(&udid, &bundle_id) } else { String::new() },
    )
}

/// Script lines that start, before the build, a `log stream` of the simulator's `runningboardd`
/// (`udid` already quoted for `sh`): it logs each app it starts tracking (`Now tracking process:
/// [app<bundle id(…)>:pid]`) and each app's wait status when it ends (`[app<bundle id(…)>:pid]
/// termination reported by launchd (domain, code, status)`). `watch` starts it again before the
/// launch when it ended (the simulator was not booted yet); the launch waits at most 2 s for it
/// to connect (print its header). It is killed however the script ends, a Stop's SIGINT during
/// the build included (a background job ignores SIGINT, and dash runs no `EXIT` trap when a
/// signal ends it).
fn watch_exits(udid: &str) -> String {
    format!(
        "watcher= exits= launched=\n\
         unwatch() {{\n\
         # Once, though a signal's trap and then EXIT both call it: bash 3.2, macOS's sh, exits with 130 instead of\n\
         # by the signal when the signal's trap removed the EXIT trap.\n\
         [ -z \"$unwatched\" ] || return 0\n\
         unwatched=1\n\
         # A signal may land between the start of the log reader and the line that keeps its pid.\n\
         reader=${{watcher:-$!}}\n\
         if [ -n \"$reader\" ]; then\n\
         # Reap the log reader even if it ignores TERM. Never let cleanup change the run's status.\n\
         kill \"$reader\" 2>/dev/null || :\n\
         for attempt in 1 2 3 4 5; do\n\
         kill -0 \"$reader\" 2>/dev/null || break\n\
         if [ \"$attempt\" = 5 ]; then kill -KILL \"$reader\" 2>/dev/null || :; else sleep 0.05; fi\n\
         done\n\
         wait \"$reader\" 2>/dev/null || :\n\
         fi\n\
         rm -f \"$exits\" \"$launched\"\n\
         }}\n\
         trap unwatch EXIT\n\
         trap '{SETTLE}unwatch; trap - INT; kill -INT $$' INT\n\
         trap '{SETTLE}unwatch; trap - TERM; kill -TERM $$' TERM\n\
         exits=$(mktemp); launched=$(mktemp)\n\
         watch() {{ watcher=; xcrun simctl spawn {udid} log stream --style compact --predicate 'process == \"runningboardd\" AND (eventMessage CONTAINS \"termination reported by launchd\" OR eventMessage BEGINSWITH \"Now tracking process\")' >\"$exits\" 2>/dev/null & watcher=$!; }}\n\
         watch\n"
    )
}

/// Script lines that run after a successful `simctl launch` without a Stop: the app is the first copy
/// of `bundle_id` (quoted for `sh`) the simulator started tracking after the launch began
/// (`$tracked` copies before it); they wait up to 5 s total for it and its wait status.
/// A signal ends the run with `128 + signal` and
/// says so on stderr: `App terminated (SIGKILL)` for a kill (from the app switcher, say), else
/// `App crashed (SIGTRAP)` followed, once the simulator wrote it (at most 10 s), by a link to
/// the crash report for that pid.
fn report_exit(bundle_id: &str) -> String {
    format!(
        "if [ \"$status\" -eq 0 ]; then\n\
         tries=0\n\
         while [ \"$(grep -cF \"Now tracking process: [app<\"{bundle_id}\"(\" \"$exits\")\" -le \"$tracked\" ] && [ $tries -lt 25 ]; do sleep 0.2; tries=$((tries + 1)); done\n\
         pid=$(grep -F \"Now tracking process: [app<\"{bundle_id}\"(\" \"$exits\" | sed -n \"$((tracked + 1))p\" | sed -n 's/.*>:\\([0-9][0-9]*\\)].*/\\1/p')\n\
         while [ -n \"$pid\" ] && ! grep -qF \">:$pid] termination reported by launchd\" \"$exits\" && [ $tries -lt 25 ]; do sleep 0.2; tries=$((tries + 1)); done\n\
         w=\n\
         [ -z \"$pid\" ] || w=$(grep -F \">:$pid] termination reported by launchd\" \"$exits\" | tail -n 1 | sed -n 's/.*, \\([0-9][0-9]*\\))$/\\1/p')\n\
         if [ -n \"$w\" ] && [ $((w & 127)) -ne 0 ]; then\n\
         sig=$((w & 127)); status=$((128 + sig))\n\
         case $sig in\n\
         1|2|9|15) echo \"App terminated (SIG$(kill -l $sig))\" >&2 ;;\n\
         *) echo \"App crashed (SIG$(kill -l $sig))\" >&2\n\
         tries=0; report=\n\
         while [ -z \"$report\" ] && [ $tries -lt 50 ]; do\n\
         report=$(find \"$HOME/Library/Logs/DiagnosticReports\" -name '*.ips' -newer \"$launched\" -exec grep -lE \"\\\"pid\\\" *: *$pid[^0-9]\" {{}} + 2>/dev/null | head -n 1)\n\
         [ -n \"$report\" ] || {{ sleep 0.2; tries=$((tries + 1)); }}\n\
         done\n\
         if [ -n \"$report\" ]; then echo \"Crash report: $report:1\" >&2\n\
         else echo 'No crash report yet: the simulator writes it to ~/Library/Logs/DiagnosticReports later' >&2; fi ;;\n\
         esac\n\
         elif [ -n \"$w\" ]; then status=$((w >> 8 & 255))\n\
         fi\n\
         fi\n"
    )
}

/// Script lines that wait for the app to show up suspended (`ps` state `T`) under its installed
/// bundle, then print `<bundle id>: <pid>` (both already quoted for `sh`).
fn announce_suspended(udid: &str, bundle_id: &str) -> String {
    format!(
        "app_dir=$(xcrun simctl get_app_container {udid} {bundle_id} app)/\n\
         while kill -0 $launch 2>/dev/null; do\n\
         pid=$(ps -axo pid=,stat=,command= | awk -v dir=\"$app_dir\" '$2 ~ /^T/ && index($0, dir) {{ print $1; exit }}')\n\
         if [ -n \"$pid\" ]; then echo {bundle_id}\": $pid\"; break; fi\n\
         sleep 0.2\n\
         done\n"
    )
}

/// The script a run on a physical device executes: build with the project's signing (letting
/// Xcode register the device and fetch profiles, as its own Run does), install, then launch with
/// the app's output on the console. The app's arguments follow the script as `$@`. A Stop's
/// SIGINT becomes a SIGTERM to `devicectl` (a background job ignores SIGINT), which passes it on
/// to the app. When `devicectl` itself fails to launch the app
/// (its JSON outcome is not `success`) and no Stop was asked for, a hint about a locked device
/// follows its error.
pub fn device_launch_script(
    build_args: &[String],
    udid: &str,
    name: &str,
    app: &Path,
    bundle_id: &str,
    env: &BTreeMap<String, String>,
) -> String {
    let build: Vec<String> = build_args.iter().map(|a| sh_quote(a)).collect();
    let (udid, app, bundle_id) = (sh_quote(udid), sh_quote(&app.to_string_lossy()), sh_quote(bundle_id));
    let hint = sh_quote(&format!("Could not launch the app on {name}. If it is locked, unlock it and run again."));
    format!(
        "trap 'trap - INT; kill -INT $$' INT\n\
         set -e\n\
         {} {} -allowProvisioningUpdates build\n\
         xcrun devicectl device install app --device {udid} {app}\n\
         set +e\n\
         result=$(mktemp)\n\
         status=\n\
         stop() {{\n\
         s=$?; [ -n \"$status\" ] || status=$s\n\
         trap : INT TERM\n\
         launch=$!\n\
         if [ -n \"$launch\" ]; then\n\
         {SETTLE}\
         kill -TERM $launch 2>/dev/null\n\
         while kill -0 $launch 2>/dev/null; do wait $launch; status=$?; done\n\
         wait $launch 2>/dev/null; s=$?; [ $s -eq 127 ] || status=$s\n\
         else status=130; fi\n\
         rm -f \"$result\"\n\
         exit $status\n\
         }}\n\
         trap stop INT TERM\n\
         {env}xcrun devicectl device process launch --console --terminate-existing --json-output \"$result\" --device {udid} {bundle_id} -- \"$@\" &\n\
         wait $!; status=$?\n\
         if ! grep -q '\"outcome\" *: *\"success\"' \"$result\" 2>/dev/null; then printf '%s\\n' {hint} >&2; fi\n\
         rm -f \"$result\"\n\
         exit $status\n",
        xcodebuild(),
        build.join(" "),
        env = launch_env(env),
    )
}

/// Why a run cannot start on `device`, a physical one [`crate::simulator::devices`] listed.
pub(super) fn device_unready(device: &crate::xcode::simulator::IosSimulator) -> Option<String> {
    let name = &device.name;
    match device.state.as_str() {
        crate::xcode::simulator::UNAVAILABLE => Some(format!(
            "{name} is not connected. Connect it with a cable or to this Mac's network, unlock it, and run again."
        )),
        crate::xcode::simulator::DEVELOPER_MODE_OFF => Some(format!(
            "Developer Mode is off on {name}. Turn it on in Settings > Privacy & Security > Developer Mode, restart the device, and run again."
        )),
        _ => None,
    }
}

/// The script a macOS run executes: build, then become the app's executable, so its output
/// reaches the console and a Stop's SIGINT reaches the app. Its arguments follow as `$@`.
pub fn mac_launch_script(build_args: &[String], executable: &Path) -> String {
    let build: Vec<String> = build_args.iter().map(|a| sh_quote(a)).collect();
    format!(
        "set -e\n{} {} build\nexec {} \"$@\"\n",
        xcodebuild(),
        build.join(" "),
        sh_quote(&executable.to_string_lossy())
    )
}

/// The script of a Debug on the Mac: the build alone, after which the debugger launches the product itself.
pub fn mac_build_script(build_args: &[String]) -> String {
    let build: Vec<String> = build_args.iter().map(|a| sh_quote(a)).collect();
    format!("{} {} build\n", xcodebuild(), build.join(" "))
}
