//! The nesting order only changes the presentation of a single directory.
//! In particular, a parent is still a file, and operations never include its visual children.
use std::collections::HashMap;

pub type Rules = Vec<(String, String)>;

/// `parent=child; child` rows, one per line or separated by commas.
pub fn parse(input: &str) -> Option<Rules> {
    let valid = |s: &str| s.len() > 1 && s.starts_with(['.', '_']) && !s.contains(['/', '\\', '=', ' ']);
    let mut rules = Rules::new();
    for row in input.split([',', '\n']).map(str::trim).filter(|row| !row.is_empty()) {
        let (parent, children) = row.split_once('=')?;
        let parent = parent.trim();
        for child in children.split(';').map(str::trim) {
            if !valid(parent) || parent.contains('*') || !valid(child) || parent == child {
                return None;
            }
            rules.push((parent.into(), child.into()));
        }
    }
    Some(rules)
}

/// What [`parse`] reads: a row for each run of rules with the same parent. The order of the rules stays, as it decides
/// which of two parents takes a file.
pub fn rows(rules: &Rules) -> String {
    let mut out = String::new();
    let mut last = None;
    for (parent, child) in rules {
        if last == Some(parent) {
            out.push_str("; ");
        } else {
            if last.is_some() {
                out.push('\n');
            }
            out.push_str(parent);
            out.push('=');
        }
        out.push_str(child);
        last = Some(parent);
    }
    out
}

/// What TypeScript, Sass / Less and minifiers write next to a source file. In order: a source file takes its whole
/// output before the output's own files nest under a script, and a minified file goes under its script before it can
/// take its own source map.
/// Tests are not among them: they are written by hand, so they stay in sight.
const GENERATED: &[(&str, &[&str])] = &[
    (".tsx", &[".jsx", ".jsx.map", ".js", ".js.map", ".d.ts", ".d.ts.map", ".min.js", ".min.js.map"]),
    (".ts", &[".js", ".js.map", ".d.ts", ".d.ts.map", ".min.js", ".min.js.map"]),
    (".mts", &[".mjs", ".mjs.map", ".d.mts", ".d.mts.map"]),
    (".cts", &[".cjs", ".cjs.map", ".d.cts", ".d.cts.map"]),
    (".js", &[".min.js", ".min.js.map", ".js.map", ".d.ts", ".d.ts.map"]),
    (".scss", &[".css", ".css.map", ".min.css", ".min.css.map"]),
    (".sass", &[".css", ".css.map", ".min.css", ".min.css.map"]),
    (".less", &[".css", ".css.map", ".min.css", ".min.css.map"]),
    (".css", &[".min.css", ".min.css.map", ".css.map"]),
];

/// The rules until the user saves others: compiled and minified files.
pub fn defaults() -> Rules {
    GENERATED.iter().flat_map(|(p, list)| list.iter().map(|c| ((*p).to_owned(), (*c).to_owned()))).collect()
}

/// Whether `rules` are what the versions before [`defaults`] had until the user saved others.
pub fn former_defaults(rules: &Rules) -> bool {
    parse(".js=.js.map, .css=.css.map").as_ref() == Some(rules)
}

/// The rules for compiled and minified files, then those of `rules` that are not among them.
pub fn with_generated(rules: &Rules) -> Rules {
    let mut out = defaults();
    let own: Rules = rules.iter().filter(|r| !out.contains(r)).cloned().collect();
    out.extend(own);
    out
}

