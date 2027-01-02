//! The names by which UI tests find elements, and where the code gives them: `data-testid` and `getByTestId`, React
//! Native's `testID`, Compose's `testTag` and `onNodeWithTag`, Android's `R.id` and the layouts, Flutter's `Key` and
//! `find.byKey`, UIKit's and SwiftUI's `accessibilityIdentifier`. Read from the text: no server connects the two.

use regex_lite::Regex;
use std::ops::Range;
use std::sync::LazyLock;

/// Longer texts are generated.
const MAX_TEXT: usize = 1_000_000;

/// What gives an element its name. A name of one kind is not looked for among the others.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TestIdKind {
    /// `data-testid`, `data-cy` and the like, and React Native's `testID`.
    Web,
    /// Compose's `testTag`.
    ComposeTag,
    /// `@+id/name` of an Android layout.
    AndroidId,
    /// Flutter's `Key('name')`.
    FlutterKey,
    /// Flutter's `Semantics(identifier: 'name')`.
    FlutterSemantics,
    /// `accessibilityIdentifier`.
    Accessibility,
}

/// A name of an element in a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestId {
    pub kind: TestIdKind,
    pub name: String,
    /// The bytes of the name, without its quotes.
    pub range: Range<usize>,
    /// The element has it here; otherwise a test looks for it.
    pub declares: bool,
}

struct Pattern {
    kind: TestIdKind,
    declares: bool,
    /// Its first group is the name.
    regex: Regex,
}

fn patterns(list: &[(TestIdKind, bool, &str)]) -> Vec<Pattern> {
    list.iter()
        .map(|(kind, declares, regex)| Pattern {
            kind: *kind,
            declares: *declares,
            regex: Regex::new(regex).expect("a valid pattern"),
        })
        .collect()
}

