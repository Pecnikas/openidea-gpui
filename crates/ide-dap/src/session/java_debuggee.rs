//! The JVMs the IDE starts for adapters that cannot.

use super::{Session, TempFile};
use crate::session::terminal::forward_output;
use ide_core::event::DebugEvent;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// The attach listener must be on the command line before the user's arguments, which may
/// override it; the memory view needs it because the JVM is started by the IDE, not attached to.
/// Not on Windows (`windows`), which the memory view does not support.
pub(super) fn kotlin_jvm_args(user: Vec<String>, windows: bool) -> Vec<String> {
    if windows || !ide_jvm_attach::wants_listener_flag(&user.join(" ")) {
        return user;
    }
    let mut args = Vec::with_capacity(user.len() + 1);
    args.push(ide_jvm_attach::START_LISTENER_FLAG.to_owned());
    args.extend(user);
    args
}

fn json_string_list(args: &Value, key: &str) -> Vec<String> {
    args.get(key)
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default()
}

fn json_args_len(args: &Value, key: &str) -> usize {
    match args.get(key) {
        Some(Value::String(s)) => s.len() + 3,
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(|s| s.len() + 3).sum(),
        _ => 0,
    }
}

/// Shortens `classPaths` for `java-analyzer dap` into a temporary manifest-only pathing jar when
/// the command line would exceed the OS limit (e.g. Windows `CreateProcessW` `os error 206` on
/// JDK 8 Spring Boot projects).
pub(crate) fn shorten_java_analyzer_classpath(s: &Arc<Session>, args: &mut Value) -> ide_core::IdeResult<()> {
    let cwd = args.get("cwd").and_then(Value::as_str).map(PathBuf::from).unwrap_or_else(|| s.spec.cwd.clone());
    if let Some(jar) =
        shorten_java_analyzer_classpath_with(args, &cwd, cfg!(windows), &ide_run::java_cmdline::default_temp_dir()?)?
    {
        s.temp_files.lock().push(TempFile(jar));
    }
    Ok(())
}

pub(super) fn shorten_java_analyzer_classpath_with(
    args: &mut Value,
    cwd: &Path,
    windows: bool,
    temp_dir: &Path,
) -> ide_core::IdeResult<Option<PathBuf>> {
    // The configuration's "Shorten command line": java-analyzer shortens a long line itself
    // (an @argfile on JDK 9+), so only a chosen JAR manifest is made here.
    match args.get("shortenCommandLine").and_then(Value::as_str) {
        Some("none" | "argfile") => return Ok(None),
        Some("jarmanifest") => {
            let class_paths = json_string_list(args, "classPaths");
            if class_paths.is_empty() {
                return Ok(None);
            }
            let jar = ide_run::java_cmdline::pathing_jar(&class_paths, cwd, windows, temp_dir)?;
            args["classPaths"] = json!([jar.to_string_lossy()]);
            return Ok(Some(jar));
        }
        _ => {}
    }
    let java = args.get("javaExec").and_then(Value::as_str).unwrap_or("java");
    let class_paths = json_string_list(args, "classPaths");
    let module_paths = json_string_list(args, "modulePaths");
    let extra_len = json_args_len(args, "vmArgs")
        + json_args_len(args, "args")
        + args.get("mainClass").and_then(Value::as_str).map_or(0, |s| s.len() + 3);
    let Some(jar) = ide_run::java_cmdline::shorten_classpath_to_jar(
        Path::new(java),
        &class_paths,
        &module_paths,
        extra_len,
        cwd,
        windows,
        temp_dir,
    )?
    else {
        return Ok(None);
    };
    args["classPaths"] = json!([jar.to_string_lossy()]);
    Ok(Some(jar))
}

