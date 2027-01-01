//! Inspections that need nothing but the text, marked while typing and without a language server: trailing spaces in a
//! `.properties` file, XML elements with nothing between their tags, and names a Gradle version catalog does not declare.

use crate::app::backend::BackendEvent;
use crate::edit::editor::DocView;
use crate::lang::py::pyintent::{Carried, stamp};
use gpui_kit::component::input::{CodeActionProvider, EditorState};
use gpui_kit::*;
use ide_core::{Diagnostic, IdeEvent, Severity};
use regex::Regex;
use std::ops::Range;
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

const DELAY: Duration = Duration::from_millis(300);
/// Longer files are left alone.
const MAX: usize = 200_000;

/// The producers of the problems, as the inspection profile names them.
pub const TRAILING_SPACES: &str = "properties-trailing-spaces";
pub const EMPTY_ELEMENT: &str = "xml-empty-tag-body";
pub const CATALOG_REFERENCE: &str = "gradle-catalog-unresolved-reference";

#[derive(Default)]
pub struct Check {
    task: Option<Task<()>>,
    /// What the last check found, for the text with this stamp.
    found: (u64, Vec<Found>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// In bytes.
    range: Range<usize>,
    message: String,
    /// Its title, what it replaces and with what.
    fix: Option<(&'static str, Range<usize>, &'static str)>,
}

/// The inspection for files of `language`.
pub fn producer(language: &str) -> Option<&'static str> {
    match language {
        "properties" => Some(TRAILING_SPACES),
        "xml" => Some(EMPTY_ELEMENT),
        "toml" => Some(CATALOG_REFERENCE),
        _ => None,
    }
}

fn of(view: &DocView) -> Option<&'static str> {
    let library = view.path.to_str().is_some_and(ide_core::is_virtual_uri);
    producer(&view.language).filter(|_| !view.read_only && !library)
}

fn find(producer: &str, path: &Path, root: Option<&Path>, text: &str) -> Vec<Found> {
    match producer {
        _ if text.len() > MAX => Vec::new(),
        TRAILING_SPACES => trailing_spaces(text),
        EMPTY_ELEMENT => empty_elements(text),
        _ => root.map(|root| unresolved_references(path, root, text)).unwrap_or_default(),
    }
}

/// Checks the file again once its text has rested (`now`: at once).
pub fn schedule(view: &mut DocView, now: bool, cx: &mut Context<DocView>) {
    let Some(producer) = of(view) else { return };
    view.configinspect.task = Some(cx.spawn(async move |this, cx| {
        if !now {
            cx.background_executor().timer(DELAY).await;
        }
        let read = this.update(cx, |v, cx| {
            let root = v.backend.host.project_root(&v.backend.window).ok();
            (v.text(cx), v.state.read(cx).text().clone(), v.path.clone(), root)
        });
        let Ok((text, lines, path, root)) = read else { return };
        let of = stamp(&text);
        let found = cx.background_executor().spawn(async move { find(producer, &path, root.as_deref(), &text) }).await;
        this.update(cx, |v, cx| {
            if stamp(&v.text(cx)) != of || (found.is_empty() && v.configinspect.found.1.is_empty()) {
                return;
            }
            let source = match producer {
                TRAILING_SPACES => "Properties",
                EMPTY_ELEMENT => "XML",
                _ => "Gradle",
            };
            let problems = found
                .iter()
                .map(|f| Diagnostic {
                    range: ide_core::Range::new(
                        crate::code::lsp::pos_at(&lines, f.range.start),
                        crate::code::lsp::pos_at(&lines, f.range.end),
                    ),
                    severity: Severity::Warning,
                    message: f.message.clone(),
                    source: Some(source.into()),
                    code: None,
                    unnecessary: false,
                    deprecated: false,
                    server: None,
                })
                .collect();
            v.configinspect.found = (of, found);
            let path = v.path.clone();
            v.intel.clone().update(cx, |i, cx| i.publish(path, producer, problems, cx));
        })
        .ok();
    }));
}

/// A settings script changed, which can add entries to a catalog.
pub fn on_event(view: &mut DocView, event: &BackendEvent, cx: &mut Context<DocView>) {
    if view.language != "toml" {
        return;
    }
    let settings = |p: &Path| p.file_name().is_some_and(|n| n == "settings.gradle" || n == "settings.gradle.kts");
    if let BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, .. }) = event
        && [created, modified, removed].into_iter().flatten().any(|p| settings(p))
    {
        schedule(view, false, cx);
    }
}

