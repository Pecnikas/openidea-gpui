//! Inspections that need only the text of a file and its syntax tree, no language server, with their quick fixes.
//!
//! One file per language; [`rules`] lists which checks a language has. A check reads an [`Ask`] and pushes what it
//! finds. `ide-gpui` (`textinspect.rs`) shows whatever is found and offers the fixes, so adding an inspection takes
//! a check, a line here, its row in `ide-gpui`'s `inspections.rs` and its texts in `data/ru.json`.

use super::intentions::{Ask, Intention, IntentionStyle};
use super::{LanguageId, Syntax, parse};
use std::borrow::Cow;
use std::ops::Range;

mod html;
mod javascript;
mod kotlin;
mod php;
mod php_modern;
mod php_statements;
mod regexp;
mod rust;
mod yaml;

pub(super) use kotlin::without_contexts;
pub(super) use php::has_comment;
pub(super) use php_modern::is_pure;

/// Longer texts are not inspected: they are read again after each edit.
const MAX_TEXT: usize = 1_000_000;

/// One problem and what mends it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    /// The inspection, as `ide-gpui`'s `inspections.rs` names its producer.
    pub producer: &'static str,
    /// In bytes of the text.
    pub range: Range<usize>,
    /// Where the caret gets its fixes.
    pub reach: Range<usize>,
    /// In English, translated like the title of an [`Intention`].
    pub message: Cow<'static, str>,
    pub values: Vec<(&'static str, String)>,
    pub fixes: Vec<Intention>,
}

pub struct Rule {
    pub producer: &'static str,
    /// Its fix is an action at the caret as well, also while the inspection is off.
    pub at_caret: bool,
    find: fn(&Ask, &mut Vec<Finding>),
}

const fn rule(producer: &'static str, find: fn(&Ask, &mut Vec<Finding>)) -> Rule {
    Rule { producer, at_caret: false, find }
}

const fn at_caret(producer: &'static str, find: fn(&Ask, &mut Vec<Finding>)) -> Rule {
    Rule { producer, at_caret: true, find }
}

const JAVASCRIPT: &[Rule] = &[
    at_caret("js-shorthand-object-property", javascript::shorthand_property),
    at_caret("js-operator-assignment", javascript::operator_assignment),
    at_caret("js-arrow-function-braces", javascript::arrow_function_braces),
    at_caret("js-string-concatenation-template", javascript::string_concatenation),
    rule("regexp-duplicate-alternation-branch", regexp::duplicate_branch),
];

const PHP: &[Rule] = &[
    rule("php-unnecessary-stop-statement", php::unnecessary_stop),
    rule("php-traditional-array-literal", php::traditional_array),
    rule("php-unnecessary-double-quotes", php::unnecessary_double_quotes),
    rule("php-isset-nested-access", php::nested_isset),
    rule("php-array-push-single-element", php::array_push),
    at_caret("php-unnecessary-else-branch", php::unnecessary_else),
    at_caret("php-void-return-value", php_statements::void_return),
    at_caret("php-switch-match", php_statements::switch_match),
    at_caret("php-str-functions", php_modern::str_functions),
    at_caret("php-dirname-file", php_modern::dirname_file),
    at_caret("php-isset-coalesce", php_modern::isset_coalesce),
    at_caret("php-is-null", php_modern::is_null),
    at_caret("php-get-class", php_modern::get_class),
    at_caret("php-type-cast", php_modern::type_cast),
    at_caret("php-combined-assignment", php_modern::combined_assignment),
    at_caret("php-alias-function", php_modern::alias_function),
    at_caret("php-short-ternary", php_modern::short_ternary),
    at_caret("php-redundant-cast", php_modern::redundant_cast),
    at_caret("php-static-closure", php_modern::static_closure),
    at_caret("php-nullsafe", php_modern::nullsafe),
    at_caret("php-first-class-callable", php_modern::first_class_callable),
    at_caret("php-implode-order", php_modern::implode_order),
];

const HTML: &[Rule] = &[
    rule("html-required-alt-attribute", html::required_alt),
    rule("html-extra-closing-tag", html::extra_closing_tag),
    rule("html-required-title-element", html::required_title),
    rule("html-empty-self-closing-tag", html::empty_self_closing),
];

const YAML: &[Rule] =
    &[rule("yaml-recursive-alias", yaml::recursive_alias), rule("yaml-incompatible-types", yaml::incompatible_types)];

const KOTLIN: &[Rule] = &[
    rule("kotlin-throw-in-raise", kotlin::throw_in_raise),
    rule("kotlin-unused-either", kotlin::unused_either),
    rule("kotlin-blocking-in-coroutine", kotlin::blocking),
    rule("kotlin-hardcoded-secret", kotlin::secret),
    rule("ktor-path-parameter", kotlin::path_parameter),
];

const RUST: &[Rule] =
    &[rule("rust-blocking-in-async", rust::blocking), rule("rust-blocking-files-in-async", rust::blocking_files)];

