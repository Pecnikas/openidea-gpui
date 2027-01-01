//! What the fuzz targets in `fuzz/` run, one function for each; the test replays their saved inputs.

use crate::{dockerignore, engine};

/// The first byte says whether the container has a terminal, and how much arrives at a time.
pub fn docker_http(data: &[u8]) {
    let Some((how, data)) = data.split_first() else { return };
    engine::fuzz(data, how & 1 != 0, usize::from(how >> 1) + 1);
}

/// The pattern file, a zero byte, then a path.
pub fn dockerignore(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    let (text, path) = text.split_once('\0').unwrap_or((&text, "a/b.txt"));
    let ignore = dockerignore::parse(text);
    for rule in &ignore.rules {
        assert!(text.get(rule.at.clone()).is_some());
        rule.matches(path);
    }
    for problem in dockerignore::check(text, None) {
        assert!(text.get(problem.at.clone()).is_some());
    }
}

#[cfg(test)]
#[path = "../../../fuzz/replay.rs"]
mod replay;

#[test]
fn saved_inputs_are_read() {
    replay::replay(&[("docker_http", docker_http), ("dockerignore", dockerignore)]);
}