/// `Character.isWhitespace` of Java.
fn is_java_space(c: char) -> bool {
    !matches!(c, '\u{85}' | '\u{a0}' | '\u{2007}' | '\u{202f}')
        && (c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

/// Where the white space at the end of a property key or value begins, written as such or as an escape.
fn spaces_at_end(text: &str) -> Option<usize> {
    let mut run = None;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let space = if c != '\\' {
            is_java_space(c)
        } else {
            match chars.next() {
                // A backslash that escapes nothing is no character of the text: the run before it goes on.
                None => run.is_some(),
                Some((_, 't' | 'n' | 'r' | 'f')) => true,
                Some((digits, 'u')) => {
                    let code = text.get(digits + 1..digits + 5).filter(|d| d.bytes().all(|b| b.is_ascii_hexdigit()));
                    if code.is_some() {
                        chars.nth(3);
                    }
                    let code = code.and_then(|d| u32::from_str_radix(d, 16).ok()).and_then(char::from_u32);
                    code.is_some_and(is_java_space)
                }
                Some((_, '\n' | '\r')) => {
                    // The value goes on after the indentation of the next line.
                    while chars.next_if(|(_, c)| matches!(c, ' ' | '\t' | '\n')).is_some() {}
                    run.is_some()
                }
                Some((_, c)) => is_java_space(c),
            }
        };
        run = if space { run.or(Some(at)) } else { None };
    }
    run
}

fn trailing_spaces(text: &str) -> Vec<Found> {
    let bytes = text.as_bytes();
    // The end of the key or value at `from`: an escape can hold any character, a line break too.
    let end = |from: usize, stops: &[u8]| {
        let mut at = from;
        while at < bytes.len() && !stops.contains(&bytes[at]) {
            let escaped = usize::from(bytes[at] == b'\\' && at + 1 < bytes.len());
            at += escaped + usize::from(escaped == 1 && text[at + 1..].starts_with("\r\n")) + 1;
        }
        let mut at = at.min(bytes.len());
        while !text.is_char_boundary(at) {
            at += 1;
        }
        at
    };
    let skip = |from: usize, set: &[u8]| from + bytes[from..].iter().take_while(|b| set.contains(b)).count();
    let mut found = Vec::new();
    let mut add = |from: usize, to: usize| {
        if let Some(at) = spaces_at_end(&text[from..to]) {
            let range = from + at..to;
            let message = crate::app::locale::text("Trailing spaces").to_string();
            found.push(Found { range: range.clone(), message, fix: Some(("Remove trailing spaces", range, "")) });
        }
    };
    let mut at = 0;
    loop {
        at = skip(at, b" \t\n\r\x0c");
        if at >= bytes.len() {
            return found;
        }
        if matches!(bytes[at], b'#' | b'!') {
            at += bytes[at..].iter().take_while(|b| !matches!(b, b'\n' | b'\r')).count();
            continue;
        }
        let key = end(at, b":= \t\n\r\x0c");
        add(at, key);
        let mut from = skip(key, b" \t");
        if matches!(bytes.get(from), Some(b':' | b'=')) {
            from = skip(from + 1, b" \t");
        }
        let value = end(from, b"\n\r\x0c");
        add(from, value);
        at = value;
    }
}

static TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?xs) <!--.*?(?:-->|$) | <!\[CDATA\[.*?(?:\]\]>|$) | <\?.*?(?:\?>|$)
        | <!(?:"[^"]*"|'[^']*'|<!--.*?-->|\[(?:"[^"]*"|'[^']*'|<!--.*?-->|[^\]"'])*\]|[^>"'\[])*>
        | <(?<name>[^\s/<>="'&!?]+)(?<rest>(?:"[^"]*"|'[^']*'|[^<>"'])*)>"#,
    )
    .expect("a valid pattern")
});
/// Collapse empty tag is among the actions of every tag, so it is no fix of its own here.
fn empty_elements(text: &str) -> Vec<Found> {
    let mut found = Vec::new();
    for m in TAG.captures_iter(text) {
        let (Some(name), Some(rest), Some(tag)) = (m.name("name"), m.name("rest"), m.get(0)) else { continue };
        let close = text[tag.end()..].strip_prefix("</").and_then(|s| s.trim_start().strip_prefix(name.as_str()));
        let Some(after) = close.and_then(|s| s.trim_start().strip_prefix('>')) else { continue };
        if rest.as_str().ends_with('/') {
            continue;
        }
        let end = text.len() - after.len();
        found.push(Found {
            range: tag.start()..end,
            message: crate::app::locale::text("XML tag has empty body").to_string(),
            fix: None,
        });
    }
    found
}

/// Gradle's spelling of an alias, whichever separators it is written with.
fn alias(name: &str) -> String {
    name.replace(['-', '_'], ".")
}

