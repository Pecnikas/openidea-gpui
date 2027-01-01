//! Emmet, as in Settings › Editor › General › Emmet: the abbreviation before the caret (`ul>li.item*3`) becomes markup
//! or CSS. The engine is the original one (`data/emmet`), run in the JavaScript engine the app has anyway; where an
//! abbreviation is meant is decided here.

use regex::{Match, Regex};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

pub mod tag;
pub mod wrap;

pub use ide_host::ops::settings_sync::EMMET as FILE;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Key {
    #[default]
    Tab,
    Enter,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Options {
    pub enabled: bool,
    /// The key that expands the abbreviation before the caret.
    pub expand_key: Key,
    /// CSS properties the engine does not know expand as written (`foo-bar`: `foo: bar;`).
    pub expand_unknown: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { enabled: true, expand_key: Key::Tab, expand_unknown: true }
    }
}

impl Options {
    pub fn parse(text: Option<&str>) -> Options {
        text.and_then(|t| serde_json::from_str(t).ok()).unwrap_or_default()
    }

    pub fn load(config: &Path) -> Options {
        Self::parse(std::fs::read_to_string(config.join(FILE)).ok().as_deref())
    }

    pub fn text(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

// ---------------------------------------------------------------------------
// The engine

const MEMORY_LIMIT: usize = 64 << 20;
/// A call runs on the UI thread: an abbreviation that takes longer is given up.
const TIME_LIMIT: Duration = Duration::from_millis(400);

struct Engine {
    context: rquickjs::Context,
    /// When the running call is stopped, in milliseconds since `started`.
    deadline: Arc<AtomicU64>,
    started: Instant,
}

impl Engine {
    fn new() -> Option<Engine> {
        let runtime = rquickjs::Runtime::new().ok()?;
        runtime.set_memory_limit(MEMORY_LIMIT);
        let (started, deadline) = (Instant::now(), Arc::new(AtomicU64::new(u64::MAX)));
        let until = deadline.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || {
            started.elapsed().as_millis() as u64 >= until.load(Ordering::Relaxed)
        })));
        let context = rquickjs::Context::full(&runtime).ok()?;
        let program = concat!(
            "globalThis.emmet = (() => { const exports = {};\n(() => {",
            include_str!("../../../data/emmet/emmet.js"),
            "\n})();\nconst E = exports;\n",
            include_str!("../../../data/emmet/calls.js"),
            "})();"
        );
        context.with(|ctx| ctx.eval::<(), _>(program)).ok()?;
        Some(Engine { context, deadline, started })
    }

    fn call(&self, name: &str, argument: &Value) -> Value {
        let until = self.started.elapsed() + TIME_LIMIT;
        self.deadline.store(until.as_millis() as u64, Ordering::Relaxed);
        let out = self.context.with(|ctx| {
            let run: rquickjs::Function = ctx.globals().get("emmet")?;
            run.call::<_, String>((name, argument.to_string()))
        });
        self.deadline.store(u64::MAX, Ordering::Relaxed);
        out.ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }
}

/// One of the functions of `calls.js`; null when it has no answer.
fn call(name: &str, argument: Value) -> Value {
    thread_local!(static ENGINE: Option<Engine> = Engine::new());
    ENGINE.with(|e| e.as_ref().map_or(Value::Null, |e| e.call(name, &argument)))
}

// ---------------------------------------------------------------------------
// Where an abbreviation is meant

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Syntax {
    Markup(&'static str),
    Stylesheet(&'static str),
}

/// Languages whose text is HTML; `<style>` and `<script>` are looked at apart.
fn is_markup(language: &str) -> bool {
    matches!(language, "html" | "vue" | "svelte" | "django-html" | "jinja-html" | "gohtml")
}

fn stylesheet(language: &str) -> Option<&'static str> {
    Some(match language {
        "css" => "css",
        "scss" => "scss",
        "less" => "less",
        "sass" => "sass",
        _ => return None,
    })
}

pub fn applies(language: &str) -> bool {
    is_markup(language) || ide_edit::jsxtags::is_jsx(language) || stylesheet(language).is_some()
}

/// The text before the caret that is scanned.
const CONTEXT: usize = 200_000;

fn last(text: &str, re: &Regex) -> Option<usize> {
    re.find_iter(text).last().map(|m: Match| m.start())
}

/// The attributes and the text after an unclosed `<tag …>` in `before`, for `opening` and `closing` of that tag.
fn open_region<'t>(before: &'t str, opening: &Regex, closing: &Regex) -> Option<(&'t str, &'t str)> {
    static HEAD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"^<\w+\b((?:[^>"']|"[^"]*"|'[^']*')*)>"#).expect("a valid pattern"));
    let open = last(before, opening)?;
    if last(before, closing).is_some_and(|close| close > open) {
        return None;
    }
    let head = HEAD.captures(&before[open..])?;
    Some((head.get(1)?.as_str(), &before[open + head[0].len()..]))
}

