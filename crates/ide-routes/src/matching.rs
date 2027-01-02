//! Whether the URL of a client call leads to a route, and how sure that is.

use super::source::is_word;

/// Around the name of a part of a string that is only known at run time.
pub(super) const HOLE: (char, char) = ('\u{1}', '\u{2}');

/// A part of a string only known at run time, under the last word of `name`.
pub(super) fn hole(name: &str) -> String {
    let name = name.rsplit('.').next().filter(|n| !n.is_empty() && n.bytes().all(is_word)).unwrap_or("value");
    format!("{}{name}{}", HOLE.0, HOLE.1)
}

pub(super) fn has_hole(text: &str) -> bool {
    text.contains(HOLE.0)
}

/// The text with its holes as `{name}`.
pub(super) fn shown(text: &str) -> String {
    text.replace(HOLE.0, "{").replace(HOLE.1, "}")
}

/// The path a client calls.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Called {
    pub segments: Vec<String>,
    /// Something unknown comes before it: `"$base/orders"`.
    pub open: bool,
    pub slash: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Fit {
    /// Nothing is left to a guess: the path is written out and the route has no wildcard.
    pub exact: bool,
    /// An unknown segment stands where the route has a literal one.
    pub guessed: bool,
}

enum Part<'r> {
    Literal(&'r str),
    /// `{name}` with what is around it, and whether it may be missing.
    Parameter(&'r str, &'r str, bool),
    Any,
    /// Zero or more segments, the first one starting so.
    Rest(&'r str),
    Regex(&'r str),
}

/// What two paths have in common so far.
#[derive(Clone, Copy)]
struct Meeting {
    literals: usize,
    fit: Fit,
}

/// How a call fits the path of a route; none unless a literal segment of both is the same (or both are `/`).
pub(super) fn fit(route: &str, called: &Called) -> Option<Fit> {
    let (parts, slash) = parts(route);
    let start = Meeting { literals: 0, fit: Fit { exact: !called.open, guessed: false } };
    if parts.is_empty() && called.segments.is_empty() && !called.open {
        return Some(start.fit);
    }
    // What comes before an open path may be any part of the route.
    let skips = if called.open { parts.len() } else { 0 };
    let met = (0..=skips).find_map(|skip| meet(&parts[skip..], &called.segments, start).filter(|m| m.literals > 0))?;
    // Ktor tells the two apart unless a plugin makes it ignore the slash.
    Some(Fit { exact: met.fit.exact && slash == called.slash, ..met.fit })
}

fn parts(route: &str) -> (Vec<Part<'_>>, bool) {
    let (plain, regex) = match route.find("/Regex(") {
        Some(at) => {
            let pattern = &route[at + "/Regex(".len()..];
            (&route[..at], Some(&pattern[..pattern.rfind(')').unwrap_or(pattern.len())]))
        }
        None => (route, None),
    };
    let part = |segment| {
        let Some((before, after)) = str::split_once(segment, '{').and_then(|(before, rest)| {
            let (name, after) = rest.rsplit_once('}')?;
            Some((before, (name, after)))
        }) else {
            return match segment {
                "*" => Part::Any,
                "**" => Part::Rest(""),
                _ => Part::Literal(segment),
            };
        };
        match after {
            (name, _) if name.ends_with("...") || name == "**" => Part::Rest(before),
            ("*", "") if before.is_empty() => Part::Any,
            (name, after) => Part::Parameter(before, after, name.ends_with('?')),
        }
    };
    let mut parts: Vec<Part> = plain.split('/').filter(|s| !s.is_empty()).map(part).collect();
    parts.extend(regex.map(Part::Regex));
    (parts, route.len() > 1 && route.ends_with('/'))
}

fn meet(parts: &[Part], segments: &[String], so_far: Meeting) -> Option<Meeting> {
    let Some((part, rest)) = parts.split_first() else { return segments.is_empty().then_some(so_far) };
    let loose = |met: Meeting| Meeting { fit: Fit { exact: false, ..met.fit }, ..met };
    match part {
        Part::Rest(prefix) => {
            let first = segments.first().map_or("", String::as_str);
            (rest.is_empty() && (has_hole(first) || first.starts_with(prefix))).then(|| loose(so_far))
        }
        Part::Regex(pattern) => {
            let path = segments.join("/");
            let known = !segments.iter().any(|s| has_hole(s));
            // A pattern this engine can't read may match.
            let differs = known
                && regex_lite::Regex::new(pattern)
                    .is_ok_and(|r| !r.is_match(&path) && !r.is_match(&format!("/{path}")));
            (!differs).then(|| loose(so_far))
        }
        Part::Parameter(_, _, true) if segments.is_empty() => meet(rest, segments, so_far),
        _ => {
            let (segment, more) = segments.split_first()?;
            let met = match part {
                Part::Literal(literal) if !has_hole(segment) => (decoded(segment) == decoded(literal))
                    .then_some(Meeting { literals: so_far.literals + 1, ..so_far })?,
                Part::Literal(literal) => {
                    let fit = Fit { exact: false, guessed: true };
                    fills(segment, literal).then_some(Meeting { fit, ..so_far })?
                }
                Part::Parameter(before, after, _) => {
                    let written = !(before.is_empty() && after.is_empty()) && !has_hole(segment);
                    let around = segment.len() > before.len() + after.len()
                        && segment.starts_with(before)
                        && segment.ends_with(after);
                    if !around && !has_hole(segment) {
                        return None;
                    }
                    let literals = so_far.literals + usize::from(written);
                    let met = Meeting { literals, ..so_far };
                    if has_hole(segment) { loose(met) } else { met }
                }
                _ => loose(so_far),
            };
            meet(rest, more, met)
        }
    }
}

/// Whether a text with holes can become `literal`.
fn fills(text: &str, literal: &str) -> bool {
    let mut pattern = String::from("^");
    for piece in text.split(HOLE.0) {
        match piece.split_once(HOLE.1) {
            Some((_, after)) => pattern += &format!(".+{}", regex_lite::escape(after)),
            None => pattern += &regex_lite::escape(piece),
        }
    }
    regex_lite::Regex::new(&format!("{pattern}$")).is_ok_and(|r| r.is_match(literal))
}

/// A segment without its `%20`s.
fn decoded(segment: &str) -> std::borrow::Cow<'_, str> {
    let encoded = segment.replace('+', "%2B");
    let pairs = url::form_urlencoded::parse(encoded.as_bytes()).next();
    match (segment.contains('%') && !segment.contains(['&', '='])).then_some(pairs).flatten() {
        Some((name, value)) if value.is_empty() => name.into_owned().into(),
        _ => segment.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn met(route: &str, call: &str) -> Option<&'static str> {
        let text = call.replace('<', "\u{1}").replace('>', "\u{2}");
        let (open, path) = text.strip_prefix("..").map_or((false, text.as_str()), |rest| (true, rest));
        let segments = path.split('/').filter(|s| !s.is_empty()).map(str::to_owned).collect();
        let called = Called { segments, open, slash: path.len() > 1 && path.ends_with('/') };
        fit(route, &called).map(|f| match f {
            Fit { exact: true, .. } => "exact",
            Fit { guessed: true, .. } => "guessed",
            _ => "loose",
        })
    }

    #[test]
    fn literal_segments_and_parameters_meet() {
        assert_eq!(met("/orders", "/orders"), Some("exact"));
        assert_eq!(met("/orders/{id}", "/orders/5"), Some("exact"));
        assert_eq!(met("/orders/{id}", "/orders/<id>"), Some("loose"));
        assert_eq!(met("/orders/recent", "/orders/<id>"), Some("guessed"));
        assert_eq!(met("/orders/item-a", "/orders/item-<id>"), Some("guessed"));
        assert_eq!(met("/orders/item-a", "/orders/part-<id>"), None);
        assert_eq!(met("/orders/", "/orders"), Some("loose"));
        assert_eq!(met("/", "/"), Some("exact"));
        assert_eq!(met("/a b", "/a%20b"), Some("exact"));
        for call in ["/order", "/orders/5", "/", "/x/orders"] {
            assert_eq!(met("/orders", call), None, "{call}");
        }
    }

    #[test]
    fn one_literal_segment_has_to_be_the_same() {
        assert_eq!(met("/{id}", "/5"), None);
        assert_eq!(met("/{...}", "/a/b"), None);
        assert_eq!(met("/{a}/{b}", "/<x>/<y>"), None);
        assert_eq!(met("/orders", "/<x>"), None);
    }

    #[test]
    fn special_segments_are_understood() {
        assert_eq!(met("/a/{id?}", "/a"), Some("exact"));
        assert_eq!(met("/a/{id?}", "/a/1"), Some("exact"));
        assert_eq!(met("/a/{id?}", "/a/1/2"), None);
        for call in ["/a", "/a/b", "/a/b/c"] {
            assert_eq!(met("/a/{path...}", call), Some("loose"), "{call}");
            assert_eq!(met("/a/{...}", call), Some("loose"), "{call}");
        }
        assert_eq!(met("/a/*/c", "/a/b/c"), Some("loose"));
        assert_eq!(met("/a/*/c", "/a/c"), None);
        assert_eq!(met("/f/file-{n}.txt", "/f/file-1.txt"), Some("exact"));
        assert_eq!(met("/f/file-{n}.txt", "/f/file-.txt"), None);
        assert_eq!(met("/f/file-{n}.txt", "/f/1.txt"), None);
        assert_eq!(met("/a/Regex((?<id>\\d+)/x)", "/a/12/x"), Some("loose"));
        assert_eq!(met("/a/Regex((?<id>\\d+)/x)", "/a/b/x"), None);
        assert_eq!(met("/a/Regex((?=b)b)", "/a/b"), Some("loose"));
    }

    #[test]
    fn an_unknown_base_may_hold_the_first_segments() {
        assert_eq!(met("/api/orders/{id}", "../orders/5"), Some("loose"));
        assert_eq!(met("/orders", "../orders"), Some("loose"));
        assert_eq!(met("/orders/{id}", "../<id>"), None);
        assert_eq!(met("/orders", "../"), None);
        assert_eq!(met("/orders/x", "../orders"), None);
    }
}
