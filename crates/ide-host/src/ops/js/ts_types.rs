//! The type hierarchy of TypeScript and JavaScript classes and interfaces. vtsls has no type hierarchy provider;
//! tsserver's implementations give the subtypes, and the `extends` / `implements` clauses resolved by definition give
//! the supertypes.

use crate::Host;
use crate::ops::{doc, lsp};
use ide_core::{DocId, IdeResult, Location, OutlineItem, Pos, Range, RequestId, SymbolKind};
use ide_lsp::types::{GotoKind, HierarchyDirection, HierarchyItem};
use std::path::Path;

pub(in crate::ops) fn applies(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs")
    )
}

fn holds(r: &Range, at: Pos) -> bool {
    (r.start.line, r.start.col) <= (at.line, at.col) && (at.line, at.col) <= (r.end.line, r.end.col)
}

/// The innermost class or interface whose extent holds `at`.
fn declaration_at(items: &[OutlineItem], at: Pos) -> Option<&OutlineItem> {
    items.iter().filter(|i| holds(&i.range, at)).find_map(|i| {
        declaration_at(&i.children, at).or(matches!(i.kind, SymbolKind::Class | SymbolKind::Interface).then_some(i))
    })
}

fn item(name: String, kind: SymbolKind, path: ide_core::IpcPath, uri: Option<String>, range: Range) -> HierarchyItem {
    HierarchyItem {
        name,
        kind,
        detail: None,
        path,
        uri,
        range,
        selection_range: range,
        from_ranges: Vec::new(),
        from_path: None,
    }
}

/// A name of a supertype clause and where its last segment starts (`ns.Base<T>`: `Base`).
#[derive(Debug, PartialEq, Eq)]
pub(in crate::ops) struct Written {
    pub name: String,
    pub at: Pos,
    /// Written after `implements`: an interface.
    pub implemented: bool,
}

/// The types named in the `extends` and `implements` clauses of a declaration whose header starts at `from` in
/// `text`, up to the `{` of its body; type arguments are skipped.
pub(in crate::ops) fn supertypes_written(text: &str, from: Pos) -> Vec<Written> {
    struct Scan {
        out: Vec<Written>,
        clause: Option<bool>,
        last: Option<(String, Pos)>,
    }
    impl Scan {
        fn push(&mut self) {
            if let (Some((name, at)), Some(implemented)) = (self.last.take(), self.clause) {
                self.out.push(Written { name, at, implemented });
            }
        }
        fn word(&mut self, word: &str, at: Pos) {
            match word {
                "" => {}
                "extends" | "implements" => {
                    self.push();
                    self.clause = Some(word == "implements");
                }
                // `ns.Base`: the last segment is the name.
                _ if self.clause.is_some() => self.last = Some((word.to_owned(), at)),
                _ => {}
            }
        }
    }
    let mut scan = Scan { out: Vec::new(), clause: None, last: None };
    let (mut depth, mut word, mut word_at) = (0i32, String::new(), Pos::new(0, 0));
    for (row, line) in text.lines().enumerate().skip(from.line as usize).take(20) {
        let mut col = 0u32;
        for c in line.chars() {
            let here = Pos::new(row as u32, col);
            col += c.len_utf16() as u32;
            if here.line == from.line && here.col < from.col {
                continue;
            }
            if c.is_alphanumeric() || c == '_' || c == '$' {
                if word.is_empty() {
                    word_at = here;
                }
                word.push(c);
                continue;
            }
            if depth == 0 {
                scan.word(&word, word_at);
            }
            word.clear();
            match c {
                '<' => depth += 1,
                '>' => depth -= 1,
                ',' if depth == 0 => scan.push(),
                '{' if depth == 0 => {
                    scan.push();
                    return scan.out;
                }
                _ => {}
            }
        }
        if depth == 0 {
            scan.word(&word, word_at);
        }
        word.clear();
    }
    scan.out
}

