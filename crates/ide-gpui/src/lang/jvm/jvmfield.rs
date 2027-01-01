//! The JVM field a Java or Kotlin line declares, as java-debug names it for a field watchpoint
//! (`com.acme.Outer$Inner#count`). Read from the source, so a watchpoint can be set before any session runs; java-debug's
//! ids stay valid across sessions.

use std::path::Path;

/// A field declared on a line: the binary name of its class and its own name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub class: String,
    pub name: String,
}

impl Field {
    /// The `dataId` java-debug takes in `setDataBreakpoints`.
    pub fn data_id(&self) -> String {
        format!("{}#{}", self.class, self.name)
    }

    /// What the Breakpoints dialog shows: the simple class name and the field.
    pub fn label(&self) -> String {
        let simple = self.class.rsplit(['.', '$']).next().unwrap_or(&self.class);
        format!("{simple}.{}", self.name)
    }
}

const JAVA_TYPES: [&str; 5] = ["class", "interface", "enum", "record", "@interface"];
const KOTLIN_TYPES: [&str; 3] = ["class", "interface", "object"];
const JAVA_MODIFIERS: [&str; 7] = ["public", "private", "protected", "static", "final", "transient", "volatile"];

enum Frame {
    /// A class body; `None` for a Kotlin companion object, whose fields live in the outer class.
    Class(Option<String>),
    Block,
}

/// The field `line` (0-based) of `text` declares directly in a class body (Java) or in a class, an object or at the top
/// level of the file (Kotlin); a local variable or a method is not one.
pub fn field_at(path: &Path, text: &str, line: u32) -> Option<Field> {
    let kotlin = match path.extension()?.to_str()? {
        "java" => false,
        "kt" => true,
        _ => return None,
    };
    let code = strip(text);
    let lines: Vec<&str> = code.lines().collect();
    let target = lines.get(line as usize)?;
    let package = lines.iter().find_map(|l| {
        let rest = l.trim().strip_prefix("package ")?;
        Some(rest.trim().trim_end_matches(';').trim().to_owned())
    });
    let mut stack: Vec<Frame> = Vec::new();
    let mut pending: Option<Option<String>> = None;
    // Kotlin: the class whose primary constructor's parentheses are open, and their depth.
    let (mut parens, mut constructor) = (0usize, None::<String>);
    for l in &lines[..line as usize] {
        let words: Vec<&str> = l.split(|c: char| c.is_whitespace() || "{}();,".contains(c)).collect();
        for (i, w) in words.iter().enumerate() {
            let kinds: &[&str] = if kotlin { &KOTLIN_TYPES } else { &JAVA_TYPES };
            if kinds.contains(w) {
                let next = words[i + 1..].iter().find(|w| !w.is_empty());
                let name = next
                    .filter(|n| n.chars().next().is_some_and(char::is_alphabetic))
                    .map(|n| n.split(['<', ':', '(']).next().unwrap_or(n).trim_matches('`').to_owned());
                let companion = kotlin && *w == "object" && i > 0 && words[i - 1] == "companion";
                if let Some(name) = name.filter(|n| !(kotlin && *w == "object" && n == "Companion") || companion) {
                    pending = Some((!companion).then_some(name));
                } else if companion {
                    pending = Some(None);
                }
            }
        }
        for c in l.chars() {
            match c {
                '(' => {
                    if parens == 0 && kotlin {
                        constructor = pending.clone().flatten();
                    }
                    parens += 1;
                }
                ')' => {
                    parens = parens.saturating_sub(1);
                    if parens == 0 {
                        constructor = None;
                    }
                }
                // A lambda inside a constructor's parentheses is not the class body.
                '{' if parens > 0 => stack.push(Frame::Block),
                '{' => stack.push(match pending.take() {
                    Some(name) => Frame::Class(name),
                    None => Frame::Block,
                }),
                '}' => {
                    stack.pop();
                }
                ';' => pending = None,
                _ => {}
            }
        }
    }
    let name = if kotlin { kotlin_property(target)? } else { java_field(target)? };
    // `class Counter(val start: Int)`: a property of the class the line declares, or whose constructor is open.
    let declared = kotlin.then(|| declared_class(target).or(constructor)).flatten();
    let mut classes: Vec<&str> = stack
        .iter()
        .map(|f| match f {
            Frame::Class(n) => Some(n.as_deref()),
            Frame::Block => None,
        })
        .collect::<Option<Vec<_>>>()?
        .into_iter()
        .flatten()
        .collect();
    let in_class = matches!(stack.last(), Some(Frame::Class(_))) || declared.is_some() && stack.is_empty();
    classes.extend(declared.as_deref());
    let class = if classes.is_empty() {
        // A Kotlin top-level property lives in the file's facade class (`main.kt` → `MainKt`).
        if !kotlin || !stack.is_empty() {
            return None;
        }
        crate::exec::targets::file_class("", path, Some(text))?
    } else if in_class {
        classes.join("$")
    } else {
        return None;
    };
    let class = match package {
        Some(p) if !p.is_empty() => format!("{p}.{class}"),
        _ => class,
    };
    Some(Field { class, name })
}

