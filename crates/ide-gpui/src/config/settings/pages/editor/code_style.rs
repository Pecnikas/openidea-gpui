//! Editor › Code Style (General, Formatter and the per-language Tabs and Indents; web: `pages/editor/codeStyle.tsx`).

use crate::config::settings::{Opt, PageSpec, Section, groups};

/// Languages with a Code Style page of their own: id, name.
const LANGUAGES: &[(&str, &str)] = &[
    ("c", "C"),
    ("cpp", "C++"),
    ("go", "Go"),
    ("java", "Java"),
    ("javascript", "JavaScript"),
    ("kotlin", "Kotlin"),
    ("python", "Python"),
    ("rust", "Rust"),
    ("sql", "SQL"),
    ("typescript", "TypeScript"),
];

const SQL: &str = "editor.codeStyle.languages.sql.";

/// What the formatter does for a SQL option without a value.
const SQL_UNSET: &[(&str, &str)] = &[
    ("keywordCase", "upper"),
    ("identifierCase", "keep"),
    ("subqueryIndentation", "align"),
    ("cteIndentation", "align"),
    ("closingParenthesis", "auto"),
    ("joinIndentation", "indent"),
    ("selectColumnsWrapping", "always"),
    ("blankLinesAroundUnion", "remove"),
];

/// The value an option shows while the settings have none for it.
pub(in crate::config::settings) fn unset(key: &str) -> serde_json::Value {
    let Some(field) = key.strip_prefix(SQL) else { return serde_json::Value::Null };
    if field == "alignColumns" {
        return true.into();
    }
    SQL_UNSET.iter().find(|(name, _)| *name == field).map_or(serde_json::Value::Null, |(_, v)| (*v).into())
}

const JAVA_WRAP: &str = "Where Reformat Code wraps Java, and the editor's right margin. 0 uses the General value, which java-analyzer ignores; a width in .editorconfig comes first there.";

/// The sections Code Style › SQL has besides Tabs and Indents.
fn sql(page: PageSpec) -> PageSpec {
    let key = |field: &str| format!("{SQL}{field}");
    let case = &[("upper", "To upper"), ("lower", "To lower"), ("keep", "Do not change")];
    let indentation = &[("align", "Align after opening parenthesis"), ("indent", "Indent")];
    page.keywords(&["code style", "indent", "tabs and indents", "sql", "query", "formatter"])
        .section(Section::new(
            "Queries",
            vec![
                Opt::select(key("subqueryIndentation"), "Subquery indentation", indentation),
                Opt::select(key("cteIndentation"), "CTE indentation", indentation),
                Opt::select(
                    key("closingParenthesis"),
                    "Closing parenthesis",
                    &[("auto", "Automatic"), ("parent", "Align with parent")],
                ),
                Opt::select(
                    key("joinIndentation"),
                    "JOIN indentation",
                    &[("indent", "Indented"), ("from", "Same as FROM")],
                ),
            ],
        ))
        .section(Section::new(
            "Wrapping",
            vec![
                Opt::toggle(key("keepExistingLineBreaks"), "Keep existing line breaks"),
                Opt::select(
                    key("selectColumnsWrapping"),
                    "SELECT columns wrapping",
                    &[("always", "One column per line"), ("ifLong", "Wrap if long")],
                ),
                Opt::select(
                    key("blankLinesAroundUnion"),
                    "Blank lines around UNION",
                    &[("remove", "Remove"), ("preserve", "Preserve")],
                ),
                Opt::toggle(key("wrapColumns"), "Wrap columns"),
                Opt::toggle(key("wrapValues"), "Wrap VALUES"),
                Opt::toggle(key("alignColumns"), "Align columns"),
            ],
        ))
        .section(Section::new(
            "Case",
            vec![
                Opt::select(key("keywordCase"), "Keywords", case),
                Opt::select(key("identifierCase"), "Identifiers", case)
                    .hint("Unquoted table, column and alias names; ClickHouse names keep their case."),
            ],
        ))
}

pub(in crate::config::settings::pages) fn pages() -> Vec<PageSpec> {
    let mut pages = vec![
        PageSpec::new("editor.codeStyle", groups::EDITOR, "Code Style")
            .order(30)
            .keywords(&["indent", "tab size", "line separator", "hard wrap", "formatter", "editorconfig"])
            .project_scope()
            .section(Section::new(
                "General",
                vec![
                    Opt::select(
                        "editor.codeStyle.lineSeparator",
                        "Line separator",
                        &[
                            ("system", "System-dependent"),
                            ("lf", "Unix and macOS (\\n)"),
                            ("crlf", "Windows (\\r\\n)"),
                            ("cr", "Classic Mac OS (\\r)"),
                        ],
                    ),
                    Opt::int("editor.codeStyle.hardWrapAt", "Hard wrap at", 1, 1000),
                    Opt::int("editor.tabSize", "Tab size", 1, 16),
                    Opt::toggle("editor.insertSpaces", "Use spaces for indents"),
                    Opt::toggle("editor.codeStyle.detectIndents", "Detect and use existing file indents for editing"),
                    Opt::toggle("editor.codeStyle.editorconfig", "Enable EditorConfig support"),
                ],
            ))
            .section(Section::new(
                "Formatter",
                vec![
                    Opt::list("editor.codeStyle.doNotFormat", "Do not format")
                        .hint("Comma-separated globs Reformat Code skips, e.g. *.min.js, generated/**"),
                    Opt::toggle(
                        "editor.codeStyle.formatterTagsEnabled",
                        "Turn formatter on/off with markers in code comments",
                    ),
                    Opt::text("editor.codeStyle.formatterOffTag", "Formatter off"),
                    Opt::text("editor.codeStyle.formatterOnTag", "Formatter on"),
                    Opt::toggle("editor.codeStyle.formatterTagsRegexp", "Markers are regular expressions"),
                ],
            )),
        super::inspections::page(),
    ];
    for (i, (id, name)) in LANGUAGES.iter().enumerate() {
        let key = |field: &str| format!("editor.codeStyle.languages.{id}.{field}");
        let mut indents = vec![
            Opt::int(key("tabSize"), "Tab size", 0, 16),
            Opt::int(key("indent"), "Indent", 0, 16),
            Opt::int(key("hardWrapAt"), "Hard wrap at", 0, 1000),
        ];
        if *id == "java" {
            indents[2] = Opt::int(key("hardWrapAt"), "Hard wrap at", 0, 1000).hint(JAVA_WRAP);
        }
        if *id == "java" {
            indents.push(Opt::select(
                key("formatter"),
                "Formatter",
                &[("", "Language server default"), ("intellij", "IntelliJ IDEA"), ("custom", "Eclipse XML file")],
            ));
            indents.push(Opt::text(key("formatterPath"), "Eclipse formatter file"));
        }
        let page = PageSpec::new(format!("editor.codeStyle.{id}"), groups::EDITOR, format!("Code Style › {name}"))
            .order(31 + i as i32)
            .keywords(&["code style", "indent", "tabs and indents"])
            .project_scope()
            .section(Section::new(
                "Tabs and Indents",
                indents
                    .into_iter()
                    .map(|o| if o.hint_text().is_some() { o } else { o.hint("0 uses the General value.") })
                    .collect(),
            ));
        pages.push(if *id == "sql" { sql(page) } else { page });
    }
    pages
}
