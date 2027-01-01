//! Block tags of Svelte components and of Twig and Jinja2 templates: finishing `{#if a}` or `{% if a %}` adds the end tag when the
//! file lacks one, typing that by hand replaces the added one, and Enter between the two opens a line. In Svelte `{/`
//! is completed to the closing tag of the innermost block that lacks one.

use crate::edit::actions::{Out, Sel};
use crate::edit::editor::DocView;
use gpui_kit::{Context, Window};

mod svelte;
mod template;

pub(crate) use svelte::ranges as svelte_expressions;

pub fn applies(language: &str) -> bool {
    language == "svelte" || template::syntax(language).is_some()
}

/// A finished tag.
#[derive(Clone, Debug, PartialEq)]
struct Tag {
    from: usize,
    to: usize,
    kind: Kind,
    /// Without the `end` of a template's end tags.
    name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Open,
    /// `{:else}`, `{% else %}`.
    Branch,
    Close,
    /// Neither: `{% include 'a.twig' %}`.
    Other,
}

fn tags(language: &str, text: &str) -> Vec<Tag> {
    match template::syntax(language) {
        Some(syntax) => syntax.tags(text),
        None => svelte::tags(text),
    }
}

/// Which tags belong together.
struct Pairs {
    /// The first branch of each block, or its end tag: indexes in the tags.
    next_of: Vec<Option<usize>>,
    /// The blocks still open at the end.
    open: Vec<usize>,
    /// How many tags have no pair or, for a branch, no block.
    errors: usize,
}

fn pair(language: &str, tags: &[Tag]) -> Pairs {
    let syntax = template::syntax(language);
    let branches = |block: &str, name: &str| {
        syntax.map_or_else(|| svelte::has_branch(block, name), |s| (s.has_branch)(block, name))
    };
    let (mut next_of, mut open, mut errors) = (vec![None; tags.len()], Vec::<usize>::new(), 0);
    for (i, tag) in tags.iter().enumerate() {
        let block = match tag.kind {
            Kind::Open => {
                open.push(i);
                continue;
            }
            Kind::Other => continue,
            Kind::Branch => open.len().checked_sub(1).filter(|at| branches(&tags[open[*at]].name, &tag.name)),
            // The blocks opened inside a closed one and still open end with it.
            Kind::Close => open.iter().rposition(|block| tags[*block].name == tag.name),
        };
        let Some(at) = block else {
            errors += 1;
            continue;
        };
        next_of[open[at]].get_or_insert(i);
        if tag.kind == Kind::Close {
            errors += open.len() - at - 1;
            open.truncate(at);
        }
    }
    errors += open.len();
    Pairs { next_of, open, errors }
}

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |i| i + 1)
}

fn line_end(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |i| at + i)
}