/// What can be left of `name` without the child suffix, longest first. A `*` in it matches any characters, so it can start
/// at several places: `Button.dark.stories.tsx` is `Button.dark` or `Button` for `.*.tsx`.
fn stems<'a>(name: &'a str, suffix: &str) -> Vec<&'a str> {
    let Some((parts, tail)) = suffix.rsplit_once('*') else {
        return name.strip_suffix(suffix).into_iter().collect();
    };
    let Some(body) = name.strip_suffix(tail) else { return Vec::new() };
    let mut parts = parts.split('*');
    let first = parts.next().unwrap_or_default();
    let matches = |rest: &str| {
        rest.strip_prefix(first)
            .and_then(|rest| parts.clone().try_fold(rest, |rest, part| Some(&rest[rest.find(part)? + part.len()..])))
            .is_some()
    };
    body.char_indices().rev().filter(|&(i, _)| i > 0 && matches(&body[i..])).map(|(i, _)| &name[..i]).collect()
}

/// Pairs of (source row, extra indent). Directory rows are None.
/// A malformed cycle is left flat, so even hand-edited rules cannot hide files.
pub fn order(names: &[Option<&str>], rules: &Rules) -> Vec<(usize, usize)> {
    let files: HashMap<_, _> = names.iter().enumerate().filter_map(|(i, n)| Some(((*n)?, i))).collect();
    let mut children = vec![Vec::new(); names.len()];
    let mut roots = Vec::new();
    for (i, name) in names.iter().enumerate() {
        let parent = name.and_then(|name| {
            rules.iter().find_map(|(p, c)| {
                stems(name, c)
                    .into_iter()
                    .find_map(|stem| files.get(format!("{stem}{p}").as_str()).copied().filter(|&j| j != i))
            })
        });
        match parent {
            Some(j) => children[j].push(i),
            None => roots.push((i, 0)),
        }
    }
    let mut stack = roots.into_iter().rev().collect::<Vec<_>>();
    let mut result = Vec::with_capacity(names.len());
    let mut seen = vec![false; names.len()];
    while let Some((i, depth)) = stack.pop() {
        result.push((i, depth));
        seen[i] = true;
        stack.extend(children[i].iter().rev().map(|&j| (j, depth + 1)));
    }
    result.extend(seen.iter().enumerate().filter_map(|(i, &s)| (!s).then_some((i, 0))));
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn visible_siblings_only_and_orphans_stay_visible() {
        let rules = parse(".js=.js.map, .ts=.js").unwrap();
        let names = [Some("app.js.map"), None, Some("app.ts"), Some("app.js"), Some("other.js.map")];
        assert_eq!(order(&names, &rules), [(1, 0), (2, 0), (3, 1), (0, 2), (4, 0)]);
        assert_eq!(order(&names[..3], &rules), [(0, 0), (1, 0), (2, 0)]);
        assert_eq!(order(&names, &vec![]), [(0, 0), (1, 0), (2, 0), (3, 0), (4, 0)]);
    }
    #[test]
    fn compiled_and_minified_files_nest_under_their_source() {
        let rules = with_generated(&parse(".js=.js.map, .proto=.pb").unwrap());
        assert_eq!(rules.iter().filter(|r| r.0 == ".js" && r.1 == ".js.map").count(), 1);
        assert_eq!(rules.last().unwrap().0, ".proto", "the user's own rules stay");
        assert_eq!(parse(&rows(&rules)).as_ref(), Some(&rules), "the dialog can save them");
        let names =
            ["app.d.ts", "app.js", "app.js.map", "app.min.js", "app.ts", "lib.js", "lib.min.js", "lib.min.js.map"];
        let nested = [(4, 0), (0, 1), (1, 1), (2, 1), (3, 1), (5, 0), (6, 1), (7, 1)];
        assert_eq!(order(&names.map(Some), &rules), nested);
        assert_eq!(order(&["a.css", "a.css.map", "a.scss"].map(Some), &rules), [(2, 0), (0, 1), (1, 1)]);
        assert_eq!(order(&["m.go", "m_test.go"].map(Some), &rules), [(0, 0), (1, 0)], "tests are not added");
        let own = with_generated(&parse(".go=_test.go").unwrap());
        assert_eq!(order(&["m.go", "m_test.go"].map(Some), &own), [(0, 0), (1, 1)], "unless the user has them");
    }
    #[test]
    fn what_is_built_from_a_source_nests_under_it_by_default() {
        for (source, built) in [
            ("a.ts", &["a.d.ts", "a.d.ts.map", "a.js", "a.js.map"][..]),
            ("a.tsx", &["a.d.ts", "a.js", "a.js.map"]),
            ("a.mts", &["a.d.mts", "a.mjs", "a.mjs.map"]),
            ("a.cts", &["a.cjs", "a.cjs.map", "a.d.cts"]),
            ("a.js", &["a.d.ts", "a.js.map", "a.min.js", "a.min.js.map"]),
            ("a.scss", &["a.css", "a.css.map", "a.min.css"]),
        ] {
            let mut names: Vec<_> = built.iter().copied().chain([source]).collect();
            names.sort_unstable();
            let shown = order(&names.iter().copied().map(Some).collect::<Vec<_>>(), &defaults());
            let shown: Vec<_> = shown.into_iter().map(|(i, depth)| (names[i], depth)).collect();
            let wanted: Vec<_> = std::iter::once((source, 0)).chain(built.iter().map(|b| (*b, 1))).collect();
            assert_eq!(shown, wanted, "{source}");
        }
        assert_eq!(order(&["m.go", "m_test.go"].map(Some), &defaults()), [(0, 0), (1, 0)], "tests stay in sight");
    }
    #[test]
    fn a_row_holds_every_child_of_its_parent() {
        let rules = parse(".ts=.js; .d.ts, .css=.css.map\n\n.go=_test.go\n").unwrap();
        let pair = |p: &str, c: &str| (p.to_owned(), c.to_owned());
        let wanted = [pair(".ts", ".js"), pair(".ts", ".d.ts"), pair(".css", ".css.map"), pair(".go", "_test.go")];
        assert_eq!(rules, wanted);
        assert_eq!(rows(&rules), ".ts=.js; .d.ts\n.css=.css.map\n.go=_test.go");
        assert_eq!(rows(&defaults()).lines().filter(|l| l.starts_with(".ts=")).count(), 1);
        assert_eq!(parse(&rows(&defaults())), Some(defaults()));
        // The order counts, so the rules of one parent that stand apart stay apart.
        let apart = parse(".ts=.js, .js=.js.map, .ts=.d.ts").unwrap();
        assert_eq!(parse(&rows(&apart)), Some(apart));
        assert_eq!(parse(" \n"), Some(Rules::new()), "no rules");
        assert!(parse(".ts=.js;").is_none());
        assert!(former_defaults(&parse(".js=.js.map, .css=.css.map").unwrap()));
    }
    #[test]
    fn a_star_in_the_child_suffix_matches_any_characters() {
        let rules = parse(".tsx=.*.tsx").unwrap();
        let names = ["Button.dark.stories.tsx", "Button.dark.tsx", "Button.tsx", "Card.tsx", "Card.test.ts"].map(Some);
        assert_eq!(order(&names, &rules), [(2, 0), (1, 1), (0, 2), (3, 0), (4, 0)]);
        let without = [names[0], names[2]];
        assert_eq!(order(&without, &rules), [(1, 0), (0, 1)], "the closest name that is there");
        assert_eq!(stems("a.x.b.c", ".*.*c"), ["a.x", "a"]);
        assert_eq!(order(&[Some("a.tsx")], &parse(".tsx=.*").unwrap()), [(0, 0)], "never under itself");
        assert!(parse(".*.ts=.js").is_none(), "only the child takes a star");
    }
    #[test]
    fn bad_rules_and_cycles_cannot_hide_a_sibling() {
        assert!(parse(".js=../file").is_none());
        let rules = parse(".js=.ts, .ts=.js").unwrap();
        assert_eq!(order(&[Some("x.js"), Some("x.ts")], &rules), [(0, 0), (1, 0)]);
    }
}
