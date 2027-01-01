//! Telling the build's output from the app's.

use super::{Built, chunk};
use std::path::Path;

/// Error lines of a failed build shown on the console; the rest stay in the build log.
const MAX_CONSOLE_ERRORS: usize = 100;

/// Splits a `kind = "xcode"` run's output the way Xcode does: everything `xcodebuild` prints up
/// to its `** BUILD SUCCEEDED **` / `** BUILD FAILED **` line goes to the build log, the rest is
/// the app's console. A failed build puts its error lines (or, without any, the log's last lines)
/// on the console. The app's console loses `simctl`'s `<bundle id>: <pid>` lines, except the
/// first one while a debugger waits for it ([`WAIT_FOR_DEBUGGER_PARAM`]), and the Objective-C
/// runtime's `Class … is implemented in both` warnings.
pub struct RunOutputSplit {
    building: bool,
    wait_for_debugger: bool,
    announced: bool,
    log_path: String,
    /// Unfinished lines of stdout and stderr: a build line, or the start of an app line that
    /// may still turn out to be noise.
    partial: [String; 2],
    /// The app line being written on stdout / stderr was already passed on.
    passing: [bool; 2],
    errors: Vec<String>,
    tail: std::collections::VecDeque<String>,
    /// The build failed: what `xcodebuild` prints after its result line (the failed commands)
    /// goes to both, and the console names the log at the end.
    failed: bool,
    /// The process has printed something: a system line starting a new line after that is
    /// its exit (`Process finished with exit code …`), the one place [`Self::finish`] runs.
    printed: bool,
}

/// What a chunk of a run's output became: text for the build log and chunks for the console.
#[derive(Debug, Default, PartialEq)]
pub struct SplitOutput {
    pub log: String,
    pub console: Vec<crate::OutputChunk>,
}

impl RunOutputSplit {
    /// `log_path` is where the caller writes [`SplitOutput::log`]; the console links it (a
    /// `:1` makes the console's file links take it).
    pub fn new(log_path: &Path, wait_for_debugger: bool) -> Self {
        RunOutputSplit {
            building: true,
            wait_for_debugger,
            announced: false,
            log_path: log_path.to_string_lossy().into_owned(),
            partial: Default::default(),
            passing: [false; 2],
            errors: Vec::new(),
            tail: Default::default(),
            failed: false,
            printed: false,
        }
    }

    pub fn feed(&mut self, chunk: crate::OutputChunk) -> SplitOutput {
        let mut out = SplitOutput::default();
        let (i, text) = match chunk {
            crate::OutputChunk::Stdout { text } => (0, text),
            crate::OutputChunk::Stderr { text } => (1, text),
            crate::OutputChunk::System { text } => {
                // Other system lines (a note, a stop command) can come while it still builds.
                if self.printed && text.starts_with('\n') {
                    out = self.finish();
                }
                out.console.push(crate::OutputChunk::System { text });
                return out;
            }
        };
        self.printed = true;
        let mut rest = text.as_str();
        while self.building && !rest.is_empty() {
            let end = rest.find('\n').map_or(rest.len(), |e| e + 1);
            self.partial[i].push_str(&rest[..end]);
            rest = &rest[end..];
            if self.partial[i].ends_with('\n') {
                let line = std::mem::take(&mut self.partial[i]);
                self.build_line(line, &mut out);
            }
        }
        if self.failed {
            out.log.push_str(rest);
        }
        for piece in rest.split_inclusive('\n') {
            self.app_text(i, piece, &mut out.console);
        }
        out
    }

    /// Whether the output is still the build's.
    pub fn building(&self) -> bool {
        self.building
    }

    /// The end of the run, called by [`Self::feed`] on the process's exit line: a build that never finished (`xcodebuild` failed before its result
    /// line) shows its errors, an unfinished app line is passed on.
    pub(super) fn finish(&mut self) -> SplitOutput {
        let mut out = SplitOutput::default();
        if self.building {
            for i in 0..2 {
                let line = std::mem::take(&mut self.partial[i]);
                if !line.is_empty() {
                    self.build_line(line + "\n", &mut out);
                }
            }
            if self.building {
                self.build_finished(Built::Failed, None, &mut out);
            }
        }
        for i in 0..2 {
            let text = std::mem::take(&mut self.partial[i]);
            if self.failed {
                out.log.push_str(&text);
            }
            if !text.is_empty() && !self.noise(text.trim_end()) {
                out.console.push(chunk(i, text));
            }
        }
        if std::mem::take(&mut self.failed) {
            out.console.push(self.log_line());
        }
        out
    }