/// The class a Kotlin line declares before its first `val`/`var` (a primary constructor's properties).
fn declared_class(line: &str) -> Option<String> {
    let head = &line[..line.find("val ").into_iter().chain(line.find("var ")).min()?];
    let words: Vec<&str> = head.split(|c: char| c.is_whitespace() || c == '(').filter(|w| !w.is_empty()).collect();
    let at = words.iter().position(|w| *w == "class")?;
    let name = words.get(at + 1)?.split('<').next()?.trim_matches('`');
    is_identifier(name).then(|| name.to_owned())
}

/// `private static final int count = 0;` → `count`; a method, a statement or an initializer block is not a field.
fn java_field(line: &str) -> Option<String> {
    let decl = line.trim();
    if !decl.ends_with(';') && !decl.contains('=') {
        return None;
    }
    let head = decl.split(['=', ';']).next()?.trim();
    if head.contains('(') || head.contains('{') || head.contains('}') {
        return None;
    }
    let words: Vec<&str> =
        head.split_whitespace().filter(|w| !JAVA_MODIFIERS.contains(w) && !w.starts_with('@')).collect();
    let first = *words.first()?;
    if words.len() < 2 || ["return", "import", "package", "throw", "assert", "yield"].contains(&first) {
        return None;
    }
    // The first declarator: commas inside a type's generic arguments do not end it.
    let mut depth = 0i32;
    let first = head
        .split(|c: char| {
            depth += i32::from(c == '<') - i32::from(c == '>');
            c == ',' && depth == 0
        })
        .next()?;
    let name = first.split_whitespace().last()?.trim_end_matches("[]");
    is_identifier(name).then(|| name.to_owned())
}

/// `private lateinit var count: Int` → `count`.
fn kotlin_property(line: &str) -> Option<String> {
    let mut words = line.split(|c: char| c.is_whitespace() || c == '(' || c == ',');
    words.find(|w| *w == "val" || *w == "var")?;
    let name = words.find(|w| !w.is_empty())?;
    let name = name.split([':', '=']).next()?.trim_matches('`');
    is_identifier(name).then(|| name.to_owned())
}

