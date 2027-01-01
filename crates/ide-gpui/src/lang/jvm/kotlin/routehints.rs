//! The whole path of a Ktor route behind its line, where the line does not have it: `get("/{id}") {` in
//! `route("/orders")` shows `/orders/{id}`. The paths are those of the project's endpoint list, which follows the saved files.

use crate::edit::editor::DocView;
use gpui_kit::component::input::{InlayHint, RopeExt as _};
use gpui_kit::*;
use ide_lsp::types::InlayKind;

/// How many paths of a function that is mounted more than once are shown.
const SHOWN: usize = 2;

/// Shows `urls`, each with the row of its route, or nothing when the hints are off.
pub fn refresh(view: &mut DocView, urls: Vec<(u32, String)>, cx: &mut Context<DocView>) {
    let on = crate::code::hints::shown(&view.backend.effective().editor, InlayKind::Other);
    let state = view.state.clone();
    let hints = if on && !urls.is_empty() {
        let text = state.read(cx).text().clone();
        let lines = lines_of(&text.to_string());
        let hint = |(row, label): (u32, String)| {
            let offset = text.line_end_offset(row as usize);
            InlayHint { offset, label: format!(" {label}").into(), color: None }
        };
        labels(&lines, urls).into_iter().map(hint).collect()
    } else {
        Vec::new()
    };
    view.hints_mut().set_routes(hints, &state, cx);
}

/// The lines on which the text declares routes now: the list may be older.
fn lines_of(text: &str) -> Vec<(u32, String)> {
    let routes = ide_language::ktor_outline(text);
    let line = |row: u32| text.lines().nth(row as usize).unwrap_or_default().to_owned();
    routes.iter().map(|r| r.selection_range.start.line).map(|row| (row, line(row))).collect()
}

/// What stands behind the lines that don't say the whole path themselves.
fn labels(lines: &[(u32, String)], urls: Vec<(u32, String)>) -> Vec<(u32, String)> {
    let mut rows: Vec<(u32, Vec<String>)> = Vec::new();
    for (row, url) in urls {
        match rows.iter_mut().find(|(r, _)| *r == row) {
            Some((_, known)) if known.contains(&url) => {}
            Some((_, known)) => known.push(url),
            None => rows.push((row, vec![url])),
        }
    }
    let label = |(row, mut urls): (u32, Vec<String>)| {
        let (_, line) = lines.iter().find(|(r, _)| *r == row)?;
        let written = |url: &String| {
            // `staticResources("/assets", …)` answers for everything below its path.
            let url = url.strip_suffix("/{...}").unwrap_or(url);
            let bare = url.trim_start_matches('/');
            line.contains(&format!("\"{url}\"")) || line.contains(&format!("\"{bare}\""))
        };
        if urls.iter().all(written) {
            return None;
        }
        let more = urls.len().saturating_sub(SHOWN);
        urls.truncate(SHOWN);
        let more = if more > 0 { format!(", +{more}") } else { String::new() };
        Some((row, format!("{}{more}", urls.join(", "))))
    };
    rows.into_iter().filter_map(label).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn only_lines_without_the_whole_path_have_a_hint() {
        let text = "import io.ktor.server.http.content.*; import io.ktor.server.routing.*\nfun Route.a() {\n    get(\"/health\") { }\n    get(\"{id}\") { }\n    get { }\n    staticFiles(\"/assets\", dir)\n}";
        let lines = lines_of(text);
        let url = |row: u32, url: &str| (row, url.to_owned());
        let found = labels(
            &lines,
            vec![
                url(2, "/health"),
                url(3, "/orders/{id}"),
                url(3, "/old/{id}"),
                url(3, "/older/{id}"),
                url(4, "/orders"),
                // The list is older than the text: no route is there now.
                url(6, "/gone"),
                url(5, "/assets/{...}"),
            ],
        );
        assert_eq!(found, [url(3, "/orders/{id}, /old/{id}, +1"), url(4, "/orders")]);
    }
}
