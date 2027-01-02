//! The accessibility identifiers that join a UI test to the views it drives: `.accessibilityIdentifier("login")` in the
//! app, `app.buttons["login"]` in the test.

use crate::conf::Span;
use regex::Regex;
use std::sync::LazyLock;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identifier {
    pub name: String,
    /// The name, without its quotes.
    pub span: Span,
}

/// The queries of `XCUIElementTypeQueryProvider`, whose subscript takes an identifier.
pub const QUERIES: &[&str] = &[
    "activityIndicators",
    "alerts",
    "browsers",
    "buttons",
    "cells",
    "checkBoxes",
    "collectionViews",
    "colorWells",
    "comboBoxes",
    "datePickers",
    "decrementArrows",
    "dialogs",
    "disclosedChildRows",
    "disclosureTriangles",
    "dockItems",
    "drawers",
    "grids",
    "groups",
    "handles",
    "helpTags",
    "icons",
    "images",
    "incrementArrows",
    "keyboards",
    "keys",
    "layoutAreas",
    "layoutItems",
    "levelIndicators",
    "links",
    "maps",
    "mattes",
    "menuBarItems",
    "menuBars",
    "menuButtons",
    "menuItems",
    "menus",
    "navigationBars",
    "otherElements",
    "outlineRows",
    "outlines",
    "pageIndicators",
    "pickerWheels",
    "pickers",
    "popUpButtons",
    "popovers",
    "progressIndicators",
    "radioButtons",
    "radioGroups",
    "ratingIndicators",
    "relevanceIndicators",
    "rulerMarkers",
    "rulers",
    "scrollBars",
    "scrollViews",
    "searchFields",
    "secureTextFields",
    "segmentedControls",
    "sheets",
    "sliders",
    "splitGroups",
    "splitters",
    "staticTexts",
    "statusBars",
    "statusItems",
    "steppers",
    "switches",
    "tabBars",
    "tabGroups",
    "tableColumns",
    "tableRows",
    "tables",
    "tabs",
    "textFields",
    "textViews",
    "timelines",
    "toggles",
    "toolbarButtons",
    "toolbars",
    "touchBars",
    "valueIndicators",
    "webViews",
    "windows",
];

const LITERAL: &str = r#""((?:[^"\\\n]|\\[^(\n])+)""#;

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("a valid pattern")
}

/// What `patterns` find in `text`, outside comments, in order.
fn find(text: &str, patterns: &[&Regex]) -> Vec<Identifier> {
    if text.len() > super::MAX_BYTES {
        return Vec::new();
    }
    let commented = |at: usize| {
        let line = &text[text[..at].rfind('\n').map_or(0, |i| i + 1)..at];
        // A `//` inside a string has its quote before it, as `https://` does.
        line.match_indices("//").any(|(i, _)| line[..i].matches('"').count().is_multiple_of(2))
    };
    let mut out: Vec<Identifier> = patterns
        .iter()
        .flat_map(|p| p.captures_iter(text))
        .filter_map(|found| (1..found.len()).find_map(|n| found.get(n)))
        .filter(|m| !commented(m.start()))
        .map(|m| Identifier { name: m.as_str().to_owned(), span: Span::new(m.start(), m.end()) })
        .collect();
    out.sort_by_key(|i| i.span.start);
    out.dedup();
    out
}

/// The identifiers that Swift or Objective-C code gives to views. One that is computed is not seen.
pub fn declared(text: &str) -> Vec<Identifier> {
    static SET: LazyLock<Regex> =
        LazyLock::new(|| pattern(&format!(r"\b(?:setA|a)ccessibilityIdentifier\s*(?:\(\s*|=\s*|:\s*)@?{LITERAL}")));
    find(text, &[&SET])
}

/// Those of a storyboard or a xib.
pub fn declared_in_xml(text: &str) -> Vec<Identifier> {
    static ATTRIBUTE: LazyLock<Regex> = LazyLock::new(|| pattern(r#"<accessibility\b[^>]*?\bidentifier="([^"]+)""#));
    static RUNTIME: LazyLock<Regex> = LazyLock::new(|| {
        pattern(r#"<userDefinedRuntimeAttribute\b[^>]*?\bkeyPath="accessibilityIdentifier"[^>]*?\bvalue="([^"]+)""#)
    });
    find(text, &[&ATTRIBUTE, &RUNTIME])
}

/// The identifiers a UI test looks elements up by. Some are labels: XCUITest matches both in a subscript.
pub fn used(text: &str) -> Vec<Identifier> {
    static SUBSCRIPT: LazyLock<Regex> = LazyLock::new(|| {
        pattern(&format!(r"\.(?:{}|descendants\([^)]*\)|children\([^)]*\))\s*\[\s*{LITERAL}\s*\]", QUERIES.join("|")))
    });
    static LABELLED: LazyLock<Regex> =
        LazyLock::new(|| pattern(&format!(r"\b(?:matching|containing|element)\([^()]*?\bidentifier:\s*{LITERAL}")));
    static COMPARED: LazyLock<Regex> = LazyLock::new(|| pattern(&format!(r"\.identifier\s*==\s*{LITERAL}")));
    find(text, &[&SUBSCRIPT, &LABELLED, &COMPARED])
}

/// The start of the identifier being typed where the text ends with one: `app.buttons["log` → `log`.
pub fn typed(before: &str) -> Option<&str> {
    static OPEN: LazyLock<Regex> = LazyLock::new(|| {
        pattern(&format!(
            r#"(?:\.(?:{}|descendants\([^)]*\)|children\([^)]*\))\s*\[\s*|\bidentifier:\s*|\.identifier\s*==\s*)"([^"\\\n]*)$"#,
            QUERIES.join("|")
        ))
    });
    let line = &before[before.rfind('\n').map_or(0, |i| i + 1)..];
    OPEN.captures(line)?.get(1).map(|m| m.as_str())
}

/// The identifier that the caret at `offset` of a Swift or Objective-C text is on, and whether it is given to a view
/// there (and not looked up).
pub fn at(text: &str, offset: usize) -> Option<(Identifier, bool)> {
    let on = |found: Vec<Identifier>| found.into_iter().find(|i| i.span.touches(offset));
    on(used(text)).map(|i| (i, false)).or_else(|| on(declared(text)).map(|i| (i, true)))
}