/// The name of the class or interface declared at `range` of `text` (a file's text), and which of the two it is.
pub(in crate::ops) fn declared_at(text: &str, range: &Range) -> Option<(String, SymbolKind)> {
    let line = text.lines().nth(range.start.line as usize)?;
    let mut byte = 0;
    let mut col = 0u32;
    for c in line.chars() {
        if col >= range.start.col {
            break;
        }
        col += c.len_utf16() as u32;
        byte += c.len_utf8();
    }
    let rest = &line[byte..];
    let ident =
        |s: &str| -> String { s.chars().take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$').collect() };
    let before = &line[..byte];
    let kind_of = |prefix: &str| {
        if prefix.split_whitespace().any(|w| w == "interface") { SymbolKind::Interface } else { SymbolKind::Class }
    };
    // The span is the name, or the whole declaration (`export class Name …`).
    let words: Vec<&str> = rest.split_whitespace().collect();
    if let Some(at) = words.iter().position(|w| matches!(*w, "class" | "interface")) {
        let name = ident(words.get(at + 1)?);
        let kind = if words[at] == "interface" { SymbolKind::Interface } else { SymbolKind::Class };
        return (!name.is_empty()).then_some((name, kind));
    }
    let name = ident(rest);
    let declares = before.split_whitespace().last().is_some_and(|w| matches!(w, "class" | "interface"));
    (declares && !name.is_empty()).then(|| (name, kind_of(before)))
}

/// Where the body of the declaration that starts at `from` ends: after the `}` that closes its first `{`. Strings,
/// template literals and comments are skipped.
pub(in crate::ops) fn body_end(text: &str, from: Pos) -> Option<Pos> {
    let mut depth = 0u32;
    let mut quote: Option<char> = None;
    let mut block_comment = false;
    for (row, line) in text.lines().enumerate().skip(from.line as usize) {
        let mut col = 0u32;
        let mut chars = line.chars().peekable();
        let mut escaped = false;
        while let Some(c) = chars.next() {
            let here = col;
            col += c.len_utf16() as u32;
            if row == from.line as usize && here < from.col {
                continue;
            }
            if block_comment {
                if c == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    col += 1;
                    block_comment = false;
                }
                continue;
            }
            if let Some(q) = quote {
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == q {
                    quote = None;
                }
                continue;
            }
            match c {
                '"' | '\'' | '`' => quote = Some(c),
                '/' if chars.peek() == Some(&'/') => break,
                '/' if chars.peek() == Some(&'*') => {
                    chars.next();
                    col += 1;
                    block_comment = true;
                }
                '{' => depth += 1,
                '}' if depth > 0 => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(Pos::new(row as u32, col));
                    }
                }
                _ => {}
            }
        }
        // A line's quotes end with it, except a template literal's.
        if quote != Some('`') {
            quote = None;
        }
    }
    None
}

/// A related type at `place`, its range reaching to the end of its body so that its members can be found in it.
fn located(name: String, kind: SymbolKind, place: Location, text: Option<&str>) -> HierarchyItem {
    let end = text.and_then(|t| body_end(t, place.range.start)).unwrap_or(place.range.end);
    HierarchyItem {
        range: Range { start: place.range.start, end },
        ..item(name, kind, place.path, place.uri, place.range)
    }
}

/// The class or interface at `pos` of `doc`, as the root of its hierarchy.
pub(in crate::ops) async fn prepare(
    host: &Host,
    window: &str,
    doc: DocId,
    pos: Pos,
) -> IdeResult<Option<HierarchyItem>> {
    let outline = doc::doc_outline(host, window, doc).await?;
    let Some(decl) = declaration_at(&outline, pos) else { return Ok(None) };
    let info = doc::doc_snapshot(host, window, doc).await?;
    Ok(Some(HierarchyItem {
        range: decl.range,
        ..item(decl.name.clone(), decl.kind, info.path, None, decl.selection_range)
    }))
}