fn is_identifier(s: &str) -> bool {
    s.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_' || c == '$')
        && s.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

/// The code without comments, string and character literals (their text could hold braces); lines are kept.
fn strip(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '/' if chars.peek() == Some(&'/') => {
                while chars.peek().is_some_and(|c| *c != '\n') {
                    chars.next();
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut last = ' ';
                for c in chars.by_ref() {
                    if c == '\n' {
                        out.push('\n');
                    }
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
            }
            '"' | '\'' => {
                out.push(c);
                let mut escaped = false;
                for d in chars.by_ref() {
                    if d == '\n' {
                        out.push('\n');
                        break;
                    }
                    if !escaped && d == c {
                        break;
                    }
                    escaped = !escaped && d == '\\';
                }
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(file: &str, text: &str, line: u32) -> Option<String> {
        field_at(Path::new(file), text, line).map(|f| f.data_id())
    }

    #[test]
    fn java_fields_of_classes_and_nested_classes() {
        let text = "package com.acme;

/** A { brace in a comment */
public class Req {
    private static final String NAME = \"a { b\";
    int count = 0;
    int[] items;
    long a, b;

    void bump() {
        int local = 1;
        count += local;
    }

    static class Inner {
        @Deprecated volatile boolean done;
    }

    Runnable r = new Runnable() {
        public void run() {}
    };
}
";
        assert_eq!(at("Req.java", text, 4).as_deref(), Some("com.acme.Req#NAME"));
        assert_eq!(at("Req.java", text, 5).as_deref(), Some("com.acme.Req#count"));
        assert_eq!(at("Req.java", text, 6).as_deref(), Some("com.acme.Req#items"));
        assert_eq!(at("Req.java", text, 7).as_deref(), Some("com.acme.Req#a"));
        assert_eq!(at("Req.java", text, 9), None, "a method");
        assert_eq!(at("Req.java", text, 10), None, "a local variable");
        assert_eq!(at("Req.java", text, 11), None, "a statement");
        assert_eq!(at("Req.java", text, 15).as_deref(), Some("com.acme.Req$Inner#done"));
        assert_eq!(at("Req.java", text, 18).as_deref(), Some("com.acme.Req#r"));
        assert_eq!(at("Req.java", text, 0), None);
    }

    #[test]
    fn java_fields_of_generic_types() {
        let text = "class Cache {
    private Map<String, Integer> cache;
    Map<String, List<Integer>> byKey = new HashMap<>(), other;
}
";
        assert_eq!(at("Cache.java", text, 1).as_deref(), Some("Cache#cache"));
        assert_eq!(at("Cache.java", text, 2).as_deref(), Some("Cache#byKey"));
    }

    #[test]
    fn kotlin_constructor_properties_on_their_own_lines() {
        let text = "class Counter(
    val count: Int,
    private var step: Int = 1,
) {
    val twice = count * 2
}

class Box<T>(
    val item: T,
    val f: () -> Unit = {},
    val g: Int,
)
";
        assert_eq!(at("Counter.kt", text, 1).as_deref(), Some("Counter#count"));
        assert_eq!(at("Counter.kt", text, 2).as_deref(), Some("Counter#step"));
        assert_eq!(at("Counter.kt", text, 4).as_deref(), Some("Counter#twice"));
        assert_eq!(at("Counter.kt", text, 8).as_deref(), Some("Box#item"));
        assert_eq!(at("Counter.kt", text, 10).as_deref(), Some("Box#g"));
    }

    #[test]
    fn kotlin_properties_of_classes_objects_companions_and_the_file() {
        let text = "package demo

var hits = 0

class Counter(val start: Int) {
    private var count: Int = start
    lateinit var name: String

    fun bump() {
        val step = 1
        count += step
    }

    companion object {
        var made = 0
    }
}

object Registry {
    val all = mutableListOf<Counter>()
}
";
        assert_eq!(at("main.kt", text, 2).as_deref(), Some("demo.MainKt#hits"));
        assert_eq!(at("order-service.kt", text, 2).as_deref(), Some("demo.Order_serviceKt#hits"));
        let named = format!("@file:JvmName(\"Counters\")\n{text}");
        assert_eq!(at("main.kt", &named, 3).as_deref(), Some("demo.Counters#hits"));
        assert_eq!(at("main.kt", text, 4).as_deref(), Some("demo.Counter#start"), "a constructor property");
        assert_eq!(at("main.kt", text, 5).as_deref(), Some("demo.Counter#count"));
        assert_eq!(at("main.kt", text, 6).as_deref(), Some("demo.Counter#name"));
        assert_eq!(at("main.kt", text, 9), None, "a local value");
        assert_eq!(at("main.kt", text, 14).as_deref(), Some("demo.Counter#made"), "stored in the outer class");
        assert_eq!(at("main.kt", text, 19).as_deref(), Some("demo.Registry#all"));
        let field = field_at(Path::new("main.kt"), text, 5).unwrap();
        assert_eq!(field.label(), "Counter.count");
    }

    #[test]
    fn other_languages_have_no_jvm_fields() {
        assert_eq!(at("main.rs", "struct A { x: i32 }\n", 0), None);
    }
}
