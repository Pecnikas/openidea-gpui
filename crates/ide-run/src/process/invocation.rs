//! The program and arguments a configuration really starts.

use super::{LaunchEnv, StartOptions};
use crate::process::output::OutputFn;
use crate::{OutputChunk, RunConfig};
use ide_core::{IdeError, IdeResult};
use parking_lot::Mutex;
use std::ffi::OsStr;
use std::io::{Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The program and arguments actually executed, plus the echoed command line.
pub(crate) struct Invocation {
    pub program: PathBuf,
    pub args: Vec<String>,
    /// Passed verbatim (Windows `cmd /S /C "…"`: cmd does not parse C runtime quoting).
    pub raw_args: bool,
    /// A command line run by the platform shell (`display` is the line).
    pub shell: bool,
    pub display: String,
}

const SHELL_CHARS: &[char] = &[
    '|', '&', ';', '<', '>', '(', ')', '$', '`', '\\', '"', '\'', '*', '?', '[', ']', '#', '~', '=', '%', '{', '}',
    '\n',
];

fn needs_quoting(s: &str, windows: bool) -> bool {
    s.is_empty()
        || s.contains(char::is_whitespace)
        || s.chars().any(|c| SHELL_CHARS.contains(&c) && !(windows && c == '\\'))
}

pub(super) fn quote_for(s: &str, windows: bool) -> String {
    if !needs_quoting(s, windows) {
        s.to_owned()
    } else if windows {
        format!("\"{}\"", s.replace('"', "\\\""))
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

fn quote(s: &str) -> String {
    quote_for(s, cfg!(windows))
}

pub(crate) fn invocation(config: &RunConfig, cwd: &Path) -> Invocation {
    invocation_in(config, cwd, None, None)
}

/// Whether the command is one line for the shell (`mvn clean package`), not a program to start.
pub(super) fn is_shell_line(config: &RunConfig, cwd: &Path) -> bool {
    let command = config.command.trim();
    let looks_like_shell = command.contains(char::is_whitespace) || command.contains(SHELL_CHARS);
    config.args.is_empty() && looks_like_shell && !cwd.join(command).is_file()
}

/// `search` is the PATH the child will actually have. Program resolution must use it:
/// activation can put a different interpreter's folders first (see [`crate::python_path::activate_conda`]).
pub(super) fn invocation_in(
    config: &RunConfig,
    cwd: &Path,
    search: Option<&OsStr>,
    conda_interpreter: Option<&Path>,
) -> Invocation {
    let windows = cfg!(windows);
    let command = config.command.trim();
    if is_shell_line(config, cwd) {
        return shell_invocation(command, windows, std::env::var("COMSPEC").ok());
    }
    let mut args = config.args.clone();
    let conda_launcher = conda_interpreter.and_then(|python| {
        let lower;
        let name = if windows {
            lower = command.to_ascii_lowercase();
            lower.strip_suffix(".exe").unwrap_or(&lower)
        } else {
            command
        };
        let pytest = matches!(name, "pytest" | "py.test");
        (pytest || matches!(name, "python" | "python3")).then_some((python, pytest))
    });
    let (program, display_command) = if let Some((python, pytest)) = conda_launcher {
        if pytest {
            args.splice(..0, ["-m".into(), "pytest".into()]);
        }
        (python.to_path_buf(), python.to_string_lossy())
    } else {
        (resolve_program_in(command, cwd, config, windows, search), command.into())
    };
    if config.extras.display.is_some() {
        tracing::debug!(command = %display_command, ?args, "the console shows a shorter command line");
    }
    let display = config.extras.display.clone().unwrap_or_else(|| {
        let mut display = quote(&display_command);
        for a in &args {
            display.push(' ');
            display.push_str(&quote(a));
        }
        display
    });
    Invocation { program, args, raw_args: false, shell: false, display }
}

/// "Shorten command line" for a `java` launch too long for the platform (see
/// [`crate::java_cmdline`]): rewrites `inv` and returns the temporary file to delete on exit.
pub(super) fn shorten_java(inv: &mut Invocation, config: &RunConfig, cwd: &Path) -> IdeResult<TempFile> {
    if inv.raw_args || !crate::java::java_cmdline::is_java_launcher(&inv.program) {
        return Ok(TempFile(None));
    }
    let java = if inv.program.components().count() == 1 {
        ide_core::process::find_executable(
            &inv.program.to_string_lossy(),
            &crate::process::wrap::search_path_in(config, cwd),
        )
        .unwrap_or_else(|| inv.program.clone())
    } else {
        inv.program.clone()
    };
    let dir = crate::java::java_cmdline::default_temp_dir()
        .map_err(|e| IdeError::internal(format!("cannot shorten the command line: {e}")))?;
    let requested =
        config.extras.params.get("shortenCommandLine").and_then(|v| crate::java::java_cmdline::Shortening::parse(v));
    let shortened = crate::java::java_cmdline::shorten_as(&java, &inv.args, cwd, cfg!(windows), &dir, requested)
        .map_err(|e| IdeError::internal(format!("cannot shorten the command line: {e}")))?;
    let Some(s) = shortened else { return Ok(TempFile(None)) };
    tracing::debug!(how = s.how.as_str(), file = %s.file.display(), "java command line shortened");
    let mut display = quote(config.command.trim());
    for a in &s.args {
        display.push(' ');
        display.push_str(&quote(a));
    }
    inv.args = s.args;
    inv.display = display;
    Ok(TempFile(Some(s.file)))
}

/// Tells JVM and Python processes to write the encoding the console decodes (see
/// [`ide_core::output_encoding`]); returns the notice line to hide from the output.
pub(super) fn match_console_encoding(
    inv: &mut Invocation,
    env: &mut LaunchEnv,
    config: &RunConfig,
    options: &StartOptions,
) -> Option<String> {
    use ide_core::output_encoding;
    let inherit = !env.clear;
    let inherited = |key: &str| if inherit { std::env::var(key).ok() } else { None };
    let encoding = options.encoding.as_deref().unwrap_or("UTF-8");
    let fix = if inv.shell {
        output_encoding::fix_command_line(&inv.display, &env.vars, inherited, encoding, cfg!(windows))
    } else {
        let program = inv.program.to_string_lossy();
        output_encoding::fix(&program, &inv.args, &env.vars, inherited, encoding, cfg!(windows))
    };
    env.vars.extend(fix.env);
    let mut prepend = fix.java_args;
    if fix.gradle_init_script {
        match crate::java::gradle_jvm::default_dir().and_then(|dir| {
            crate::java::gradle_jvm::write_script(&dir, "file-encoding", output_encoding::GRADLE_FILE_ENCODING_SCRIPT)
        }) {
            Ok(script) => prepend.extend(["--init-script".to_owned(), script.to_string_lossy().into_owned()]),
            Err(e) => tracing::warn!("cannot write the Gradle file.encoding init script: {e}"),
        }
    }
    let changed = fix.args.is_some() || !prepend.is_empty();
    if changed && !inv.raw_args {
        inv.args = fix.args.unwrap_or_else(|| std::mem::take(&mut inv.args));
        inv.args.splice(0..0, prepend);
        let mut display = quote(config.command.trim());
        for a in &inv.args {
            display.push(' ');
            display.push_str(&quote(a));
        }
        inv.display = display;
    }
    fix.notice
}

/// A script without the execute bit as `/bin/sh <script>` (see [`ide_core::process::needs_sh`]).
/// Applied last, so the encoding and Java fixes above still see the script itself.
pub(super) fn sh_for_unexecutable(inv: &mut Invocation) {
    if !inv.shell && ide_core::process::needs_sh(&inv.program) {
        let script = std::mem::replace(&mut inv.program, "/bin/sh".into());
        inv.args.insert(0, script.to_string_lossy().into_owned());
    }
}

/// A launch's pathing jar / argfile, deleted when dropped (the process exited, or never started).
pub(super) struct TempFile(Option<PathBuf>);

impl Drop for TempFile {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            let _ = std::fs::remove_file(f);
        }
    }
}

/// `command` as one line for the platform shell: `/bin/sh -c`, or `cmd /D /S /C "…"`
/// (`/S` strips exactly the outer quotes, so the line's own quoting survives).
pub(super) fn shell_invocation(command: &str, windows: bool, comspec: Option<String>) -> Invocation {
    if windows {
        return Invocation {
            program: comspec.filter(|c| !c.is_empty()).unwrap_or_else(|| "cmd.exe".into()).into(),
            args: vec!["/D".into(), "/S".into(), "/C".into(), format!("\"{command}\"")],
            raw_args: true,
            shell: true,
            display: command.into(),
        };
    }
    Invocation {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), command.into()],
        raw_args: false,
        shell: true,
        display: command.into(),
    }
}