/// The names `text` refers to but does not declare, whether each is a version, and where they are. Nothing when it is
/// not valid TOML, as an entry may be missing then.
fn undeclared(text: &str) -> Vec<(String, bool, Range<usize>)> {
    use toml::de::{DeTable, DeValue};
    let Ok(catalog) = DeTable::parse(text) else { return Vec::new() };
    let table = |name: &str| catalog.get_ref().get(name).and_then(|t| t.get_ref().as_table());
    let declared = |name: &str| -> Vec<String> {
        table(name).into_iter().flat_map(|t| t.keys()).map(|k| alias(k.get_ref())).collect()
    };
    let (versions, libraries) = (declared("versions"), declared("libraries"));
    let mut out = Vec::new();
    let mut check = |value: &toml::Spanned<DeValue<'_>>, version: bool| {
        let known = if version { &versions } else { &libraries };
        if let Some(name) = value.get_ref().as_str().filter(|n| !n.is_empty() && !known.contains(&alias(n))) {
            out.push((name.to_owned(), version, value.span()));
        }
    };
    for entry in ["libraries", "plugins"].into_iter().filter_map(table).flat_map(|t| t.values()) {
        let version = entry.get_ref().as_table().and_then(|t| t.get("version")?.get_ref().as_table()?.get("ref"));
        version.into_iter().for_each(|v| check(v, true));
    }
    for bundle in table("bundles").into_iter().flat_map(|t| t.values()) {
        bundle.get_ref().as_array().into_iter().flatten().for_each(|v| check(v, false));
    }
    out.sort_by_key(|(.., range)| range.start);
    out
}

/// The undeclared names of the catalog `path`, when the build it is in or the project at `root` uses it. A settings
/// script can add entries, `library("x", …)` next to `from(…)`, so the names it mentions are left out.
fn unresolved_references(path: &Path, root: &Path, text: &str) -> Vec<Found> {
    static LITERAL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#""([^"\n]*)"|'([^'\n]*)'"#).expect("a valid pattern"));
    let builds = [
        crate::lang::jvm::build::catalog::build_root(path, root),
        crate::lang::jvm::build::catalog::build_root(&root.join("x"), root),
    ];
    let is_catalog = |(dir, settings): &(std::path::PathBuf, Option<String>)| {
        path == dir.join("gradle/libs.versions.toml")
            || crate::lang::jvm::build::catalog::declared_catalogs(settings.as_deref().unwrap_or("")).iter().any(|d| {
                matches!(d, crate::lang::jvm::build::catalog::Declared::File { file, .. } if path == dir.join(file.trim_start_matches("./")))
            })
    };
    if !builds.iter().any(is_catalog) {
        return Vec::new();
    }
    let scripts = builds.iter().filter_map(|(_, settings)| settings.as_deref());
    let mentioned: Vec<String> = scripts
        .flat_map(|s| LITERAL.captures_iter(s))
        .filter_map(|m| m.get(1).or(m.get(2)).map(|l| alias(l.as_str())))
        .collect();
    let found = undeclared(text).into_iter().filter(|(name, ..)| !mentioned.contains(&alias(name)));
    found
        .map(|(name, version, range)| {
            let message = if version {
                "Version '{name}' is not declared in this catalog"
            } else {
                "Library '{name}' is not declared in this catalog"
            };
            Found { range, message: crate::app::locale::message(message, "name", &name), fix: None }
        })
        .collect()
}

pub struct Fix {
    pub view: WeakEntity<DocView>,
}

impl CodeActionProvider for Fix {
    fn id(&self) -> SharedString {
        "config-inspections".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        let text = state.read(cx).text().to_string();
        let view = self.view.clone();
        cx.spawn(async move |cx| {
            // Show Quick Fixes asks from inside the view's own update: it is read once that is over.
            let found = cx.update(|cx| {
                let v = view.upgrade()?.read(cx);
                let producer = of(v)?;
                let on = crate::code::analysis::inspections::is_on(
                    &crate::code::analysis::inspections::profile_of(&v.backend.effective()),
                    producer,
                );
                (on && v.configinspect.found.0 == stamp(&text)).then(|| v.configinspect.found.1.clone())
            });
            let here = found.unwrap_or_default().into_iter();
            let here = here.filter(|f| f.range.start <= range.end && range.start <= f.range.end);
            let actions = here.filter_map(|f| f.fix).map(|(title, range, insert)| {
                let caret = range.start + insert.len();
                let edits = vec![(range.start, range.end, insert.to_owned())];
                let carried = Carried { stamp: stamp(&text), edits, select: (caret, caret), also: None };
                lsp_types::CodeAction {
                    title: crate::app::locale::text(title).to_string(),
                    kind: Some(lsp_types::CodeActionKind::QUICKFIX),
                    is_preferred: Some(true),
                    data: serde_json::to_value(carried).ok(),
                    ..Default::default()
                }
            });
            Ok(actions.collect())
        })
    }

