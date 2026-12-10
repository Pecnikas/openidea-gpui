//! llvm-cov JSON exports (`llvm-cov export`), as SwiftPM writes them after
//! `swift test --enable-code-coverage` (`swift test --show-codecov-path` names the file):
//!
//! ```text
//! {"type": "llvm.coverage.json.export", "data": [{"files": [{"filename": "/p/Sources/A/a.swift",
//!   "segments": [[line, col, count, hasCount, isRegionEntry, isGapRegion], …],
//!   "branches": [[line, col, endLine, endCol, trueCount, falseCount, …], …]}]}]}
//! ```
//!
//! Line counts follow llvm-cov's own (`LineCoverageStats`), so they match `llvm-cov report`.

use crate::Accumulator;
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
struct Export {
    #[serde(default)]
    data: Vec<Data>,
}

#[derive(Deserialize)]
struct Data {
    #[serde(default)]
    files: Vec<File>,
}

#[derive(Deserialize)]
struct File {
    filename: String,
    #[serde(default)]
    segments: Vec<Segment>,
    #[serde(default)]
    branches: Vec<Vec<serde_json::Value>>,
}

#[derive(Deserialize)]
struct Segment(u32, u32, u64, bool, bool, #[serde(default)] bool);

impl Segment {
    fn starts_region(&self) -> bool {
        self.3 && self.4 && !self.5
    }
}

/// The count of each mapped line (1-based) of a file, from its segments.
fn line_counts(segments: &[Segment]) -> Vec<(u32, u64)> {
    let mut out = Vec::new();
    let (Some(first), Some(last)) = (segments.first(), segments.last()) else { return out };
    let mut wrapped: Option<&Segment> = None;
    let mut at = 0;
    for line in first.0..=last.0 {
        let start = at;
        while at < segments.len() && segments[at].0 == line {
            at += 1;
        }
        let here = &segments[start..at];
        let entries = here.iter().filter(|s| s.starts_region()).count();
        let skipped = here.first().is_some_and(|s| !s.3 && s.4);
        let mapped = !skipped && (wrapped.is_some_and(|w| w.3) || entries > 0);
        if mapped {
            let carried = wrapped.map_or(0, |w| w.2);
            let count = here.iter().filter(|s| s.starts_region()).map(|s| s.2).fold(carried, u64::max);
            out.push((line, count));
        }
        if let Some(end) = here.last() {
            wrapped = Some(end);
        }
    }
    out
}

/// The highest line a segment may name: past it, the report is malformed.
const MAX_LINE: u32 = 10_000_000;
/// How many lines all of a report's segment spans may cover together.
const MAX_SPANNED: u64 = 50_000_000;

/// Parses `text`, keeping the files `keep` maps to a path of the project.
pub(crate) fn parse(text: &str, keep: impl Fn(&Path) -> Option<PathBuf>) -> Result<Accumulator, serde_json::Error> {
    let export: Export = serde_json::from_str(text)?;
    let files: Vec<(PathBuf, File)> = export
        .data
        .into_iter()
        .flat_map(|d| d.files)
        .filter_map(|f| Some((keep(Path::new(&f.filename))?, f)))
        .collect();
    // Checked before any line is expanded: a malformed report must not allocate a hit per line it names.
    let mut spanned = 0u64;
    for (_, file) in &files {
        if file.segments.iter().any(|s| s.0 == 0 || s.0 > MAX_LINE) {
            return Err(serde::de::Error::custom(format!("{}: a segment's line is out of range", file.filename)));
        }
        let lines = file.segments.iter().map(|s| s.0);
        if let (Some(first), Some(last)) = (lines.clone().min(), lines.max()) {
            spanned += u64::from(last - first) + 1;
        }
    }
    if spanned > MAX_SPANNED {
        return Err(serde::de::Error::custom("the report's segments span too many lines"));
    }
    let mut acc = Accumulator::default();
    for (path, mut file) in files {
        acc.file(&path);
        file.segments.sort_by_key(|s| (s.0, s.1));
        for (line, count) in line_counts(&file.segments) {
            acc.line(&path, line - 1, count);
        }
        for branch in &file.branches {
            let num = |i: usize| branch.get(i).and_then(serde_json::Value::as_u64);
            let (Some(line), Some(col), Some(taken), Some(not_taken)) = (num(0), num(1), num(4), num(5)) else {
                continue;
            };
            let Some(line) = u32::try_from(line).ok().filter(|l| *l > 0) else { continue };
            acc.has_branches = true;
            acc.branch(&path, line - 1, format!("{col}:true"), taken > 0);
            acc.branch(&path, line - 1, format!("{col}:false"), not_taken > 0);
        }
    }
    Ok(acc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_follow_llvm_covs_line_stats() {
        // func f() {        <- 1: region entry, count 3
        //   if x {          <- 2: inside, a nested region entry with count 1
        //     y()           <- 3: wrapped by the nested region
        //   }               <- 4: the nested region ends, the outer resumes (gap)
        // }                 <- 5: the function's end
        // #if false … #endif  <- 7: a skipped region, not mapped
        let segments = vec![
            Segment(1, 10, 3, true, true, false),
            Segment(2, 8, 1, true, true, false),
            Segment(4, 4, 3, true, false, true),
            Segment(5, 2, 0, false, false, false),
            Segment(7, 1, 0, false, true, false),
            Segment(7, 20, 0, false, false, false),
        ];
        assert_eq!(line_counts(&segments), [(1, 3), (2, 3), (3, 1), (4, 1), (5, 3)]);
    }

    #[test]
    fn keeps_the_projects_files_with_their_lines_and_branches() {
        let text = r#"{"type": "llvm.coverage.json.export", "version": "2.0.1", "data": [{"files": [
            {"filename": "/p/Sources/A/a.swift",
             "segments": [[2, 43, 2, true, true, false], [4, 2, 0, false, false, false]],
             "branches": [[3, 5, 3, 9, 2, 0, 0, 0, 4]]},
            {"filename": "/p/.build/debug/runner.swift", "segments": [[1, 1, 1, true, true, false]]}
        ]}]}"#;
        let keep = |p: &Path| (!p.starts_with("/p/.build")).then(|| p.to_path_buf());
        let suite = parse(text, keep).unwrap().finish("swift test");
        assert!(suite.has_branches);
        assert_eq!(suite.files.len(), 1);
        let a = &suite.files[0];
        assert_eq!(a.path.as_ref() as &Path, Path::new("/p/Sources/A/a.swift"));
        let lines: Vec<(u32, u32)> = a.lines.iter().map(|l| (l.line, l.hits)).collect();
        assert_eq!(lines, [(1, 2), (2, 2), (3, 2)]);
        assert_eq!((a.branches_total, a.branches_covered), (2, 1));
    }

    #[test]
    fn out_of_range_lines_are_rejected_before_they_are_expanded() {
        let report = |segments: &str| {
            format!(r#"{{"data": [{{"files": [{{"filename": "/p/a.swift", "segments": {segments}}}]}}]}}"#)
        };
        let keep = |p: &Path| Some(p.to_path_buf());
        let far = report("[[1, 1, 1, true, true, false], [4000000000, 1, 0, false, false, false]]");
        assert!(parse(&far, keep).is_err());
        let zero = report("[[0, 1, 1, true, true, false]]");
        assert!(parse(&zero, keep).is_err());
        let many: Vec<String> = (0..10)
            .map(|i| format!(r#"{{"filename": "/p/{i}.swift", "segments": [[1, 1, 1, true, true, false], [9000000, 1, 0, false, false, false]]}}"#))
            .collect();
        let many = format!(r#"{{"data": [{{"files": [{}]}}]}}"#, many.join(","));
        assert!(parse(&many, keep).is_err(), "a budget for the whole report");
    }
}