/// Inside a rule, not in a comment.
fn in_rule(before: &str) -> bool {
    static STRING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""[^"\n]*"|'[^'\n]*'"#).expect("a valid pattern"));
    if before.rfind("/*") > before.rfind("*/") {
        return false;
    }
    let depth = STRING.replace_all(before, "").chars().fold(0usize, |depth, c| match c {
        '{' => depth + 1,
        '}' => depth.saturating_sub(1),
        _ => depth,
    });
    depth > 0
}

/// The syntax at the end of `before`, the text up to the caret; not for JSX, whose code decides it.
pub fn syntax_at(language: &str, before: &str) -> Option<Syntax> {
    static TAGS: LazyLock<[Regex; 4]> = LazyLock::new(|| {
        [r"(?i)<script\b", r"(?i)</script\b", r"(?i)<style\b", r"(?i)</style\b"]
            .map(|r| Regex::new(r).expect("a valid pattern"))
    });
    static LANG: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?i)\blang\s*=\s*["']?(\w+)"#).expect("a valid pattern"));
    let from = (before.len().saturating_sub(CONTEXT)..).find(|i| before.is_char_boundary(*i)).unwrap_or(0);
    let text = &before[from..];
    if language == "sass" {
        // Indentation takes the place of braces.
        let line = &text[text.rfind('\n').map_or(0, |i| i + 1)..];
        let comment = line.trim_start().starts_with("//") || text.rfind("/*") > text.rfind("*/");
        return (line.starts_with([' ', '\t']) && !comment).then_some(Syntax::Stylesheet("sass"));
    }
    if let Some(css) = stylesheet(language) {
        return in_rule(text).then_some(Syntax::Stylesheet(css));
    }
    if !is_markup(language) || text.rfind("<!--") > text.rfind("-->") {
        return None;
    }
    // Not inside a tag, variable or comment of a template (`{% if user|`).
    let last_of = |all: [&str; 3]| all.iter().filter_map(|m| text.rfind(m)).max();
    if matches!(language, "django-html" | "jinja-html" | "gohtml")
        && last_of(["{%", "{{", "{#"]) > last_of(["%}", "}}", "#}"])
    {
        return None;
    }
    let [script, script_end, style, style_end] = &*TAGS;
    if open_region(text, script, script_end).is_some() {
        return None;
    }
    if let Some((attributes, inner)) = open_region(text, style, style_end) {
        let lang = LANG.captures(attributes).and_then(|c| stylesheet(&c[1].to_ascii_lowercase()));
        return in_rule(inner).then_some(Syntax::Stylesheet(lang.unwrap_or("css")));
    }
    (text.rfind('<') <= text.rfind('>')).then_some(Syntax::Markup("html"))
}

/// Element names a bare word after `return` or `=>` expands as, so `return value` and Tab stays code.
const HTML_TAGS: &str = " a article aside b blockquote br button canvas code dd details dialog div dl dt em fieldset \
    figure footer form h1 h2 h3 h4 h5 h6 header hr i iframe img input label legend li main nav ol option p pre section \
    select small span strong summary svg table tbody td textarea tfoot th thead tr ul video ";

