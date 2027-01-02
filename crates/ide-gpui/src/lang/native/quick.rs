//! Quick specs: the groups and examples of `describe`, `context` and `it`, by the names that Quick gives their tests.
//! XCTest runs such a test as a method of the spec: `cart__when_empty__has_no_items`.

use crate::exec::targets::{Kind, Target};
use std::collections::HashMap;

const GROUPS: [&str; 4] = ["describe", "context", "fdescribe", "fcontext"];
/// Their examples are pending: they never run.
const PENDING: [&str; 3] = ["xdescribe", "xcontext", "pending"];
const EXAMPLES: [&str; 2] = ["it", "fit"];
/// What the name of a group's tests goes on with: the `, ` between two names.
pub const JOINT: &str = "__";

/// What Quick makes of a name: each character that is no letter or digit becomes `_`.
fn method(names: &[&str]) -> String {
    names.join(", ").chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect()
}

/// The text of the string that opens at the start of `raw`, `None` when it is computed.
fn literal(raw: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = raw.strip_prefix('"').filter(|r| !r.starts_with("\"\""))?.chars();
    loop {
        match chars.next()? {
            '"' => return Some(out).filter(|name| !name.is_empty()),
            '\n' => return None,
            '\\' => match chars.next()? {
                '(' => return None,
                'n' => out.push('\n'),
                't' => out.push('\t'),
                c => out.push(c),
            },
            c => out.push(c),
        }
    }
}

enum Open {
    Class(String),
    /// A group, `None` when its name is computed or its examples are pending.
    Group(Option<String>),
    Block,
}

pub fn imports(text: &str) -> bool {
    text.lines().any(|l| matches!(l.trim().trim_start_matches("@testable "), "import Quick"))
}

/// The specs of `text` with their groups and examples. The path of an example is its class and method; that of a group
/// is its class and what the methods of its examples start with, [`JOINT`] at the end.
pub fn targets(text: &str) -> Vec<Target> {
    let code = crate::lang::native::swiftsource::blank(text);
    let mut out: Vec<Target> = Vec::new();
    let mut open: Vec<Open> = Vec::new();
    // What the next `{` opens.
    let mut next = Open::Block;
    let mut used: HashMap<(String, String), usize> = HashMap::new();
    let mut row = 0;
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut chars = code.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        match c {
            '\n' => row += 1,
            '{' => open.push(std::mem::replace(&mut next, Open::Block)),
            '}' => _ = open.pop(),
            c if is_word(c) => {
                while chars.next_if(|(_, c)| is_word(*c)).is_some() {}
                let end = chars.peek().map_or(code.len(), |(i, _)| *i);
                let (word, rest) = (&code[at..end], &code[end..]);
                if word == "class" {
                    let name: String = rest.trim_start().chars().take_while(|c| is_word(*c)).collect();
                    let head = rest.split('{').next().unwrap_or_default();
                    let spec = head
                        .split_once(':')
                        .is_some_and(|(_, types)| types.split(|c| !is_word(c)).any(|t| t.ends_with("Spec")));
                    if spec {
                        out.push(Target { row, kind: Kind::Suite, name: name.clone(), path: vec![name.clone()] });
                        next = Open::Class(name);
                    }
                    continue;
                }
                let kind = [(&GROUPS[..], 0), (&PENDING[..], 1), (&EXAMPLES[..], 2)];
                let Some((_, kind)) = kind.into_iter().find(|(words, _)| words.contains(&word)) else { continue };
                // The blanked code has spaces where the strings are: the name is read from the text itself.
                let Some(bracket) = rest.find('(').filter(|i| rest[..*i].trim().is_empty()) else { continue };
                let raw = text.get(end + bracket + 1..).unwrap_or_default().trim_start();
                // `cart.it(…)` is a call of something else.
                if code[..at].ends_with('.') {
                    continue;
                }
                let name = literal(raw);
                if kind == 1 {
                    next = Open::Group(None);
                    continue;
                }
                let class = open.iter().rev().find_map(|o| if let Open::Class(c) = o { Some(c.clone()) } else { None });
                let groups: Option<Vec<&str>> = open
                    .iter()
                    .filter_map(|o| if let Open::Group(name) = o { Some(name.as_deref()) } else { None })
                    .collect();
                if let (Some(class), Some(mut names), Some(name)) = (class, groups, name.as_deref()) {
                    names.push(name);
                    let mut method = method(&names);
                    let kind = if kind == 0 { Kind::Suite } else { Kind::Test };
                    if kind == Kind::Suite {
                        method.push_str(JOINT);
                    } else {
                        // Quick numbers the examples that would have one name.
                        let count = used.entry((class.clone(), method.clone())).or_default();
                        *count += 1;
                        if *count > 1 {
                            method = format!("{method}_{count}");
                        }
                    }
                    out.push(Target { row, kind, name: names.join(", "), path: vec![class, method] });
                }
                if kind == 0 {
                    next = Open::Group(name);
                }
            }
            _ => {}
        }
    }
    out
}

/// Whether the target stands for a group, whose path ends with the start of its tests' names.
pub fn is_group(target: &Target) -> bool {
    target.kind == Kind::Suite && target.path.len() == 2 && target.path[1].ends_with(JOINT)
}

/// The paths of the examples in the group `target` of `text`.
pub fn examples(text: &str, target: &Target) -> Vec<Vec<String>> {
    let all = targets(text).into_iter().filter(|t| t.kind == Kind::Test && t.path[0] == target.path[0]);
    all.filter(|t| t.path[1].starts_with(&target.path[1])).map(|t| t.path).collect()
}