fn rules(lang: &str) -> &'static [Rule] {
    match lang {
        "javascript" | "javascriptreact" | "typescript" | "typescriptreact" | "vue" | "svelte" => JAVASCRIPT,
        "php" => PHP,
        "html" => HTML,
        "yaml" => YAML,
        "kotlin" => KOTLIN,
        "rust" => RUST,
        _ => &[],
    }
}

/// One fix that makes `edits` and leaves the caret at `caret` of the edited text.
fn fixed(title: impl Into<Cow<'static, str>>, edits: Vec<(Range<usize>, String)>, caret: usize) -> Vec<Intention> {
    vec![Intention { title: title.into(), values: Vec::new(), edits, select: caret..caret, also: None, copy: None }]
}

impl Syntax {
    /// The inspections `lang` has.
    pub fn inspection_rules(&self, lang: &LanguageId) -> &'static [Rule] {
        rules(lang.as_str())
    }

    /// What the inspections `on` says yes to find in `text`, in the order of the text.
    pub fn inspections(
        &self,
        lang: &LanguageId,
        text: &str,
        style: &IntentionStyle,
        on: impl Fn(&Rule) -> bool,
    ) -> Vec<Finding> {
        let mut found = Vec::new();
        let rules: Vec<&Rule> = rules(lang.as_str()).iter().filter(|r| on(r)).collect();
        if rules.is_empty() || text.len() > MAX_TEXT {
            return found;
        }
        let grammar = self.grammar(lang).or_else(|| self.web_grammar(lang));
        let tree = grammar.and_then(|g| parse(&g.language, text, None));
        let ask = Ask { lang: lang.as_str(), text, selection: 0..0, style, syntax: self, tree: tree.as_ref() };
        for rule in rules {
            (rule.find)(&ask, &mut found);
        }
        found.sort_by_key(|f| (f.range.start, f.range.end));
        found
    }
}

/// Those of `found` whose fixes are for `range`: of each inspection the innermost around a caret; for a selection or
/// the range of a problem those that are exactly there, else in it, else those it touches.
pub fn findings_at(found: Vec<Finding>, range: &Range<usize>) -> Vec<Finding> {
    let rank = |f: &Finding| match (&f.range, &f.reach) {
        (r, _) if r == range => Some(0),
        (r, _) if !range.is_empty() && range.start <= r.start && r.end <= range.end => Some(1),
        (_, r) if r.start <= range.end && range.start <= r.end => Some(2 + if range.is_empty() { r.len() } else { 0 }),
        _ => None,
    };
    let best = |producer: &str| found.iter().filter(|f| f.producer == producer).filter_map(rank).min();
    let kept: Vec<bool> = found.iter().map(|f| rank(f).is_some_and(|r| best(f.producer) == Some(r))).collect();
    found.into_iter().zip(kept).filter_map(|(f, kept)| kept.then_some(f)).collect()
}

#[cfg(test)]
mod testing {
    use super::*;

    /// What `producer` finds in `text`: the message, the text it is on, and the text after the first fix with `|` at
    /// the caret.
    pub fn check(lang: &str, producer: &str, text: &str) -> Vec<(String, String, Option<String>)> {
        thread_local!(static SYNTAX: Syntax = Syntax::new());
        let style = IntentionStyle { unit: "  ".into(), ..Default::default() };
        let found = SYNTAX.with(|s| s.inspections(&LanguageId::new(lang), text, &style, |r| r.producer == producer));
        let after = |f: &Finding| {
            let fix = f.fixes.first()?;
            let mut out = text.to_owned();
            for (range, insert) in fix.edits.iter().rev() {
                out.replace_range(range.clone(), insert);
            }
            out.insert(fix.select.start, '|');
            Some(out)
        };
        let message = |f: &Finding| {
            f.values.iter().fold(f.message.to_string(), |m, (name, value)| m.replace(&format!("{{{name}}}"), value))
        };
        found.iter().map(|f| (message(f), text[f.range.clone()].to_owned(), after(f))).collect()
    }

    /// The texts after the first fix of each problem, without the caret.
    pub fn fixes(lang: &str, producer: &str, text: &str) -> Vec<String> {
        check(lang, producer, text).into_iter().filter_map(|(_, _, after)| Some(after?.replace('|', ""))).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::single_range_in_vec_init)]
    fn a_caret_gets_the_innermost_fix_and_a_problem_its_own() {
        let finding = |range: Range<usize>| {
            let reach = range.clone();
            Finding { producer: "a", range, reach, message: "m".into(), values: Vec::new(), fixes: Vec::new() }
        };
        let all = vec![finding(0..30), finding(5..10), finding(12..14)];
        let at = |range| findings_at(all.clone(), &range).into_iter().map(|f| f.range).collect::<Vec<_>>();
        assert_eq!(at(7..7), vec![Range { start: 5, end: 10 }]);
        assert_eq!(at(20..20), vec![Range { start: 0, end: 30 }]);
        assert_eq!(at(0..30), vec![Range { start: 0, end: 30 }]);
        assert_eq!(at(4..15), [5..10, 12..14]);
        assert!(at(31..40).is_empty());
    }
}
