//! Calls of functions that the file imports from libraries without a table of their own, and the words that lay out a
//! Kaspresso test. An import says enough: a function imported by its name is at the top level of a file, and after a dot
//! it is an extension. That colours Compose's UI tests (`onNodeWithTag("a").performClick()`), Kakao and Mockito's `whenever`.

use super::scan::{Kind, Token};
use super::{INFIX, KEYWORDS, KotlinRole, LIBRARIES, of_library};
use std::collections::HashSet;
use std::ops::Range;

/// What divides a Kaspresso test into its parts. IDEA has no colour for them; they stand out here on purpose, as the
/// calls of a DSL do.
const KASPRESSO: &[&str] = &[
    "after",
    "afterEachTest",
    "afterTest",
    "before",
    "beforeEachTest",
    "beforeTest",
    "compose",
    "continuously",
    "flakySafely",
    "run",
    "scenario",
    "step",
    "transform",
];
const KASPRESSO_PACKAGE: &str = "com.kaspersky.kaspresso";

/// The functions that `text` imports by name, as it calls them.
fn functions(text: &str) -> HashSet<&str> {
    let imports = text.lines().map(str::trim).filter_map(|line| line.strip_prefix("import "));
    let named = imports.filter_map(|import| {
        let import = import.split([';', '/']).next()?.trim();
        let (path, used) = match import.split_once(" as ") {
            Some((path, alias)) => (path.trim(), alias.trim()),
            None => (import, import.rsplit('.').next()?),
        };
        let (package, name) = path.rsplit_once('.')?;
        // A name from a class is a static method of Java, which is as plain as any other.
        let small = |word: &str| word.starts_with(|c: char| c.is_lowercase());
        let of_package = small(name) && package.rsplit('.').next().is_some_and(small);
        (of_package && !LIBRARIES.iter().any(|library| of_library(package, library))).then_some(used)
    });
    named.collect()
}

pub(super) fn paint(text: &str, tokens: &[Token], found: &mut Vec<(Range<usize>, KotlinRole)>) {
    let functions = functions(text);
    let kaspresso = text.contains(KASPRESSO_PACKAGE);
    if functions.is_empty() && !kaspresso {
        return;
    }
    let taken: HashSet<usize> = found.iter().map(|(range, _)| range.start).collect();
    let symbol = |at: Option<usize>, one: &str| {
        at.and_then(|at| tokens.get(at)).is_some_and(|t| t.kind == Kind::Symbol && &text[t.range.clone()] == one)
    };
    let declared = |name: &str| {
        tokens.windows(2).any(|pair| &text[pair[0].range.clone()] == "fun" && &text[pair[1].range.clone()] == name)
    };
    for (at, token) in tokens.iter().enumerate().filter(|(_, t)| t.kind == Kind::Word) {
        let name = &text[token.range.clone()];
        let call = tokens.get(at + 1).is_some_and(|t| !t.first && matches!(t.kind, Kind::Open(b'(' | b'{')));
        let known = taken.contains(&token.range.start);
        // `run` after a block of Kaspresso looks like Kotlin's own until the block before it is looked at.
        if !call || KEYWORDS.contains(&name) || known && !(kaspresso && KASPRESSO.contains(&name)) {
            continue;
        }
        let before = at.checked_sub(1);
        if before.is_some_and(|b| &text[tokens[b].range.clone()] == "fun") {
            continue;
        }
        let member = symbol(before, ".") || symbol(before, "?.");
        let role = if kaspresso && KASPRESSO.contains(&name) && !declared(name) {
            // `list.run { }` is Kotlin's own, `before { }.after { }.run { }` Kaspresso's.
            let after_block = at.checked_sub(2).is_some_and(|b| matches!(tokens[b].kind, Kind::Close(b'}')));
            if member && !after_block {
                continue;
            }
            found.retain(|(range, _)| range.start != token.range.start);
            KotlinRole::Dsl(1)
        } else if !known && functions.contains(name) && !INFIX.contains(&name) && !declared(name) {
            if member { KotlinRole::ExtensionCall } else { KotlinRole::PackageCall }
        } else {
            continue;
        };
        found.push((token.range.clone(), role));
    }
}

#[cfg(test)]
mod tests {
    use crate::{KotlinRole, KtorVersion, kotlin_paints};

    fn roles(text: &str) -> Vec<(&str, KotlinRole)> {
        let found = kotlin_paints(text, KtorVersion::default());
        let calls = |role: &KotlinRole| {
            matches!(role, KotlinRole::Dsl(_) | KotlinRole::ExtensionCall | KotlinRole::PackageCall)
        };
        found.into_iter().filter(|(_, role)| calls(role)).map(|(range, role)| (&text[range], role)).collect()
    }

    #[test]
    fn imported_functions_are_extensions_after_a_dot() {
        let text = "import androidx.compose.ui.test.onNodeWithTag\nimport androidx.compose.ui.test.performClick\n\
                    import org.mockito.kotlin.whenever\nimport org.junit.Assert.assertEquals\n\
                    class T {\n  @Test fun a() {\n    whenever(api.load())\n    rule.onNodeWithTag(\"a\").performClick()\n    \
                    assertEquals(1, 1)\n  }\n}\n";
        assert_eq!(
            roles(text),
            [
                ("whenever", KotlinRole::PackageCall),
                ("onNodeWithTag", KotlinRole::ExtensionCall),
                ("performClick", KotlinRole::ExtensionCall),
            ]
        );
    }

    #[test]
    fn the_parts_of_a_kaspresso_test_stand_out() {
        let text = "import com.kaspersky.kaspresso.testcases.api.testcase.TestCase\n\
                    class T : TestCase() {\n  @Test fun a() = before { open() }.after { }.run {\n    \
                    step(\"Open\") { flakySafely { list.run { size } } }\n    scenario(Login())\n  }\n}\n";
        let dsl = KotlinRole::Dsl(1);
        let names: Vec<&str> = roles(text).into_iter().filter(|(_, role)| *role == dsl).map(|(name, _)| name).collect();
        assert_eq!(names, ["before", "after", "run", "step", "flakySafely", "scenario"]);
        assert!(roles("class T { fun a() { step(\"Open\") { } } }").is_empty(), "no Kaspresso");
    }
}