fn indent_at(text: &str, at: usize) -> &str {
    let line = &text[line_start(text, at)..line_end(text, at)];
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

fn is_blank(text: &str, from: usize, to: usize) -> bool {
    text[from..to].trim().is_empty()
}

/// Whether the block that `tags[index]` opens lacks its end tag.
fn lacks_end(language: &str, text: &str, tags: &[Tag], index: usize) -> bool {
    let tag = &tags[index];
    let pairs = pair(language, tags);
    // The next branch or end tag is this block's on the same line, or on its own line and indented as the block is, even
    // when a block around it isn't closed. Two blocks opened on the line can't be told apart so.
    let line = line_start(text, tag.from);
    let beside = pair(language, &tags[..index]).open.iter().any(|i| tags[*i].name == tag.name && tags[*i].from >= line);
    if let Some(next) = pairs.next_of[index].map(|i| &tags[i]).filter(|_| language == "svelte" && !beside) {
        if next.to <= line_end(text, tag.from) {
            return false;
        }
        let own_line = is_blank(text, line_start(text, next.from), next.from);
        let aligned = own_line && indent_at(text, next.from) == indent_at(text, tag.from);
        if aligned && !is_blank(text, tag.to, next.from) {
            return false;
        }
    }
    // Else they may be an outer block's, so the whole file decides.
    let mut closed = tags.to_vec();
    closed.insert(index + 1, Tag { from: tag.to, to: tag.to, kind: Kind::Close, name: tag.name.clone() });
    pair(language, &closed).errors < pairs.errors
}

/// The edit for `typed` at `caret`, which `steps` over the character there or is inserted.
pub fn typed(language: &str, text: &str, caret: usize, typed: char, steps: bool) -> Option<Out> {
    let before = &text[..caret];
    let applies = match typed {
        '}' => language == "svelte" || before.ends_with('%'),
        '/' => language == "svelte" && before.ends_with('{'),
        _ => false,
    };
    if !applies || !self::applies(language) {
        return None;
    }
    let insert = if steps { String::new() } else { typed.to_string() };
    let doc = format!("{before}{insert}{}", &text[caret..]);
    let head = caret + 1;
    // Where a place at or after `head` is in the text before the edit.
    let old = |at: usize| at - insert.len();
    if typed == '/' {
        let (indent, rest, name) = svelte::complete(&doc, head)?;
        let start = line_start(text, caret);
        let own = indent.as_ref().filter(|indent| text[start..caret - 1] != ***indent);
        let mut edits = vec![(old(head)..old(head), format!("{insert}{name}{rest}"))];
        let mut to = head + name.len() + 1;
        if let Some(indent) = own {
            edits.insert(0, (start..caret - 1, indent.clone()));
            to = to + indent.len() - (caret - 1 - start);
        }
        return Some(Out { edits, sels: vec![Sel::caret(to)] });
    }
    let tags = tags(language, &doc);
    let index = tags.iter().position(|t| t.to == head)?;
    let (tag, next) = (&tags[index], tags.get(index + 1));
    match tag.kind {
        Kind::Open => {
            let syntax = template::syntax(language);
            // A raw block doesn't nest: with another start before the end tag, that one is the other block's.
            let before_next = &doc[head..next.map_or(doc.len(), |n| n.from)];
            let raw = syntax.is_some_and(|s| tag.name == s.raw && s.has_raw(before_next));
            if !raw && !lacks_end(language, &doc, &tags, index) {
                return None;
            }
            let end = match syntax {
                Some(syntax) => syntax.end_of(&doc[tag.from..], &tag.name),
                None => format!("{{/{}}}", tag.name),
            };
            Some(Out { edits: vec![(old(head)..old(head), format!("{insert}{end}"))], sels: vec![Sel::caret(head)] })
        }
        Kind::Close => {
            let next = next.filter(|n| n.kind == Kind::Close && n.name == tag.name)?;
            let mut without = tags.clone();
            without.remove(index);
            let spare = pair(language, &without).errors < pair(language, &tags).errors;
            if !spare || !is_blank(&doc, head, next.from) {
                return None;
            }
            let (line, next_line) = (line_start(&doc, tag.from), line_start(&doc, next.from));
            if next_line > line && is_blank(&doc, line, tag.from) {
                // The added one has a line of its own, at the block's indentation: the caret goes there.
                let caret = line + next.to - next_line;
                return Some(Out { edits: vec![(line..old(next_line), String::new())], sels: vec![Sel::caret(caret)] });
            }
            Some(Out { edits: vec![(old(head)..old(next.to), insert.clone())], sels: vec![Sel::caret(head)] })
        }
        Kind::Branch | Kind::Other => None,
    }
}

/// Enter between a block's tag and its end tag: the caret gets an indented line of its own.
pub fn enter(language: &str, text: &str, caret: usize, unit: &str) -> Option<Out> {
    if !applies(language) || !text[..caret].ends_with('}') || !text[caret..].starts_with('{') {
        return None;
    }
    let tags = tags(language, text);
    let index = tags.iter().position(|t| t.to == caret)?;
    let (open, close) = (&tags[index], tags.get(index + 1)?);
    if open.kind != Kind::Open || close.kind != Kind::Close || close.from != caret || close.name != open.name {
        return None;
    }
    // A tag can take several lines: the block is indented as the first one.
    let indent = indent_at(text, open.from);
    let inner = format!("\n{indent}{unit}");
    let at = caret + inner.len();
    Some(Out { edits: vec![(caret..caret, format!("{inner}\n{indent}"))], sels: vec![Sel::caret(at)] })
}

fn caret_of(view: &DocView, cx: &Context<DocView>) -> Option<(String, usize)> {
    if view.read_only || !applies(&view.language) {
        return None;
    }
    let s = view.state.read(cx);
    let sels = crate::edit::actions::selections(s);
    (sels.len() == 1 && sels[0].anchor == sels[0].head).then(|| (s.text().to_string(), sels[0].head))
}

/// `ch` typed in the editor; false leaves it to the usual typing.
pub(crate) fn key(view: &mut DocView, ch: char, window: &mut Window, cx: &mut Context<DocView>) -> bool {
    if !matches!(ch, '}' | '/') {
        return false;
    }
    let Some((text, caret)) = caret_of(view, cx) else { return false };
    let steps = ch == '}' && view.state.read(cx).steps_over("}");
    let Some(out) = typed(&view.language, &text, caret, ch, steps) else { return false };
    if ch == '/' {
        let (text, to) = (crate::edit::actions::splice(&text, &out.edits), out.sels[0].head);
        view.closing.completes(to, &text[text[..to].rfind("{/").map_or(to, |i| i + 2)..to]);
    }
    view.state.update(cx, |s, cx| {
        s.dismiss_completion_overlay(cx);
        crate::edit::actions::apply(s, out, window, cx)
    });
    true
}

pub(crate) fn enter_key(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) -> bool {
    if view.snippet.is_some() || view.state.read(cx).completion_menu_state().open {
        return false;
    }
    let smart = crate::edit::actions::smart(view, |s| s.editor.smart_keys.smart_indent);
    let Some((text, caret)) = caret_of(view, cx).filter(|_| smart) else { return false };
    let Some(out) = enter(&view.language, &text, caret, &view.indent.unit()) else { return false };
    view.state.update(cx, |s, cx| crate::edit::actions::apply(s, out, window, cx));
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    /// Types `keys` at the `|` of `marked`, `\n` as Enter; no brackets are paired.
    fn after(language: &str, marked: &str, keys: &str) -> String {
        let mut caret = marked.find('|').unwrap();
        let mut text = marked.replacen('|', "", 1);
        for key in keys.chars() {
            let out = if key == '\n' {
                enter(language, &text, caret, "  ")
            } else {
                typed(language, &text, caret, key, key == '}' && text[caret..].starts_with('}'))
            };
            let plain = Out { edits: vec![(caret..caret, key.to_string())], sels: vec![Sel::caret(caret + 1)] };
            let out = out.unwrap_or(plain);
            text = crate::edit::actions::splice(&text, &out.edits);
            caret = out.sels[0].head;
        }
        format!("{}|{}", &text[..caret], &text[caret..])
    }

    fn all(language: &str, cases: &[(&str, &str, &str)]) {
        for (marked, keys, want) in cases {
            assert_eq!(after(language, marked, keys), *want, "{keys:?} typed in {marked:?}");
        }
    }

    #[test]
    fn a_finished_svelte_block_gets_its_closing_tag() {
        for (start, end) in [
            ("{#if a}", "{/if}"),
            ("{#each items as { id, name }, i (id)}", "{/each}"),
            ("{#await load({ id: 1 }) then value}", "{/await}"),
            ("{#key value}", "{/key}"),
            ("{#snippet row(item)}", "{/snippet}"),
        ] {
            assert_eq!(after("svelte", "<p>|</p>", start), format!("<p>{start}|{end}</p>"));
        }
        all(
            "svelte",
            &[
                ("{#if a|}", "}", "{#if a}|{/if}"),
                ("{#if a &&\n  b|", "}", "{#if a &&\n  b}|{/if}"),
                ("{#if a}\n  |\n{/if}", "{#if b}", "{#if a}\n  {#if b}|{/if}\n{/if}"),
                ("{#if a}|\n{/if}", "{#if b}", "{#if a}{#if b}|{/if}\n{/if}"),
                ("{#if a}\n|\n{/if}", "{#if b}", "{#if a}\n{#if b}|{/if}\n{/if}"),
                ("|\n<!-- {/if} -->", "{#if a}", "{#if a}|{/if}\n<!-- {/if} -->"),
                ("|\n{ /if/.test(v)}", "{#if a}", "{#if a}|{/if}\n{ /if/.test(v)}"),
            ],
        );
        for kept in [
            "{#if a|\n  x\n{/if}",
            "{#if a|\n  {#if b}x{/if}\n{:else}\n  y\n{/if}",
            "{#if x}\n<p/>\n{#if a|\n  y\n{/if}",
            "{#if x}\n<p>{#if a|y{/if}</p>",
            "{#if a|\n  x\n{:else}\n  y",
            "{#key k}\n  {#if b|\n    x\n  {:else}\n    y\n{/key}",
            "{#if has({ a |",
            "{value|",
            "{@render row()|",
            "{#unknown a|",
            "{#if a}\n{:else if b|\n{/if}",
            "<script>\n  // {#if a|\n</script>",
            "<!-- {#if a| -->",
            "<p class=\"{#if a|\"></p>",
        ] {
            assert_eq!(after("svelte", kept, "}"), kept.replace('|', "}|"));
        }
    }

    #[test]
    fn a_closing_tag_typed_by_hand_replaces_the_added_one() {
        all(
            "svelte",
            &[
                ("{#if a}x|{/if}", "{/if}", "{#if a}x{/if}|"),
                ("{#if a}\n  x\n  |{/if}", "{/if}", "{#if a}\n  x\n  {/if}|"),
                ("{#if a}x|\n{/if}", "{/if}", "{#if a}x{/if}|"),
                ("{#if a}\n  x\n  |\n{/if}", "{/if}", "{#if a}\n  x\n{/if}|"),
                ("{#if a}x{/if|{ /if/.test(v)}", "}", "{#if a}x{/if}|{ /if/.test(v)}"),
            ],
        );
    }

    #[test]
    fn a_slash_completes_the_closing_tag_in_svelte() {
        all(
            "svelte",
            &[
                ("{#each items as item}<p/>|", "{/", "{#each items as item}<p/>{/each}|"),
                ("{#key value}<p/>|<p/>", "{/", "{#key value}<p/>{/key}|<p/>"),
                ("{#if a}x{|}", "/", "{#if a}x{/if}|"),
                ("<div>\n  {#if a}\n    x\n    |\n</div>", "{/", "<div>\n  {#if a}\n    x\n  {/if}|\n</div>"),
                ("{#if a}\n  {#each b as c}\n  |\n{/if}", "{/", "{#if a}\n  {#each b as c}\n  {/each}|\n{/if}"),
                ("{#if a}{#if b}x|{/if}", "{/", "{#if a}{#if b}x{/if}|{/if}"),
                ("{#if a}\n  x\n{:else}\n  y\n|", "{/", "{#if a}\n  x\n{:else}\n  y\n{/if}|"),
            ],
        );
        for kept in [
            "{#if a}{|{/if}",
            "{#if a}\n  x\n  {|}\n{/if}",
            "{#if a}\n  {|}\n{:else}\n  y\n{/if}",
            "{#if x}\n<p/>\n  {#if a}\n    y\n    {|}\n  {/if}",
            "<p>{|</p>",
            "{#if a}x{/if}\n{|}",
            "{|}\n{#if a}",
            "{#if a}x{|if}",
            "{#if a}<script>const a = {|}</script>",
            "{#if a}<!-- {|} -->",
            "{#if a}<p title={|}></p>",
            "{#if a}<p title=\"{|}\"></p>",
            "{#if a}{\"{|}\"}",
            "{#if a}<p on:click={() => {|}}/>",
            "{#if a}{items.map(() => {|})}",
            "{#if a}{@const f = () => {|}}",
            "{#if a}x{b |}",
        ] {
            assert_eq!(after("svelte", kept, "/"), kept.replace('|', "/|"));
        }
    }

    #[test]
    fn a_finished_twig_block_tag_gets_its_end_tag() {
        for (tag, end) in [
            ("{% if a %}", "{% endif %}"),
            ("{% for a in b %}", "{% endfor %}"),
            ("{% block title %}", "{% endblock %}"),
            ("{% embed 'a.twig' with {a: 1} %}", "{% endembed %}"),
            ("{% set html %}", "{% endset %}"),
            ("{% trans %}", "{% endtrans %}"),
            ("{% verbatim %}", "{% endverbatim %}"),
            ("{%- if a -%}", "{%- endif %}"),
            ("{%~ if a %}", "{%~ endif %}"),
            ("{%if a%}", "{%endif%}"),
            ("{% if a % 2 %}", "{% endif %}"),
            ("{% if a == '%}' %}", "{% endif %}"),
        ] {
            assert_eq!(after("twig", "|", tag), format!("{tag}|{end}"));
        }
        for tag in [
            "{% set a = 1 %}",
            "{% set a, b = 1, 2 %}",
            "{% block title 'Home' %}",
            "{% trans 'Hello' %}",
            "{% include 'a.twig' %}",
            "{% nav item in items %}",
            "{% endif %}",
        ] {
            assert_eq!(after("twig", "|", tag), format!("{tag}|"));
        }
        let raw = "{% verbatim %}x{% endverbatim %}";
        all(
            "twig",
            &[
                ("{% if a\n  and b %|}", "}", "{% if a\n  and b %}|{% endif %}"),
                (
                    "{% if a %}|{% else %}{% endif %}",
                    "{% if b %}",
                    "{% if a %}{% if b %}|{% endif %}{% else %}{% endif %}",
                ),
                ("{% block a %}|{% endblock %}", "{% if b %}", "{% block a %}{% if b %}|{% endif %}{% endblock %}"),
                (
                    "|{# {% endif %} #}{% verbatim %}{% endif %}{% endverbatim %}",
                    "{% if b %}",
                    "{% if b %}|{% endif %}{# {% endif %} #}{% verbatim %}{% endif %}{% endverbatim %}",
                ),
                (&format!("|\n{raw}"), "{% verbatim %}", &format!("{{% verbatim %}}|{{% endverbatim %}}\n{raw}")),
                ("<a class=\"|\">", "{% if a %}", "<a class=\"{% if a %}|{% endif %}\">"),
                ("|", "{% if a %}{% endif %}", "{% if a %}{% endif %}|"),
                ("{% if a %}{% if b %}|{% endif %}", "{% endif %}", "{% if a %}{% if b %}{% endif %}|{% endif %}"),
            ],
        );
        for kept in [
            "{# {% if a %| #}",
            "{% if a %|x{% endif %}",
            "{% if a %|{% if b %}{% endif %}{% else %}{% endif %}",
            "{% if a %|{% for b in c %}{% endif %}",
            "{% if a %|x{% else %}y",
            "{% verbatim %|x{% endverbatim %}",
            "a %|",
        ] {
            assert_eq!(after("twig", kept, "}"), kept.replace('|', "}|"));
        }
    }

    #[test]
    fn a_finished_jinja_block_tag_gets_its_end_tag() {
        for (tag, end) in [
            ("{% if a %}", "{% endif %}"),
            ("{% for a in b if a recursive %}", "{% endfor %}"),
            ("{% block title scoped required %}", "{% endblock %}"),
            ("{% macro input(name, type='text') %}", "{% endmacro %}"),
            ("{% call(user) dump(users) %}", "{% endcall %}"),
            ("{% filter upper %}", "{% endfilter %}"),
            ("{% set html %}", "{% endset %}"),
            ("{% set a | replace('b', count=1) %}", "{% endset %}"),
            ("{% trans count=n %}", "{% endtrans %}"),
            ("{% with a = 1 %}", "{% endwith %}"),
            ("{% autoescape false %}", "{% endautoescape %}"),
            ("{% raw %}", "{% endraw %}"),
            ("{%- if a -%}", "{%- endif %}"),
            ("{%- raw -%}", "{% endraw %}"),
            ("{%+ if a %}", "{% endif %}"),
            ("{%if a%}", "{%endif%}"),
            ("{% if a % 2 %}", "{% endif %}"),
            ("{% if a == '%}' %}", "{% endif %}"),
        ] {
            for language in ["jinja", "jinja-html"] {
                assert_eq!(after(language, "|", tag), format!("{tag}|{end}"));
            }
        }
        for tag in [
            "{% set a = 1 %}",
            "{% set a, b = 1, 2 %}",
            "{% set ns.a = b | first %}",
            "{% include 'a.html' %}",
            "{% import 'a.html' as a %}",
            "{% do a.append(1) %}",
            "{% endif %}",
        ] {
            assert_eq!(after("jinja", "|", tag), format!("{tag}|"));
        }
        let raw = "{% raw %}x{% endraw %}";
        all(
            "jinja-html",
            &[
                ("{% if a\n  and b %|", "}", "{% if a\n  and b %}|{% endif %}"),
                (
                    "{% if a %}|{% else %}{% endif %}",
                    "{% if b %}",
                    "{% if a %}{% if b %}|{% endif %}{% else %}{% endif %}",
                ),
                (
                    "|{# {% endif %} #}{% raw %}{% endif %}{% endraw %}",
                    "{% if b %}",
                    "{% if b %}|{% endif %}{# {% endif %} #}{% raw %}{% endif %}{% endraw %}",
                ),
                (&format!("|\n{raw}"), "{% raw %}", &format!("{{% raw %}}|{{% endraw %}}\n{raw}")),
                ("<a class=\"|\">", "{% if a %}", "<a class=\"{% if a %}|{% endif %}\">"),
                ("|", "{% if a %}{% endif %}", "{% if a %}{% endif %}|"),
                ("{% if a %}{% if b %}|{% endif %}", "{% endif %}", "{% if a %}{% if b %}{% endif %}|{% endif %}"),
                ("a:\n  |", "{% if b %}\nx", "a:\n  {% if b %}\n    x|\n  {% endif %}"),
                ("{% for a in b\n|", "{% if a %}", "{% for a in b\n{% if a %}|{% endif %}"),
                ("{{ a\n|", "{% if a %}", "{{ a\n{% if a %}|{% endif %}"),
            ],
        );
        for kept in [
            "{# {% if a %| #}",
            "{# {% if a %|",
            "{% if a %|x{% endif %}",
            "{% if a %|{% for b in c %}{% endif %}",
            "{% if a %|x{% elif b %}y{% endif %}",
            "{% if a %|x{% else %}y",
            "{% trans %|a{% pluralize %}b{% endtrans %}",
            "{% raw %|{% if a %}{% endraw %}",
        ] {
            assert_eq!(after("jinja", kept, "}"), kept.replace('|', "}|"));
        }
        // Every start tag opens a line on Enter.
        for tag in ["{% if a not in b %}", "{%+ if a %}", "{% call a.b() %}", "{% raw %}"] {
            let name = tag.trim_start_matches(['{', '%', '+', ' ']).split([' ', '(']).next().unwrap();
            let end = format!("{{% end{name} %}}");
            assert_eq!(after("jinja", "|", &format!("{tag}\nx")), format!("{tag}\n  x|\n{end}"));
        }
        let kept = "{% block a %}{% include 'x' %}|{% endblock %}";
        assert_eq!(after("jinja", kept, "\n"), kept.replace('|', "\n|"));
    }

    #[test]
    fn enter_between_the_tags_opens_a_line() {
        all(
            "svelte",
            &[
                ("<div>\n  |\n</div>", "{#if a}\nx", "<div>\n  {#if a}\n    x|\n  {/if}\n</div>"),
                ("  {#if a &&\n    b}|{/if}", "\n", "  {#if a &&\n    b}\n    |\n  {/if}"),
                ("{#if a}x|{/if}", "\n", "{#if a}x\n|{/if}"),
                ("{a}|{b}", "\n", "{a}\n|{b}"),
            ],
        );
        let list = "<ul>\n  {% for a in b %}\n    x|\n  {% endfor %}\n</ul>";
        assert_eq!(after("twig", "<ul>\n  |\n</ul>", "{% for a in b %}\nx"), list);
    }
}