/// The direct supertypes or subtypes of the class or interface at `pos` of `doc`.
pub(in crate::ops) async fn related(
    host: &Host,
    window: &str,
    doc: DocId,
    pos: Pos,
    direction: HierarchyDirection,
) -> IdeResult<Vec<HierarchyItem>> {
    let outline = doc::doc_outline(host, window, doc).await?;
    let Some(decl) = declaration_at(&outline, pos) else { return Ok(Vec::new()) };
    let info = doc::doc_snapshot(host, window, doc).await?;
    let read = |location: &Location| -> Option<String> {
        if location.uri.is_some() {
            return None;
        }
        if *location.path == *info.path {
            return Some(info.text.clone());
        }
        std::fs::read_to_string(&*location.path).ok()
    };
    let mut out: Vec<HierarchyItem> = Vec::new();
    match direction {
        HierarchyDirection::Incoming => {
            let written = supertypes_written(&info.text, decl.selection_range.end);
            let positions: Vec<Pos> = written.iter().map(|w| w.at).collect();
            if positions.is_empty() {
                return Ok(out);
            }
            let found = lsp::lsp_gotos(host, window, RequestId::next(), doc, GotoKind::Definition, positions).await?;
            for (w, places) in written.iter().zip(found) {
                let Some(place) = places.into_iter().next() else { continue };
                let text = read(&place);
                let kind = text
                    .as_deref()
                    .and_then(|t| declared_at(t, &place.range))
                    .map(|(_, k)| k)
                    .unwrap_or(if w.implemented { SymbolKind::Interface } else { SymbolKind::Class });
                out.push(located(w.name.clone(), kind, place, text.as_deref()));
            }
        }
        HierarchyDirection::Outgoing => {
            let at = decl.selection_range.start;
            let found =
                lsp::lsp_gotos(host, window, RequestId::next(), doc, GotoKind::Implementation, vec![at]).await?;
            for place in found.into_iter().flatten() {
                let itself = *place.path == *info.path && place.range.start.line == at.line;
                if itself {
                    continue;
                }
                // Object literals and other values typed as the interface are no subtypes.
                let text = read(&place);
                let Some((name, kind)) = text.as_deref().and_then(|t| declared_at(t, &place.range)) else { continue };
                let key = |i: &HierarchyItem| (i.path.to_path_buf(), i.range.start.line);
                let new = located(name, kind, place, text.as_deref());
                if !out.iter().any(|o| key(o) == key(&new)) {
                    out.push(new);
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(name: &str, line: u32, col: u32, implemented: bool) -> Written {
        Written { name: name.into(), at: Pos::new(line, col), implemented }
    }

    #[test]
    fn the_supertype_clauses_name_their_types() {
        let text =
            "export class Cart<T extends Item = Item> extends Base<Map<string, T>> implements Totals, ns.Priced {\n}\n";
        let from = Pos::new(0, "export class Cart".len() as u32);
        let col = |name: &str| text.find(name).unwrap() as u32;
        assert_eq!(
            supertypes_written(text, from),
            [
                w("Base", 0, col(" Base<") + 1, false),
                w("Totals", 0, col("Totals"), true),
                w("Priced", 0, col("Priced"), true)
            ]
        );
        let text = "interface Money\n  extends Amount,\n    Labelled {\n  cents: number;\n}\n";
        assert_eq!(supertypes_written(text, Pos::new(0, 15)), [w("Amount", 1, 10, false), w("Labelled", 2, 4, false)]);
        assert!(supertypes_written("class A {\n  x = 1;\n}\n", Pos::new(0, 7)).is_empty());
    }

    #[test]
    fn a_body_ends_at_its_closing_brace() {
        let text = "export class Cart implements Totals {\n  label = \"}\"; // }\n  /* } */ total(): number {\n    return `${1}}`.length;\n  }\n}\nclass Next {}\n";
        assert_eq!(body_end(text, Pos::new(0, 13)), Some(Pos::new(5, 1)));
        assert_eq!(body_end(text, Pos::new(6, 6)), Some(Pos::new(6, 13)));
        assert_eq!(body_end("interface A", Pos::new(0, 10)), None);
    }

    #[test]
    fn a_location_names_the_class_or_interface_declared_there() {
        let text = "export class Cart implements Totals {}\ninterface Totals {}\nconst t: Totals = { total: 1 };\n";
        let at = |line, col| Range { start: Pos::new(line, col), end: Pos::new(line, col) };
        assert_eq!(declared_at(text, &at(0, 13)), Some(("Cart".into(), SymbolKind::Class)));
        assert_eq!(declared_at(text, &at(0, 0)), Some(("Cart".into(), SymbolKind::Class)));
        assert_eq!(declared_at(text, &at(1, 10)), Some(("Totals".into(), SymbolKind::Interface)));
        assert_eq!(declared_at(text, &at(2, 18)), None);
    }
}
