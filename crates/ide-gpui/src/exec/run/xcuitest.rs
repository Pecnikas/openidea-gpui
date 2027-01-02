//! What a UI test left behind: why its failure happened, in plain words under XCUITest's message, and the files it
//! attached (screenshots, recordings, hierarchies), exported from the result bundle.

use crate::testing::testtree::Event;
use ide_core::IdeResult;
use ide_host::Host;
use ide_host::ops::ios_tools::TestAttachment;
use std::path::Path;

/// A failure whose text holds the first part, and what to do about it. The first that fits counts.
const HINTS: [(&[&str], &str); 7] = [
    (
        &["Multiple matching elements found", "multiple matches"],
        "Several elements match. Give the one you mean an accessibilityIdentifier, or take .firstMatch.",
    ),
    (
        &["is not hittable", "not hittable", "Failed to scroll to visible"],
        "The element exists but cannot be tapped: it is off the screen, or something is over it (an alert, the keyboard).",
    ),
    (
        &["No matches found for", "No matching elements found", "does not exist"],
        "No element matched. Check its accessibilityIdentifier, or wait for it with waitForExistence(timeout:).",
    ),
    (
        &[
            "Timed out while evaluating UI query",
            "Failed to get matching snapshot",
            "App event loop idle notification not received",
        ],
        "The app did not become idle: an endless animation or work on the main thread keeps XCUITest waiting.",
    ),
    (
        &["Neither element nor any descendant has keyboard focus"],
        "Tap the text field before typeText. In the simulator, a connected hardware keyboard takes the focus away.",
    ),
    (
        &["crashed in", "Lost connection to the application", "Application is not running", "is not running"],
        "The app was not running: it crashed or was never launched. See the app's crash log in the result bundle.",
    ),
    (
        &["Failed to launch", "failed to launch"],
        "The app could not be launched. Build and run its scheme on the same destination to see why.",
    ),
];

pub(super) fn hint(message: &str) -> Option<&'static str> {
    HINTS.iter().find(|(signs, _)| signs.iter().any(|s| message.contains(s))).map(|(_, hint)| *hint)
}

/// XCUITest prints all the elements it looked through, which buries the message: the lines after this many go.
const SHOWN_LINES: usize = 12;

/// The lines of a failure message to show, with the hint for it at the end.
pub(super) fn explained(message: &str) -> Vec<String> {
    let Some(hint) = hint(message) else { return message.lines().map(str::to_owned).collect() };
    let mut lines: Vec<String> = message.lines().take(SHOWN_LINES).map(str::to_owned).collect();
    if message.lines().count() > SHOWN_LINES {
        lines.push("\u{2026}".to_owned());
    }
    lines.push(format!("Hint: {hint}"));
    lines
}

/// The attachments of `bundle`, as lines of their tests with a link to each file.
pub(super) async fn attachments(host: &Host, window: &str, bundle: &Path) -> IdeResult<Vec<Event>> {
    let found = ide_host::ops::ios_tools::ios_test_attachments(host, window, bundle.to_path_buf()).await?;
    Ok(found.into_iter().filter_map(event).collect())
}

fn event(attachment: TestAttachment) -> Option<Event> {
    let path = super::xcresult::path_of_url(&attachment.test)?;
    let line = format!("Attachment {}: {}", attachment.name, attachment.file.display());
    Some(Event::Output { path, line })
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_failure_is_explained_and_its_dump_is_cut() {
        let dump: String = (0..40).map(|i| format!("    Button {i}\n")).collect();
        let text = format!(
            "Failed to tap \"login\" Button: No matches found for Elements matching predicate from input {{(\n{dump})}}"
        );
        let lines = explained(&text);
        assert_eq!(lines.len(), SHOWN_LINES + 2);
        assert!(lines.last().unwrap().contains("waitForExistence"), "{lines:?}");
        assert_eq!(explained("XCTAssertTrue failed\nnote"), ["XCTAssertTrue failed", "note"]);
        assert!(hint("Multiple matching elements found for <XCUIElementQuery>").unwrap().contains("firstMatch"));
    }

    #[test]
    fn an_attachment_is_a_line_of_its_test() {
        let found = event(TestAttachment {
            test: "test://com.apple.xcode/Shop/ShopUITests/LoginTests/testLogin".into(),
            name: "Login screen.png".into(),
            file: "/tmp/a/1.png".into(),
        });
        let Some(Event::Output { path, line }) = found else { panic!("no line") };
        assert_eq!(path, ["ShopUITests", "LoginTests", "testLogin"]);
        assert_eq!(line, "Attachment Login screen.png: /tmp/a/1.png");
    }
}
