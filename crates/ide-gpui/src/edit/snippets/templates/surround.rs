//! Surround With: the entries for a selection, and the snippet a chosen one makes.

use super::*;

/// The web's `multiLineStatement`: the whole lines of the statement (or member) when it spans several lines and shares
/// them with no other code; Surround With without a selection wraps this instead of the caret line.
pub fn multi_line_statement(
    text: &str,
    stmt: Option<Range<usize>>,
    decl: Option<Range<usize>>,
) -> Option<Range<usize>> {
    let s = match (stmt, decl) {
        (Some(s), Some(d)) if !(d.start <= s.start && s.end <= d.end) => d,
        (Some(s), _) => s,
        (None, d) => d?,
    };
    if s.end > text.len() || !text[s.clone()].contains('\n') {
        return None;
    }
    let first = text[..s.start].rfind('\n').map_or(0, |i| i + 1);
    let last = text[s.end..].find('\n').map_or(text.len(), |i| s.end + i);
    let tail = text[s.end..last].trim();
    (text[first..s.start].trim().is_empty() && (tail.is_empty() || tail == ";")).then_some(first..last)
}

pub struct Entry {
    pub id: String,
    pub label: String,
    pub description: String,
    pub body: String,
    pub variables: Vec<Var>,
    /// The mnemonic character and, for templates, its index in the label.
    pub mnemonic: Option<(char, Option<usize>)>,
    pub template: bool,
}

/// The web's `surroundersFor` plus `surroundEntries`: language surrounders (1-9, 0, A-Z) then the `$SELECTION$` templates.
/// `indented`: the text's first line is, so it is likely inside a block; `context`: what the text adds to the language.
pub fn surround_entries(
    user: &User,
    language: &str,
    lines: bool,
    inline: bool,
    indented: bool,
    templates_only: bool,
    context: Option<&'static str>,
) -> Vec<Entry> {
    let all: &[Surrounder] = data().surrounders.get(language).map_or(&[], Vec::as_slice);
    let statements = (lines || !inline)
        .then(|| all.iter().filter(|s| s.kind == "statement" && !(s.top_level && indented)))
        .into_iter()
        .flatten();
    let expressions = inline.then(|| all.iter().filter(|s| s.kind == "expression")).into_iter().flatten();
    let chosen: Vec<&Surrounder> = if templates_only { Vec::new() } else { statements.chain(expressions).collect() };
    let mut used: HashSet<char> = HashSet::new();
    let mut out = Vec::new();
    for (i, s) in chosen.iter().enumerate() {
        let m = match i {
            0..=8 => char::from(b'1' + i as u8),
            9 => '0',
            n => char::from(b'A' + (n - 10) as u8),
        };
        used.insert(m.to_ascii_uppercase());
        out.push(Entry {
            id: s.id.clone(),
            label: s.description.clone(),
            description: String::new(),
            body: s.body.clone(),
            variables: s.variables.clone(),
            mnemonic: Some((m, None)),
            template: false,
        });
    }
    for t in applicable(user, language, Path::new(""), true, context).into_iter().filter(|t| uses_selection(&t.body)) {
        let at = t.abbrev.chars().position(|c| used.insert(c.to_ascii_uppercase()));
        let mnemonic = at.and_then(|i| t.abbrev.chars().nth(i).map(|c| (c, Some(i))));
        out.push(Entry {
            id: t.id,
            label: t.abbrev,
            description: t.description,
            body: t.body,
            variables: t.variables,
            mnemonic,
            template: true,
        });
    }
    out
}

/// The end of the Ruby heredocs opened on the line that ends at `line_end` (their text follows the statement), or
/// `line_end` itself.
pub fn heredocs_end(text: &str, line_end: usize) -> usize {
    static OPENERS: OnceLock<Regex> = OnceLock::new();
    // Strings and comments are matched first, so that a `<<` in them doesn't count.
    let openers = OPENERS.get_or_init(|| {
        let quoted = r#""([^"]+)"|'([^']+)'|`([^`]+)`"#;
        let pattern = format!(
            r#""(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|(?:^|\s)#.*|<<([~-]?)(?:{quoted}|([\p{{L}}_][\p{{L}}\p{{N}}_]*))"#
        );
        Regex::new(&pattern).expect("a valid pattern")
    });
    let mut end = line_end;
    for opener in openers.captures_iter(line_of(&text[..line_end])) {
        let Some(id) = (2..=5).find_map(|i| opener.get(i)) else { continue };
        let mut at = end;
        while let Some(next) = text.get(at + 1..).filter(|_| at < text.len()) {
            let line = next.split('\n').next().unwrap_or("");
            at += 1 + line.len();
            let line = line.trim_end_matches('\r');
            let closes = if opener[1].is_empty() { line } else { line.trim_start() };
            if closes == id.as_str() {
                end = at;
                break;
            }
        }
    }
    end
}

/// What Surround With wraps: the snippet for `entry` around `selection`, whose first line sat at `indent`.
pub fn surround_snippet(entry: &Entry, selection: &str, indent: &str, site: &Site) -> String {
    let fill = Fill { selection: Some((selection, indent)), predefined: HashMap::new() };
    reindent(&expand(&entry.body, &entry.variables, &fill, &env_of(site)), indent, site.unit)
}
