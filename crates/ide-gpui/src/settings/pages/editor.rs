//! Editor › General, Code Completion, Font, Inlay Hints and Natural Languages › Spelling
//! (web: `pages/editor/general.tsx`, `font.tsx`, `InlayHintsPanel.tsx`, `spelling.tsx`).

use crate::settings::{Opt, PageSpec, Section, groups};
use gpui_kit::App;

pub(super) fn pages(cx: &App) -> Vec<PageSpec> {
    let font = crate::backend::Backend::settings(cx).map(|s| s.editor.font_family).unwrap_or_default();
    let fonts = super::font_families(cx, &[crate::theme::CODE_FONT, &font]);
    vec![
        PageSpec::new("editor.general", groups::EDITOR, "General")
            .order(0)
            .keywords(&["editor"])
            .section(Section::new(
                "Soft Wraps",
                vec![
                    Opt::toggle("editor.softWrap", "Soft-wrap files"),
                    Opt::text("editor.general.softWrapFiles", "Soft-wrap these files")
                        .hint("Semicolon-separated patterns, e.g. *.md; *.txt; empty wraps every file."),
                    Opt::toggle("editor.general.softWrapIndent", "Indent wrapped lines like the first line"),
                ],
            ))
            .section(Section::new("Appearance", vec![Opt::toggle("editor.showWhitespace", "Show whitespaces")]))
            .section(Section::new(
                "Smart Keys",
                vec![
                    Opt::toggle("editor.smartKeys.smartHome", "Home moves caret to first non-whitespace character"),
                    Opt::toggle(
                        "editor.smartKeys.copyLineWhenNoSelection",
                        "Copy or cut the whole line when nothing is selected",
                    ),
                    Opt::toggle("editor.smartKeys.selectCopiedLine", "Select the line copied without a selection"),
                ],
            )),
        PageSpec::new("editor.completion", groups::EDITOR, "Code Completion")
            .order(5)
            .keywords(&["autocomplete", "parameter info", "documentation popup"])
            .section(Section::new(
                "Code Completion",
                vec![
                    Opt::toggle("editor.completion.insertParentheses", "Insert parentheses for functions"),
                    Opt::toggle("editor.completion.showDocumentation", "Show the documentation popup"),
                    Opt::int("editor.completion.documentationDelay", "Documentation popup delay (ms)", 0, 5000),
                    Opt::select(
                        "editor.autoImport.importsOnPaste",
                        "Insert imports on paste",
                        &[("ask", "Ask"), ("always", "All"), ("never", "None")],
                    ),
                ],
            ))
            .section(Section::new(
                "Parameter Info",
                vec![
                    Opt::toggle("editor.completion.parameterInfo", "Show the parameter info popup automatically"),
                    Opt::int("editor.completion.parameterInfoDelay", "Show parameter info popup in (ms)", 0, 5000),
                ],
            )),
        PageSpec::new("editor.font", groups::EDITOR, "Font")
            .order(10)
            .keywords(&["editor font", "typeface", "ligatures", "size"])
            .section(Section::plain(vec![
                Opt::select_owned("editor.fontFamily", "Font", fonts),
                Opt::float(
                    "editor.fontSize",
                    "Size",
                    f64::from(*crate::theme::CODE_FONT_SIZES.start()),
                    f64::from(*crate::theme::CODE_FONT_SIZES.end()),
                    1.,
                ),
                Opt::toggle("editor.ligatures", "Enable ligatures"),
            ])),
        PageSpec::new("editor.inlayHints", groups::EDITOR, "Inlay Hints")
            .order(20)
            .keywords(&["inlay", "hints", "parameter names", "type hints"])
            .section(Section::plain(vec![
                Opt::toggle("editor.inlayHints", "Show inlay hints"),
                Opt::toggle("editor.inlay.types", "Types"),
                Opt::toggle("editor.inlay.jsTsTypes", "JavaScript and TypeScript: inferred types"),
                Opt::toggle("editor.inlay.parameters", "Parameter names"),
                Opt::toggle("editor.inlay.other", "Other hints"),
                Opt::toggle("editor.inlay.closingLabels", "Closing labels"),
            ])),
        PageSpec::new("editor.spelling", groups::EDITOR, "Spelling")
            .order(60)
            .keywords(&["natural languages", "typo", "dictionary", "proofreading"])
            .project_scope()
            .section(Section::new(
                "Accepted Words",
                vec![
                    Opt::list("spelling.ideWords", "Application-level dictionary")
                        .hint("Comma-separated words accepted in every project."),
                    Opt::list("spelling.projectWords", "Project-level dictionary")
                        .hint("Comma-separated words accepted in this project (choose This project above)."),
                ],
            ))
            .section(Section::new(
                "Custom Dictionaries",
                vec![
                    Opt::list("spelling.customDictionaries", "Dictionary files")
                        .hint("Comma-separated paths to word lists or Hunspell .dic files."),
                ],
            )),
    ]
}