/// Whether the abbreviation at `at` is among the children of a JSX element, or the value of a `return` or an arrow
/// function when it reads as markup.
fn is_jsx_place(language: &str, text: &str, at: Range<usize>) -> bool {
    static VALUE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?:\breturn|=>)\s*\(?\s*$").expect("a valid pattern"));
    let abbr = &text[at.clone()];
    // The operators of the abbreviation are no JSX: the code is read with a word in its place.
    let code = format!("{}{}{}", &text[..at.start], "x".repeat(abbr.len()), &text[at.end..]);
    let kind = crate::edit::typing::smartkeys::parsed(language, &code, |root| {
        let node = root.descendant_for_byte_range(at.start, at.start + 1)?;
        Some(node.kind().to_owned())
    });
    match kind.as_deref() {
        Some("jsx_text") => return true,
        Some("identifier" | "statement_identifier" | "shorthand_property_identifier") => {}
        _ => return false,
    }
    let from = (at.start.saturating_sub(200)..).find(|i| text.is_char_boundary(*i)).unwrap_or(0);
    VALUE.is_match(&text[from..at.start])
        && (abbr.contains(['.', '#', '>', '+', '*', '^', '[', '{', ':'])
            || abbr.starts_with(|c: char| c.is_ascii_uppercase())
            || HTML_TAGS.contains(&format!(" {abbr} ")))
}

fn unit_offset(line: &str, units: usize) -> usize {
    let mut seen = 0;
    line.char_indices()
        .find(|(_, c)| {
            let here = seen >= units;
            seen += c.len_utf16();
            here
        })
        .map_or(line.len(), |(i, _)| i)
}