    fn perform_code_action(
        &self,
        state: Entity<EditorState>,
        action: lsp_types::CodeAction,
        _: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        crate::lang::py::pyintent::perform(state, action, window, cx);
        Task::ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn fixed(text: &str, found: Vec<Found>) -> String {
        let mut out = text.to_owned();
        for (_, range, insert) in found.into_iter().rev().filter_map(|f| f.fix) {
            out.replace_range(range, insert);
        }
        out
    }

    #[test]
    fn spaces_java_keeps_at_the_end_of_a_property() {
        for (text, expected) in [
            ("a=b  \nc = d\t", "a=b\nc = d"),
            ("a\\ =b", "a=b"),
            ("a = b\\u0020\\t", "a = b"),
            ("a = b\\ \\n \n", "a = b\n"),
            ("a=b \\\n   ", "a=b"),
            ("a b \r\nc", "a b\r\nc"),
        ] {
            assert_eq!(fixed(text, trailing_spaces(text)), expected, "{text:?}");
        }
        for text in ["a = b", "# c  \n! d  \n   \n", "a   = ", "a=b\\\n  c", "a=\\u00a0", "a=é\\é", "a=\\u12 x", "a\\"]
        {
            assert_eq!(trailing_spaces(text), [], "{text:?}");
        }
    }

    #[test]
    fn elements_with_nothing_in_them() {
        for (text, expected) in [
            ("<r><a></a><b x=\"1 > 0\"></b ></r>", vec!["<a></a>", "<b x=\"1 > 0\"></b >"]),
            ("<a b=1></a>", vec!["<a b=1></a>"]),
            ("<?xml version=\"1.0\"?><!DOCTYPE a [<!ENTITY x \"]>\">]><a></a>", vec!["<a></a>"]),
        ] {
            let found: Vec<_> = empty_elements(text).into_iter().map(|f| &text[f.range]).collect();
            assert_eq!(found, expected);
        }
        for text in [
            "<a> </a>",
            "<a>\n</a>",
            "<a><!-- x --></a>",
            "<a><b/></a>",
            "<a b=1/>",
            "<a></a",
            "<a></ab>",
            "<a></A>",
            "<!-- <a></a> --><r><![CDATA[<a></a>]]></r>",
        ] {
            assert_eq!(empty_elements(text), [], "{text}");
        }
    }

    #[test]
    fn names_a_catalog_does_not_declare() {
        let names = |text: &str| undeclared(text).into_iter().map(|(name, v, _)| (name, v)).collect::<Vec<_>>();
        let text = "[versions]\nkotlin = \"2\"\na-b = \"1\"\n[libraries]\ncore = { module = \"g:c\", version.ref = \"coreV\" }\n\
                    api = { module = \"g:a\", version = { ref = \"a_b\" } }\nxx-Yy = \"g:xx:1\"\n\
                    [bundles]\nall = [\n  \"core\",\n  'missing', \"xx-yy\", \"kotlin\"\n]\n\
                    [plugins]\njvm = { id = \"j\", version.ref = \"kotlinn\" }\n";
        let expected = [("coreV", true), ("missing", false), ("xx-yy", false), ("kotlin", false), ("kotlinn", true)];
        assert_eq!(names(text), expected.map(|(name, version)| (name.to_owned(), version)));
        let (_, _, range) = undeclared(text).remove(0);
        assert_eq!(&text[range], "\"coreV\"");
        for broken in [
            "[versions\n[plugins]\nj = { version.ref = \"k\" }",
            "[versions]\nk = \n[plugins]\nj = { version.ref = \"k\" }",
        ] {
            assert_eq!(names(broken), [], "{broken}");
        }
    }

    #[test]
    fn only_the_catalogs_of_the_build_are_checked() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let text =
            "[plugins]\na = { id = \"a\", version.ref = \"co.re\" }\nb = { id = \"b\", version.ref = \"web\" }\n";
        let count = |file: &str| unresolved_references(&root.join(file), root, text).len();
        assert_eq!((count("gradle/libs.versions.toml"), count("deps/tools.toml")), (2, 0));
        let settings =
            "versionCatalogs { create(\"tools\") { from(files(\"deps/tools.toml\")); version(\"co-re\", \"2\") } }";
        std::fs::write(root.join("settings.gradle.kts"), settings).unwrap();
        assert_eq!((count("deps/tools.toml"), count("deps/other.toml")), (1, 0));
    }
}