/// The patterns of a language, by the languages that have them.
fn of(language: &str) -> &'static [Pattern] {
    use TestIdKind::{Accessibility, AndroidId, ComposeTag, FlutterKey, FlutterSemantics, Web};
    static WEB: LazyLock<Vec<Pattern>> = LazyLock::new(|| {
        patterns(&[
            (Web, true, r#"\bdata-(?:testid|test-id|test|cy|qa)\s*=\s*\{?\s*["'`]([^"'`\s${}<>]+)["'`]"#),
            (Web, true, r#"\btestID\s*[=:]\s*\{?\s*["'`]([^"'`\s${}<>]+)["'`]"#),
            (Web, false, r#"\b(?:get|query|find)(?:All)?ByTestId\s*(?:<[^>()]*>)?\(\s*["'`]([^"'`\s$]+)["'`]"#),
            (Web, false, r#"\[data-(?:testid|test-id|test|cy|qa)[~|^$*]?=\\?["']?([\w.:/-]+)\\?["']?\]"#),
            (Web, false, r#"\bby\.id\(\s*["'`]([^"'`\s$]+)["'`]"#),
        ])
    });
    static KOTLIN: LazyLock<Vec<Pattern>> = LazyLock::new(|| {
        patterns(&[
            (ComposeTag, true, r#"\btestTag\s*(?:\(|=)\s*(?:tag\s*=\s*)?"([^"$]+)""#),
            (
                ComposeTag,
                false,
                r#"\b(?:onNodeWithTag|onAllNodesWithTag|hasTestTag)\(\s*(?:testTag\s*=\s*)?"([^"$]+)""#,
            ),
            (AndroidId, false, r"\bR\.id\.([A-Za-z_]\w*)"),
        ])
    });
    // A layout of Android, a storyboard or a xib.
    static XML: LazyLock<Vec<Pattern>> = LazyLock::new(|| {
        patterns(&[
            (AndroidId, true, r#"["']@\+id/([A-Za-z_]\w*)["']"#),
            (Accessibility, true, r#"<accessibility\b[^>]*?\bidentifier="([^"]+)""#),
            (
                Accessibility,
                true,
                r#"<userDefinedRuntimeAttribute\b[^>]*?\bkeyPath="accessibilityIdentifier"[^>]*?\bvalue="([^"]+)""#,
            ),
        ])
    });
    static DART: LazyLock<Vec<Pattern>> = LazyLock::new(|| {
        patterns(&[
            (FlutterKey, false, r#"(?:\bbyKey|\$)\(\s*(?:const\s+)?(?:Value)?Key(?:<String>)?\(\s*["']([^"'$]+)["']"#),
            (FlutterKey, false, r"\$\(\s*#([A-Za-z_]\w*)"),
            (FlutterKey, true, r#"\b(?:Value)?Key(?:<String>)?\(\s*["']([^"'$]+)["']"#),
            (FlutterSemantics, false, r#"\bbySemanticsIdentifier\(\s*["']([^"'$]+)["']"#),
            (FlutterSemantics, true, r#"\bidentifier\s*:\s*["']([^"'$]+)["']"#),
        ])
    });
    // Every query of `XCUIElementTypeQueryProvider` takes an identifier in its subscript.
    static SWIFT: LazyLock<Vec<Pattern>> = LazyLock::new(|| {
        patterns(&[
            (Accessibility, true, r#"\b(?:setA|a)ccessibilityIdentifier\s*(?:\(|=|:)\s*@?"([^"\\]+)""#),
            // `app.buttons["save"]`, `app.descendants(matching: .any)["save"]`, Objective-C's `app.buttons[@"save"]`
            (
                Accessibility,
                false,
                r#"\.(?:activityIndicators|alerts|browsers|buttons|cells|checkBoxes|collectionViews|colorWells|comboBoxes|datePickers|decrementArrows|dialogs|disclosedChildRows|disclosureTriangles|dockItems|drawers|grids|groups|handles|helpTags|icons|images|incrementArrows|keyboards|keys|layoutAreas|layoutItems|levelIndicators|links|maps|mattes|menuBarItems|menuBars|menuButtons|menuItems|menus|navigationBars|otherElements|outlineRows|outlines|pageIndicators|pickerWheels|pickers|popUpButtons|popovers|progressIndicators|radioButtons|radioGroups|ratingIndicators|relevanceIndicators|rulerMarkers|rulers|scrollBars|scrollViews|searchFields|secureTextFields|segmentedControls|sheets|sliders|splitGroups|splitters|staticTexts|statusBars|statusItems|steppers|switches|tabBars|tabGroups|tableColumns|tableRows|tables|tabs|textFields|textViews|timelines|toggles|toolbarButtons|toolbars|touchBars|valueIndicators|webViews|windows|descendants\([^()]*\)|children\([^()]*\))\s*\[\s*@?"([^"\\]+)""#,
            ),
            // `.matching(identifier: "save")`, `.element(matching: .any, identifier: "save")`
            (Accessibility, false, r#"\bidentifier:\s*"([^"\\]+)""#),
            (Accessibility, false, r#"\$0\.identifier\s*==\s*"([^"\\]+)""#),
        ])
    });
    match language {
        "javascript" | "javascriptreact" | "typescript" | "typescriptreact" | "html" | "vue" | "svelte" | "astro"
        | "razor" | "blade" | "erb" | "php" | "twig" | "django-html" | "jinja-html" | "templ" => &WEB,
        "kotlin" | "java" => &KOTLIN,
        "xml" => &XML,
        "dart" => &DART,
        "swift" | "objective-c" | "objective-cpp" => &SWIFT,
        _ => &[],
    }
}

/// The languages a name of `kind` can stand in.
pub fn test_id_languages(kind: TestIdKind) -> &'static [&'static str] {
    match kind {
        TestIdKind::Web => &[
            "javascript",
            "javascriptreact",
            "typescript",
            "typescriptreact",
            "html",
            "vue",
            "svelte",
            "astro",
            "razor",
            "blade",
            "erb",
            "php",
            "twig",
            "django-html",
            "jinja-html",
            "templ",
        ],
        TestIdKind::ComposeTag => &["kotlin"],
        TestIdKind::AndroidId => &["kotlin", "java", "xml"],
        TestIdKind::FlutterKey | TestIdKind::FlutterSemantics => &["dart"],
        TestIdKind::Accessibility => &["swift", "objective-c", "objective-cpp", "xml"],
    }
}

/// The words one of which stands beside every name that an element has: what the project's files are searched for.
pub fn test_id_words(kind: TestIdKind) -> &'static [&'static str] {
    match kind {
        TestIdKind::Web => &["data-testid", "data-test-id", "data-test", "data-cy", "data-qa", "testID"],
        TestIdKind::ComposeTag => &["testTag"],
        TestIdKind::AndroidId => &["android:id"],
        TestIdKind::FlutterKey => &["Key", "ValueKey"],
        TestIdKind::FlutterSemantics => &["identifier"],
        TestIdKind::Accessibility => &["accessibilityIdentifier", "setAccessibilityIdentifier", "accessibility"],
    }
}

/// Whether files of `language` can have such names.
pub fn has_test_ids(language: &str) -> bool {
    !of(language).is_empty()
}

/// The names of elements in `text`, in order.
pub fn test_ids(language: &str, text: &str) -> Vec<TestId> {
    if text.len() > MAX_TEXT {
        return Vec::new();
    }
    let mut found: Vec<TestId> = Vec::new();
    for pattern in of(language) {
        for captures in pattern.regex.captures_iter(text) {
            let Some(name) = captures.get(1) else { continue };
            // `find.byKey(Key('a'))` has a `Key('a')` in it: the first pattern that reads a name says what it is.
            if found.iter().any(|f| f.range == name.range()) || is_comment(language, text, name.start()) {
                continue;
            }
            found.push(TestId {
                kind: pattern.kind,
                name: name.as_str().to_owned(),
                range: name.range(),
                declares: pattern.declares,
            });
        }
    }
    found.sort_by_key(|f| f.range.start);
    found
}

/// Whether the line begins as a comment before `at`.
fn is_comment(language: &str, text: &str, at: usize) -> bool {
    let line = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let line = text[line..at].trim_start();
    !matches!(language, "xml" | "html") && (line.starts_with("//") || line.starts_with("* "))
}

/// The name at the byte `at` of `text`.
pub fn test_id_at(language: &str, text: &str, at: usize) -> Option<TestId> {
    test_ids(language, text).into_iter().find(|id| id.range.start <= at && at <= id.range.end)
}

/// Whether the caret at the byte `at` is where a test names an element, in a string that is not written yet: the kind
/// of the name and the bytes of what there is of it.
pub fn test_id_place(language: &str, text: &str, at: usize) -> Option<(TestIdKind, Range<usize>)> {
    // A name of one letter in place of an empty string makes the call whole.
    let rest = text.get(at..)?;
    let around = |part: fn(char) -> bool| {
        let before = text[..at].chars().rev().take_while(|c| part(*c)).map(char::len_utf8).sum::<usize>();
        at - before..at + rest.chars().take_while(|c| part(*c)).map(char::len_utf8).sum::<usize>()
    };
    let quoted = around(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ':' | '/'));
    let in_quotes = text[..quoted.start].ends_with(['"', '\'', '`']);
    // `R.id.save`, `#save`: a name that is no string.
    let Range { start, end } = if in_quotes { quoted } else { around(|c| c.is_alphanumeric() || c == '_') };
    let line_start = text[..start].rfind('\n').map_or(0, |i| i + 1);
    let line_end = text[end..].find('\n').map_or(text.len(), |i| end + i);
    let quote = text[..start].chars().next_back().filter(|c| matches!(c, '"' | '\'' | '`'));
    let closed = quote.is_none_or(|q| text[end..line_end].starts_with(q));
    let close = quote.filter(|_| !closed).map(String::from).unwrap_or_default();
    let line = format!("{}x{close}{}", &text[line_start..start], &text[end..line_end]);
    let found = test_ids(language, &line).into_iter().find(|id| id.range.start == start - line_start)?;
    (!found.declares).then_some((found.kind, start..end))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(language: &str, text: &str) -> Vec<String> {
        let mark = |id: &TestId| if id.declares { "has" } else { "finds" };
        test_ids(language, text).iter().map(|id| format!("{} {}", mark(id), id.name)).collect()
    }

    #[test]
    fn elements_and_tests_of_the_web_share_their_names() {
        let page = r#"<button data-testid="save" onClick={f}>Save</button>
<Input data-cy={'email'} testID={`mail`} data-testid={`row-${id}`} />"#;
        assert_eq!(names("typescriptreact", page), ["has save", "has email", "has mail"]);
        let test = r#"await page.getByTestId('save').click();
screen.findAllByTestId<HTMLElement>("row");
cy.get('[data-cy=email]').type('a');
cy.get("[data-testid=\"save\"]");
element(by.id('mail'));
// getByTestId('old')"#;
        assert_eq!(names("typescript", test), ["finds save", "finds row", "finds email", "finds save", "finds mail"]);
    }

    #[test]
    fn compose_android_flutter_and_apple_have_their_own() {
        let compose = "Text(\"a\", Modifier.testTag(\"title\"))\nrule.onNodeWithTag(\"title\").assertExists()\n\
                       onView(withId(R.id.save)).perform(click())";
        assert_eq!(names("kotlin", compose), ["has title", "finds title", "finds save"]);
        assert_eq!(names("xml", r#"<Button android:id="@+id/save" app:layout_below="@id/title"/>"#), ["has save"]);
        let dart = "ElevatedButton(key: const Key('save'), onPressed: f);\nfind.byKey(const ValueKey('save'));\n\
                    await $(#cart).tap();\nawait $(Key('mail')).enterText('a');";
        assert_eq!(names("dart", dart), ["has save", "finds save", "finds cart", "finds mail"]);
        let swift = "Button(\"Save\") {}.accessibilityIdentifier(\"save\")\nview.accessibilityIdentifier = \"list\"\n\
                     app.buttons[\"save\"].tap()\napp.descendants(matching: .any)[\"list\"].exists";
        assert_eq!(names("swift", swift), ["has save", "has list", "finds save", "finds list"]);
        let more = "app.cells.containing(.button, identifier: \"row\").element\napp.toggles.allElementsBoundByIndex\
                    .first { $0.identifier == \"wifi\" }\nfield.setAccessibilityIdentifier(\"mail\")";
        assert_eq!(names("swift", more), ["finds row", "finds wifi", "has mail"]);
        let objc = "view.accessibilityIdentifier = @\"save\";\n[app.buttons[@\"save\"] tap];";
        assert_eq!(names("objective-c", objc), ["has save", "finds save"]);
        let board = r#"<accessibility key="accessibilityConfiguration" identifier="login"/>
<userDefinedRuntimeAttribute type="string" keyPath="accessibilityIdentifier" value="title"/>"#;
        assert_eq!(names("xml", board), ["has login", "has title"]);
        assert!(names("rust", "getByTestId('a')").is_empty());
    }

    #[test]
    fn the_name_at_the_caret_and_one_not_written_yet() {
        let text = "page.getByTestId('save')";
        let at = |marked: &str| (marked.replace('|', ""), marked.find('|').unwrap());
        assert_eq!(test_id_at("typescript", text, 20).unwrap().name, "save");
        assert!(test_id_at("typescript", text, 5).is_none());
        for marked in ["page.getByTestId('|')", "page.getByTestId('sa|')", "x;\npage.getByTestId('|\n"] {
            let (text, caret) = at(marked);
            let (kind, range) = test_id_place("typescript", &text, caret).expect(marked);
            assert_eq!(kind, TestIdKind::Web);
            assert_eq!(&text[range], if marked.contains("sa") { "sa" } else { "" });
        }
        let (text, caret) = at("onView(withId(R.id.|))");
        assert_eq!(test_id_place("kotlin", &text, caret).unwrap().0, TestIdKind::AndroidId);
        let (text, caret) = at("<a data-testid=\"|\">");
        assert!(test_id_place("html", &text, caret).is_none(), "a new name is the element's own");
    }
}