    fn log_line(&self) -> crate::OutputChunk {
        crate::OutputChunk::Stdout { text: format!("Build log: {}:1\n", self.log_path) }
    }

    fn build_line(&mut self, line: String, out: &mut SplitOutput) {
        let trimmed = line.trim_end();
        let result = match trimmed {
            "** BUILD SUCCEEDED **" => Some(Built::Succeeded),
            "** BUILD FAILED **" => Some(Built::Failed),
            "** BUILD INTERRUPTED **" => Some(Built::Stopped),
            _ => None,
        };
        if trimmed.contains(": error:") || trimmed.starts_with("error:") {
            self.errors.push(line.clone());
        }
        if self.tail.len() == 20 {
            self.tail.pop_front();
        }
        self.tail.push_back(line.clone());
        out.log.push_str(&line);
        if let Some(built) = result {
            self.build_finished(built, Some(line), out);
        }
    }

    fn build_finished(&mut self, built: Built, result: Option<String>, out: &mut SplitOutput) {
        self.building = false;
        // A half line of the other stream belongs to the build.
        for partial in &mut self.partial {
            out.log.push_str(&std::mem::take(partial));
        }
        if built != Built::Failed {
            let text = if built == Built::Succeeded { "Build succeeded\n" } else { "Build stopped\n" };
            out.console.push(crate::OutputChunk::System { text: text.into() });
        } else {
            out.console.push(crate::OutputChunk::System { text: "Build failed\n".into() });
            let lines: Vec<String> =
                if self.errors.is_empty() { self.tail.drain(..).collect() } else { std::mem::take(&mut self.errors) };
            let more = lines.len().saturating_sub(MAX_CONSOLE_ERRORS);
            let mut text: String = lines.into_iter().take(MAX_CONSOLE_ERRORS).collect();
            if more > 0 {
                text.push_str(&format!("… {more} more errors in the build log\n"));
            }
            text.extend(result);
            if !text.is_empty() {
                out.console.push(crate::OutputChunk::Stderr { text });
            }
            self.failed = true;
            return;
        }
        out.console.push(self.log_line());
    }

    fn app_text(&mut self, i: usize, piece: &str, console: &mut Vec<crate::OutputChunk>) {
        let ends = piece.ends_with('\n');
        if self.passing[i] {
            self.passing[i] = !ends;
            console.push(chunk(i, piece.to_owned()));
            return;
        }
        self.partial[i].push_str(piece);
        let line = &self.partial[i];
        if ends {
            let line = std::mem::take(&mut self.partial[i]);
            if !self.noise(line.trim_end()) {
                console.push(chunk(i, line));
            }
        } else if !may_be_noise(line) {
            self.passing[i] = true;
            console.push(chunk(i, std::mem::take(&mut self.partial[i])));
        }
    }

    /// Whether the app console leaves out `line`.
    fn noise(&mut self, line: &str) -> bool {
        if line.starts_with("objc[") && line.contains(" is implemented in both ") {
            return true;
        }
        if !is_launch_announce(line) {
            return false;
        }
        let keep = self.wait_for_debugger && !self.announced;
        self.announced = true;
        !keep
    }
}

/// `simctl launch`'s `<bundle id>: <pid>`.
pub(super) fn is_launch_announce(line: &str) -> bool {
    let Some((id, pid)) = line.split_once(": ") else { return false };
    id.contains('.')
        && id.split('.').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        && !pid.is_empty()
        && pid.chars().all(|c| c.is_ascii_digit())
}

/// Whether the unfinished `line` could still become a line [`RunOutputSplit::noise`] drops, so
/// it waits for the rest.
pub(super) fn may_be_noise(line: &str) -> bool {
    if line.starts_with("objc[") || "objc[".starts_with(line) {
        return true;
    }
    let (id, pid) = line.split_once(':').unwrap_or((line, ""));
    let pid = pid.strip_prefix(' ').unwrap_or(pid);
    id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
        && (pid.is_empty() || pid.chars().all(|c| c.is_ascii_digit()))
        && (!line.contains(':') || line.ends_with(':') || line.contains(": "))
}
