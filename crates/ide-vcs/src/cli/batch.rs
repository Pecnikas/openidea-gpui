//! Long lists of paths within the limits of a command line.

use super::{Output, command_line_limit, run_env};
use ide_core::IdeResult;
use std::path::Path;

/// Slack for the program path and the `-c` options [`command`] adds.
const COMMAND_LINE_SLACK: usize = 512;

/// Budget for `base` (two quotes and one separator per argument) plus [`COMMAND_LINE_SLACK`].
pub(crate) fn base_command_line_len(base: &[&str]) -> usize {
    base.iter().map(|a| a.len() + 3).sum::<usize>() + COMMAND_LINE_SLACK
}

/// Splits `paths` into runs whose length (`base_len` plus each path, two quotes, and a separator)
/// stays within `limit`. A path that alone exceeds the remaining room still gets a batch
/// of its own, so every call makes progress; an empty list yields no batches.
pub(crate) fn batch_paths(base_len: usize, paths: &[String], limit: usize) -> Vec<&[String]> {
    let mut batches = Vec::new();
    let mut start = 0;
    while start < paths.len() {
        let mut len = base_len;
        let mut end = start;
        while end < paths.len() {
            // Windows quotes arguments containing spaces or tabs; reserve both quotes on every platform.
            let next = len + paths[end].len() + 3;
            if next > limit && end > start {
                break;
            }
            len = next;
            end += 1;
        }
        batches.push(&paths[start..end]);
        start = end;
    }
    batches
}

/// [`run`] with a list of paths appended after `--`, split into as many invocations as
/// the platform's command-line limit needs (a large rollback would otherwise fail with
/// `os error 206` on Windows). `args` must already carry `--literal-pathspecs` and
/// end with `--`; the output joins every batch's, and the first error stops the rest.
pub(crate) fn run_paths_env(
    root: &Path,
    args: &[&str],
    paths: &[String],
    stdin: Option<&[u8]>,
    env: &[(&str, &std::ffi::OsStr)],
) -> IdeResult<Output> {
    let mut out = Output { stdout: Vec::new(), stderr: Vec::new(), code: Some(0) };
    if paths.is_empty() {
        return Ok(out);
    }
    let base_len = base_command_line_len(args);
    for batch in batch_paths(base_len, paths, command_line_limit()) {
        let mut full: Vec<&str> = args.to_vec();
        full.extend(batch.iter().map(String::as_str));
        let batch = run_env(root, &full, stdin, env)?;
        out.stdout.extend(batch.stdout);
        out.stderr.extend(batch.stderr);
        out.code = batch.code;
    }
    Ok(out)
}

/// [`run_paths_env`] without extra environment variables.
pub(crate) fn run_paths(root: &Path, args: &[&str], paths: &[String]) -> IdeResult<Output> {
    run_paths_env(root, args, paths, None, &[])
}

/// `arg` in double quotes (the Windows command-line rules) when Cygwin would glob it unquoted.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn quoted_against_globbing(arg: &str) -> Option<String> {
    // The characters that make Cygwin's `globify` rewrite a word.
    if !arg.starts_with('~') && !arg.contains(['?', '*', '[', '"', '\'', '(', ')', '{', '}']) {
        return None;
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                backslashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', backslashes));
                backslashes = 0;
            }
        }
        if c != '\\' {
            out.push(c);
        }
    }
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    Some(out)
}
