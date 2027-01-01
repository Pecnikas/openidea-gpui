//! Completion in pip requirements files: the names of the packages the file's interpreter has installed. Nothing is asked
//! of PyPI.

use crate::edit::actions::line_start;
use ide_core::RequestId;
use ide_host::Host;
use ide_host::ops::sdk::{sdk_python_effective, sdk_python_packages};
use ide_lsp::types::{CompletionItem, CompletionKind, CompletionList};
use std::path::Path;

fn in_name(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')
}

/// Where the package name starts that `offset` is at the end of; `None` where a line takes no name.
pub fn name_start(text: &str, offset: usize) -> Option<usize> {
    let before = text.get(..offset)?;
    let line = line_start(before, before.len());
    let above = before[..line].trim_end_matches(['\n', '\r']);
    let comment = above.rsplit('\n').next().is_some_and(|l| l.trim_start().starts_with('#'));
    let name = before[line..].trim_start_matches([' ', '\t']);
    let rest = &text[offset..];
    // A name on its own, or one followed by a version, extras or a marker.
    let ends = rest.chars().next().is_none_or(|c| !in_name(c) && " \t\r\n[<>=!~@;(".contains(c));
    let whole = !name.is_empty() || rest.lines().next().unwrap_or("").trim().is_empty();
    let is_name = name.chars().all(in_name) && !name.starts_with(['-', '.', '_']);
    (is_name && ends && whole && !(above.ends_with('\\') && !comment)).then_some(offset - name.len())
}

/// The installed packages for the name `range` of the requirements file `path` holds.
pub async fn complete(
    host: &Host,
    window: &str,
    path: &Path,
    range: ide_core::Range,
    request: RequestId,
) -> Option<CompletionList> {
    let near = path.parent().map(Path::to_path_buf);
    let python = sdk_python_effective(host, window, near).await.ok()??;
    let packages = sdk_python_packages(host, window, python.to_path_buf(), false, request).await.ok()?;
    let item = |(n, package): (usize, ide_sdk::python::PythonPackage)| CompletionItem {
        label: package.name.clone(),
        label_detail: None,
        label_description: Some(package.version.clone()),
        additional_edits: Vec::new(),
        detail: None,
        kind: Some(CompletionKind::Module),
        documentation: None,
        sort_text: Some(format!("{n:05}")),
        filter_text: None,
        preselect: false,
        deprecated: false,
        insert_text: package.name,
        is_snippet: false,
        replace_range: Some(range),
        replace_range_tab: None,
        commit_characters: Vec::new(),
        command: None,
        data: None,
        server: ide_core::ServerId(0),
        distance: None,
    };
    let items = packages.into_iter().enumerate().map(item).collect();
    Some(CompletionList { is_incomplete: false, items })
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_package_name_starts_its_line() {
        let start = |marked: &str| {
            let at = marked.find('¦').unwrap();
            name_start(&marked.replacen('¦', "", 1), at).map(|start| at - start)
        };
        for (marked, typed) in [
            ("¦", Some(0)),
            ("dja¦", Some(3)),
            ("a\n  typing_ex¦>=4", Some(9)),
            ("req¦[socks]", Some(3)),
            ("# a \\\nreq¦", Some(3)),
            ("numpy \\\n    ha¦", None),
            ("django==4¦", None),
            ("-r ba¦", None),
            ("# dj¦", None),
            ("dj¦ango", None),
            ("¦ django", None),
            ("./lo¦", None),
        ] {
            assert_eq!(start(marked), typed, "{marked}");
        }
    }
}
