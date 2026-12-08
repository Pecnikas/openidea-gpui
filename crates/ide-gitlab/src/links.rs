//! GitLab references in text: `#123` (issue), `!45` (merge request), `group/project#123`,
//! `group/project!45`, and `project#123` (a project of the same namespace).

use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RefKind {
    Issue,
    MergeRequest,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reference {
    /// Byte range of the whole reference in the text.
    pub range: Range<usize>,
    pub kind: RefKind,
    /// The project named before `#` / `!`; none: the repository's own.
    pub project: Option<String>,
    pub iid: u64,
}

fn path_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'/')
}

/// What may stand right before a reference: the start, white space or punctuation that is not
/// part of a URL or a word.
fn boundary(b: Option<u8>) -> bool {
    match b {
        None => true,
        Some(b) => b.is_ascii_whitespace() || b"([{,;\"'*_>".contains(&b),
    }
}

pub fn find_references(text: &str) -> Vec<Reference> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b != b'#' && b != b'!' {
            i += 1;
            continue;
        }
        let digits = bytes[i + 1..].iter().take_while(|d| d.is_ascii_digit()).count();
        let end = i + 1 + digits;
        let ends_word = bytes.get(end).is_none_or(|n| !(n.is_ascii_alphanumeric() || *n == b'_'));
        if digits == 0 || digits > 12 || !ends_word {
            i += 1;
            continue;
        }
        let mut start = i;
        while start > 0 && path_byte(bytes[start - 1]) {
            start -= 1;
        }
        let path = &text[start..i];
        let path_ok = path.is_empty()
            || (!path.starts_with(['/', '.', '-']) && !path.ends_with(['/', '.']) && !path.contains("//"));
        if !path_ok || !boundary(start.checked_sub(1).map(|s| bytes[s])) {
            i = end;
            continue;
        }
        let Ok(iid) = text[i + 1..end].parse::<u64>() else {
            i = end;
            continue;
        };
        out.push(Reference {
            range: start..end,
            kind: if b == b'#' { RefKind::Issue } else { RefKind::MergeRequest },
            project: (!path.is_empty()).then(|| path.to_owned()),
            iid,
        });
        i = end;
    }
    out
}

/// The full path of the project a reference names, seen from `own` (`group/app`).
pub fn reference_project(own: &str, r: &Reference) -> String {
    match &r.project {
        None => own.to_owned(),
        Some(p) if p.contains('/') => p.clone(),
        Some(p) => match own.rsplit_once('/') {
            Some((namespace, _)) => format!("{namespace}/{p}"),
            None => p.clone(),
        },
    }
}

/// The web page of a reference.
pub fn reference_url(server: &str, own: &str, r: &Reference) -> String {
    let project = reference_project(own, r);
    let kind = match r.kind {
        RefKind::Issue => "issues",
        RefKind::MergeRequest => "merge_requests",
    };
    format!("{}/{}/-/{kind}/{}", server.trim_end_matches('/'), project, r.iid)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refs(text: &str) -> Vec<(String, RefKind, Option<String>, u64)> {
        find_references(text)
            .into_iter()
            .map(|r| (text[r.range.clone()].to_owned(), r.kind, r.project, r.iid))
            .collect()
    }

    #[test]
    fn issues_merge_requests_and_other_projects_are_found() {
        use RefKind::*;
        assert_eq!(
            refs("Fix #12, see !45 and group/sub/app#7 (app!3)."),
            vec![
                ("#12".into(), Issue, None, 12),
                ("!45".into(), MergeRequest, None, 45),
                ("group/sub/app#7".into(), Issue, Some("group/sub/app".into()), 7),
                ("app!3".into(), MergeRequest, Some("app".into()), 3),
            ]
        );
    }

    #[test]
    fn urls_words_and_colours_are_not_references() {
        assert!(refs("https://gitlab.com/a/b#12 color #ffaa00 hi!there issue#12a #").is_empty());
        assert!(refs("a&#123; x/#12 ./p#1").is_empty());
        assert_eq!(refs("Closes #3")[0].3, 3);
    }

    #[test]
    fn urls_point_at_the_project_named() {
        let r = |text: &str| find_references(text).remove(0);
        let server = "https://gl.example/";
        assert_eq!(reference_url(server, "team/app", &r("#5")), "https://gl.example/team/app/-/issues/5");
        assert_eq!(reference_url(server, "team/app", &r("!6")), "https://gl.example/team/app/-/merge_requests/6");
        assert_eq!(reference_url(server, "team/app", &r("other/lib#7")), "https://gl.example/other/lib/-/issues/7");
        assert_eq!(reference_url(server, "team/app", &r("lib#8")), "https://gl.example/team/lib/-/issues/8");
    }
}