/// Launch with the IDE's resolved runtime and classpath; the adapter only attaches.
pub(crate) async fn start_kotlin_debuggee(s: &Arc<Session>, args: &mut Value) -> ide_core::IdeResult<()> {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let java = args.get("javaExec").and_then(Value::as_str).unwrap_or("java");
    let classpath = std::env::join_paths(json_string_list(args, "classPaths"))
        .map_err(|e| ide_core::IdeError::invalid(e.to_string()))?
        .to_string_lossy()
        .into_owned();
    let mut java_args = kotlin_jvm_args(json_string_list(args, "vmArguments"), cfg!(windows));
    // Let the JVM pick its own port (`:0`) and report it below: pre-picking a free
    // port here races with other processes that may take it before the JVM binds.
    java_args.push("-agentlib:jdwp=transport=dt_socket,server=y,suspend=y,address=127.0.0.1:0".to_owned());
    java_args.push("-cp".to_owned());
    java_args.push(classpath);
    let modules = json_string_list(args, "modulePaths");
    if !modules.is_empty() {
        java_args.push("--module-path".to_owned());
        java_args.push(
            std::env::join_paths(modules)
                .map_err(|e| ide_core::IdeError::invalid(e.to_string()))?
                .to_string_lossy()
                .into_owned(),
        );
    }
    java_args.push(
        args.get("mainClass")
            .and_then(Value::as_str)
            .ok_or_else(|| ide_core::IdeError::invalid("Missing Kotlin main class"))?
            .to_owned(),
    );
    java_args.extend(json_string_list(args, "programArgs"));
    if let Some(shortened) = ide_run::java_cmdline::shorten(
        Path::new(java),
        &java_args,
        &s.spec.cwd,
        cfg!(windows),
        &ide_run::java_cmdline::default_temp_dir()?,
    )? {
        java_args = shortened.args;
        s.temp_files.lock().push(TempFile(shortened.file));
    }
    let mut cmd = tokio::process::Command::new(java);
    cmd.current_dir(&s.spec.cwd);
    ide_core::process::prepare(cmd.as_std_mut());
    cmd.args(&java_args)
        .envs(ide_core::process::shell_env_in(&s.spec.cwd))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(env) = args.get("env").and_then(Value::as_object) {
        for (k, v) in env {
            if let Some(v) = v.as_str() {
                cmd.env(k, v);
            }
        }
    }
    // A root the session spawns itself: its own process group on Unix (`kill(-pgid)` in a
    // forced stop), the session's job on Windows, so a stop reaches what it forks.
    ide_core::process::own_group(cmd.as_std_mut());
    let mut child = cmd.spawn()?;
    if let Some(pid) = child.id() {
        s.jvm_pid.store(i64::from(pid), Ordering::Release);
        #[cfg(windows)]
        if let Some(job) = s.job.lock().as_ref() {
            job.assign_pid(pid);
        }
    }
    if let Some(err) = child.stderr.take() {
        forward_output(s, err, "stderr");
    }
    let mut stdout =
        BufReader::new(child.stdout.take().ok_or_else(|| ide_core::IdeError::internal("Missing JVM stdout"))?);
    // The JVM chose the port (`:0` above) and reports it here; reading it back removes
    // the free-port race window entirely.
    let port = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let mut line = String::new();
            if stdout.read_line(&mut line).await? == 0 {
                return Err(ide_core::IdeError::unavailable("JVM exited before starting its debug listener"));
            }
            if line.contains("Listening for transport dt_socket") {
                return parse_jdwp_port(&line).ok_or_else(|| {
                    ide_core::IdeError::unavailable(format!("JVM reported an unreadable debug port: {}", line.trim()))
                });
            }
            s.emit(DebugEvent::Output { category: "stdout".into(), output: line });
        }
    })
    .await
    .map_err(|_| ide_core::IdeError::unavailable("JVM did not start its debug listener"))??;
    forward_output(s, stdout, "stdout");
    s.debuggees.lock().push(child);
    args["hostName"] = json!("127.0.0.1");
    args["port"] = json!(port);
    args["timeout"] = json!(10000);
    Ok(())
}

/// The port a JVM chose, from `Listening for transport dt_socket at address: <port>`
/// (some JVMs print `host:port` or `[::1]:port`, so take what follows the last colon).
pub(super) fn parse_jdwp_port(line: &str) -> Option<u16> {
    line.rsplit_once("address:")?.1.trim().rsplit(':').next()?.trim().parse().ok()
}
