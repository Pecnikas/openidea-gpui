//! Editor › File Types and TODO, Scopes and File Colors, and System Settings' file handling (web:
//! `pages/FileTypes.tsx`, `pages/ScopesBody.tsx`, `pages/FileColors.tsx`, `features/todo/TodoSettingsPage.tsx`). Open documents detect
//! their language again when the file type patterns change (`ide_host::ops::project::set_settings`).

use crate::settings::rows::{Codec, Column, rows, rows_with};
use crate::settings::{Opt, PageSpec, Section, groups};
use serde_json::{Map, Value as Json};

pub const FILE_TYPE_COLUMNS: &[Column] = &[("language", "Language id, e.g. rust"), ("pattern", "Pattern, e.g. *.foo")];

/// `files.fileTypes` (language → its added `patterns`, removed patterns and hashbangs) as one row
/// per added pattern.
pub const FILE_TYPES: Codec = Codec { read: read_file_types, write: write_file_types };

fn read_file_types(value: &Json, _: &[Column]) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    for (language, entry) in value.as_object().into_iter().flatten() {
        for pattern in entry.get("patterns").and_then(Json::as_array).into_iter().flatten() {
            if let Some(pattern) = pattern.as_str() {
                rows.push(vec![language.clone(), pattern.to_owned()]);
            }
        }
    }
    rows
}

fn write_file_types(rows: Vec<Vec<String>>, _: &[Column], current: &Json) -> Json {
    let mut map: Map<String, Json> = current.as_object().cloned().unwrap_or_default();
    for entry in map.values_mut() {
        if let Some(entry) = entry.as_object_mut() {
            entry.insert("patterns".into(), Json::Array(Vec::new()));
        }
    }
    for row in rows {
        let [language, pattern] = [&row[0], &row[1]];
        let entry = map.entry(language.trim().to_owned()).or_insert_with(|| Json::Object(Map::new()));
        if let Some(entry) = entry.as_object_mut()
            && let Some(patterns) = entry.entry("patterns").or_insert_with(|| Json::Array(Vec::new())).as_array_mut()
        {
            patterns.push(Json::String(pattern.trim().to_owned()));
        }
    }
    // A language left with nothing of its own goes away.
    map.retain(|_, entry| {
        entry.as_object().is_some_and(|e| e.values().any(|v| v.as_array().is_none_or(|a| !a.is_empty())))
    });
    Json::Object(map)
}

pub(super) fn pages() -> Vec<PageSpec> {
    vec![
        PageSpec::new("editor.fileTypes", groups::EDITOR, "File Types")
            .order(50)
            .keywords(&["file type", "pattern", "association", "extension", "ignored files"])
            .project_scope()
            .section(Section::new(
                "Recognized File Types",
                vec![rows_with(
                    "File name patterns",
                    "files.fileTypes",
                    FILE_TYPE_COLUMNS,
                    &["recognized file types", "register pattern"],
                    FILE_TYPES,
                )],
            ))
            .section(Section::new(
                "Ignored Files and Folders",
                vec![
                    Opt::list("files.ignoredNames", "Ignore files and folders")
                        .hint("Comma-separated name patterns hidden everywhere, e.g. *.pyc, .DS_Store"),
                    Opt::list("files.associatedApplications", "Open in associated applications")
                        .hint("Comma-separated patterns opened with the system application, e.g. *.pdf"),
                ],
            )),
        PageSpec::new("appearance.scopes", groups::APPEARANCE, "Scopes")
            .order(20)
            .keywords(&["named scope", "file set"])
            .project_scope()
            .section(Section::plain(vec![rows(
                "Scopes",
                "scopes",
                &[("name", "Name"), ("pattern", "Pattern, e.g. file:src//*.ts && !file:*.test.ts")],
                &["scope pattern"],
            )])),
        PageSpec::new("appearance.fileColors", groups::APPEARANCE, "File Colors")
            .order(30)
            .keywords(&["colour", "tab color", "project view color"])
            .project_scope()
            .section(Section::plain(vec![
                Opt::toggle("fileColors.enabled", "Enable file colors"),
                Opt::toggle("fileColors.editorTabs", "Use in editor tabs"),
                Opt::toggle("fileColors.projectView", "Use in project view"),
                rows(
                    "Colors",
                    "fileColors.colors",
                    &[
                        ("scope", "Scope: Tests, Production, Non-Project Files or a scope name"),
                        ("color", "Color: blue, green, orange, rose, violet, yellow, gray or #rrggbb"),
                    ],
                    &["scope color"],
                ),
            ])),
        PageSpec::new("editor.todo", groups::EDITOR, "TODO")
            .order(70)
            .keywords(&["todo", "fixme", "todo pattern", "todo icon"])
            .section(Section::plain(vec![rows(
                "Patterns",
                "todo.patterns",
                &[("pattern", "Regular expression, e.g. \\bNOTE\\b"), ("icon", "Icon: todo, error, warning or info")],
                &["todo patterns", "regex"],
            )])),
        PageSpec::new("general.files", groups::APPEARANCE, "System Settings › Files")
            .order(11)
            .keywords(&["save", "autosave", "trailing whitespace", "final newline", "synchronize"])
            .section(Section::plain(vec![
                Opt::toggle("files.autoSave", "Save files when switching to a different application or tab"),
                Opt::toggle("files.syncOnFocus", "Synchronize external changes when the IDE gains focus"),
                Opt::toggle("files.trimTrailingWhitespace", "Strip trailing spaces on save"),
                Opt::toggle("files.ensureFinalNewline", "Ensure every saved file ends with a line break"),
            ])),
    ]
}