/// The abbreviation that ends at the caret `at`: its place in `text` and the snippet for it.
pub fn expand(language: &str, text: &str, at: usize, options: &Options) -> Option<(Range<usize>, String)> {
    if !options.enabled || !applies(language) {
        return None;
    }
    let start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let end = text[at..].find('\n').map_or(text.len(), |i| at + i);
    if text[start..at].trim().is_empty() {
        return None;
    }
    let jsx = ide_edit::jsxtags::is_jsx(language);
    let syntax = if jsx { Syntax::Markup("jsx") } else { syntax_at(language, &text[..at])? };
    let (kind, name) = match syntax {
        Syntax::Markup(name) => ("markup", name),
        Syntax::Stylesheet(name) => ("stylesheet", name),
    };
    let line = &text[start..end];
    let col = text[start..at].encode_utf16().count();
    let request = json!({ "line": line, "col": col, "type": kind, "syntax": name, "unknown": options.expand_unknown });
    let found = call("expand", request);
    let place = |key: &str| Some(start + unit_offset(line, found[key].as_u64()? as usize));
    let range = place("from")?..place("to")?;
    if jsx && !is_jsx_place(language, text, range.clone()) {
        return None;
    }
    Some((range, found["snippet"].as_str()?.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HTML: Option<Syntax> = Some(Syntax::Markup("html"));

    fn expanded(language: &str, marked: &str, options: &Options) -> Option<String> {
        let at = marked.find('|').unwrap();
        let text = marked.replacen('|', "", 1);
        let (range, snippet) = expand(language, &text, at, options)?;
        Some(format!("{}{snippet}{}", &text[..range.start], &text[range.end..]))
    }

    #[test]
    fn markup_expands_in_text_not_in_tags_comments_scripts_or_template_code() {
        for (language, before) in [
            ("html", "<body>\n  ul>li"),
            ("html", "<script></script>\ndiv"),
            ("django-html", "{% block content %}\n  ul>li"),
            ("django-html", "<a href=\"{% url \"home\" %}\">x</a>\nnav"),
            ("gohtml", "{{ range .Items }}\n  ul>li"),
            ("vue", "<template>\n  ul>li"),
        ] {
            assert_eq!(syntax_at(language, before), HTML, "{language}: {before}");
        }
        for (language, before) in [
            ("html", "<div cla"),
            ("html", "<!-- div"),
            ("html", "<script>\n  foo"),
            ("typescript", "div"),
            ("django-html", "{% if user"),
            ("django-html", "{{ value|date"),
            ("django-html", "{# note"),
            ("gohtml", "{{ .Name | prin"),
            ("jinja", "server {\n    listen"),
            ("html", "<style>\n.a"),
        ] {
            assert_eq!(syntax_at(language, before), None, "{language}: {before}");
        }
    }

    #[test]
    fn stylesheets_expand_inside_rules() {
        assert_eq!(syntax_at("css", ".a {\n  m10"), Some(Syntax::Stylesheet("css")));
        assert_eq!(syntax_at("css", "m10"), None);
        assert_eq!(syntax_at("css", ".a { /* m10"), None);
        assert_eq!(syntax_at("html", "<style lang=\"scss\">\n.a { p5"), Some(Syntax::Stylesheet("scss")));
        assert_eq!(syntax_at("sass", ".a\n  m10"), Some(Syntax::Stylesheet("sass")));
        assert_eq!(syntax_at("sass", "m10"), None);
    }

    #[test]
    fn abbreviations_become_snippets_with_tab_stops() {
        let on = Options::default();
        let html = |marked: &str| expanded("html", marked, &on);
        assert_eq!(
            html("  ul>li.item*2|").unwrap(),
            "  <ul>\n\t<li class=\"item\">${1}</li>\n\t<li class=\"item\">${2}</li>\n</ul>"
        );
        assert_eq!(html("a|").unwrap(), "<a href=\"${1}\">${2}</a>");
        assert_eq!(html("p{\\$x}|").unwrap(), "<p>\\$x</p>");
        assert_eq!(html("<p>\u{442}\u{1f600}</p>b|").unwrap(), "<p>\u{442}\u{1f600}</p><b>${1}</b>");
        assert_eq!(html("12|"), None);
        assert_eq!(html("p*99999999|"), None);
        assert_eq!(html("  |"), None);
        assert_eq!(expanded("css", ".a { m10| }", &on).unwrap(), ".a { margin: 10px; }");
        assert_eq!(expanded("html", "b|", &Options { enabled: false, ..on }), None);
    }

    #[test]
    fn a_long_running_abbreviation_is_given_up_and_the_engine_goes_on() {
        let started = Instant::now();
        assert_eq!(expanded("html", "lorem99999999|", &Options::default()), None);
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(expanded("html", "b|", &Options::default()).unwrap(), "<b>${1}</b>");
    }

    #[test]
    fn unknown_css_properties_expand_as_written_unless_turned_off() {
        let css = |abbr: &str, unknown| {
            let options = Options { expand_unknown: unknown, ..Options::default() };
            expanded("css", &format!("a{{{abbr}|"), &options).map(|t| t[2..].to_owned())
        };
        assert_eq!(css("foo-bar", true).unwrap(), "foo: bar;");
        assert_eq!(css("xyz", true).unwrap(), "xyz: ${0};");
        for unknown in ["foo-bar", "x", "xyz"] {
            assert_eq!(css(unknown, false), None, "{unknown}");
        }
        assert_eq!(css("margin", false).unwrap(), "margin: ${0};");
        assert_eq!(css("p10", false).unwrap(), "padding: 10px;");
        assert!(css("background-color", false).is_some());
    }

    #[test]
    fn jsx_expands_among_children_and_as_a_returned_element() {
        let jsx = |marked: &str| expanded("typescriptreact", marked, &Options::default());
        assert_eq!(
            jsx("const a = <div>.card|</div>;").unwrap(),
            "const a = <div><div className=\"card\">${1}</div></div>;"
        );
        assert_eq!(jsx("const a = <div>ul>li*2|</div>;").unwrap().matches("<li>").count(), 2);
        assert_eq!(jsx("function A() {\n  return (div.a|)\n}").unwrap().matches("className").count(), 1);
        assert_eq!(jsx("const f = () => img|;").unwrap(), "const f = () => <img src=\"${1}\" alt=\"${2}\" />;");
        for code in
            ["const f = () => value|;", "return total|", "foo.bar|", "const s = \"div|\";", "// div|", "x = a>b|"]
        {
            assert_eq!(jsx(code), None, "{code}");
        }
    }

    #[test]
    fn options_are_read_from_what_the_web_app_wrote() {
        let options = Options::parse(Some(r#"{"enabled":false,"expandKey":"Enter","expandUnknown":false}"#));
        assert_eq!(options, Options { enabled: false, expand_key: Key::Enter, expand_unknown: false });
        assert_eq!(Options::parse(Some(&options.text())), options);
        assert_eq!(Options::parse(None), Options::default());
    }
}