/// The program to spawn: relative paths like `./gradlew` or `.venv/bin/python`
/// against the run directory; a bare name through the configuration's search path
/// (on Windows, first the run directory, also with `PATHEXT`: `kotlinc` → `kotlinc.bat`), so launchers installed
/// outside the app's own `PATH` (`mvn` in a version manager's shims) still start.
#[cfg(test)]
pub(super) fn resolve_program(command: &str, cwd: &Path, config: &RunConfig, windows: bool) -> PathBuf {
    resolve_program_in(command, cwd, config, windows, None)
}

pub(super) fn resolve_program_in(
    command: &str,
    cwd: &Path,
    config: &RunConfig,
    windows: bool,
    search: Option<&OsStr>,
) -> PathBuf {
    let path = Path::new(command);
    if path.is_relative() && path.components().count() > 1 {
        let local = cwd.join(path);
        // A saved `./gradlew` stays portable: on Windows it starts the build's `gradlew.bat`.
        if windows
            && let Some(script) = ["gradlew", "mvnw"]
                .into_iter()
                .find(|name| path.file_name().is_some_and(|f| f == *name))
                .map(|name| local.with_file_name(ide_core::process::wrapper_file(name, true)))
            && script.is_file()
        {
            return script;
        }
        return local;
    }
    if path.components().count() == 1 && path.is_relative() {
        let pathext = std::env::var("PATHEXT").ok();
        let find = |search: &std::ffi::OsStr| {
            ide_core::process::find_executable_in(command, search, windows, pathext.as_deref())
        };
        // An activated search path takes precedence over Windows' working-directory lookup.
        if let Some(found) = search.and_then(find) {
            return found;
        }
        if windows {
            // As cmd.exe does: the run directory first, a name with an extension as is,
            // an extensionless one only through PATHEXT (a POSIX `gradlew` script is not runnable).
            let local = cwd.join(path);
            if path.extension().is_some() && local.is_file() {
                return local;
            }
            if path.extension().is_none()
                && let Some(found) = ide_core::process::executable_names(command, true, pathext.as_deref())
                    .iter()
                    .map(|name| cwd.join(name))
                    .find(|p| p.is_file())
            {
                return found;
            }
        }
        if search.is_none()
            && let Some(found) = find(&crate::process::wrap::search_path_in(config, cwd))
        {
            return found;
        }
    }
    path.to_path_buf()
}

/// "Save console output to file": everything shown in the console is also written to `path`.
pub(super) fn tee_output(path: &Path, on_output: OutputFn) -> IdeResult<OutputFn> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let file = std::fs::File::create(path)
        .map_err(|e| IdeError::invalid(format!("cannot write console output to {}: {e}", path.display())))?;
    let file = Mutex::new(std::io::LineWriter::new(file));
    Ok(Arc::new(move |chunk: OutputChunk| {
        let text = match &chunk {
            OutputChunk::Stdout { text } | OutputChunk::Stderr { text } | OutputChunk::System { text } => text,
        };
        let _ = file.lock().write_all(text.as_bytes());
        on_output(chunk);
    }))
}
