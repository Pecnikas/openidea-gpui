//! Calls that block a thread of the Tokio runtime inside asynchronous code. Clippy finds a lock held across `.await`;
//! these it doesn't.

use super::Finding;
use crate::syntax::intentions::{Ask, Intention};
use std::ops::Range;
use tree_sitter::Node;

/// What `tokio::fs` has under the same name and with the same arguments.
const FILES: &[&str] = &[
    "canonicalize",
    "copy",
    "create_dir",
    "create_dir_all",
    "hard_link",
    "metadata",
    "read",
    "read_link",
    "read_to_string",
    "remove_dir",
    "remove_dir_all",
    "remove_file",
    "rename",
    "set_permissions",
    "symlink_metadata",
    "write",
];

/// The calls in asynchronous code of a file that uses Tokio, each with the name of the function around it. A GPUI
/// program runs such code on threads that may block.
fn calls<'t>(ask: &Ask<'t>) -> Vec<(Node<'t>, &'t str)> {
    let Some(tree) = ask.tree.filter(|_| ask.text.contains("tokio") && !ask.text.contains("gpui")) else {
        return Vec::new();
    };
    // The functions beside the tests of a file serve them.
    let root = tree.root_node();
    let mut cursor = root.walk();
    if root.named_children(&mut cursor).any(|n| n.kind() == "function_item" && is_test(n, ask.text)) {
        return Vec::new();
    }
    let mut out = Vec::new();
    // Whether the node runs on the runtime, and the function it is in.
    let mut stack = vec![(root, false, "")];
    while let Some((node, on_runtime, function)) = stack.pop() {
        let mut inside = (on_runtime, function);
        match node.kind() {
            "mod_item" | "function_item" | "impl_item" if is_test(node, ask.text) => continue,
            "function_item" => {
                let mut cursor = node.walk();
                let modifiers = node.named_children(&mut cursor).find(|c| c.kind() == "function_modifiers");
                let words = modifiers.map_or("", |m| &ask.text[m.byte_range()]);
                let name = node.child_by_field_name("name").map_or("", |n| &ask.text[n.byte_range()]);
                // One that asks whether it is on a runtime blocks only where there is none.
                let asks = ask.text[node.byte_range()].contains("Handle::try_current(");
                inside = (!asks && words.split_whitespace().any(|w| w == "async"), name);
            }
            // A closure may go to `spawn_blocking`; one that is async has a block of its own.
            "closure_expression" => inside.0 = false,
            "async_block" => inside.0 = on_runtime || is_spawned(node, ask.text),
            "call_expression" if on_runtime => out.push((node, function)),
            _ => {}
        }
        let mut cursor = node.walk();
        stack.extend(node.named_children(&mut cursor).map(|c| (c, inside.0, inside.1)));
    }
    out
}

/// `tokio::spawn(async { … })`
fn is_spawned(block: Node, text: &str) -> bool {
    let call = block.parent().and_then(|list| list.parent()).filter(|c| c.kind() == "call_expression");
    let callee = call.and_then(|c| c.child_by_field_name("function")).map_or("", |f| &text[f.byte_range()]);
    matches!(callee, "tokio::spawn" | "tokio::task::spawn" | "task::spawn")
}

fn is_test(item: Node, text: &str) -> bool {
    let above = std::iter::successors(item.prev_named_sibling(), |n| n.prev_named_sibling());
    above.take_while(|n| matches!(n.kind(), "attribute_item" | "line_comment" | "block_comment")).any(|n| {
        let attribute = &text[n.byte_range()];
        n.kind() == "attribute_item" && (attribute.contains("test") && !attribute.contains("not("))
    })
}

/// The path a call names, with `std::` for one that a `use` brings in: `fs::read` after `use std::fs;`.
fn path<'t>(call: Node<'t>, ask: &Ask<'t>) -> Option<(Node<'t>, String)> {
    let callee = call.child_by_field_name("function").filter(|f| f.kind() == "scoped_identifier")?;
    let path = &ask.text[callee.byte_range()];
    let (module, _) = path.split_once("::")?;
    let imported = matches!(module, "fs" | "thread")
        && !path.contains("tokio")
        && (ask.text.contains(&format!("use std::{module};"))
            || ask.text.lines().any(|l| {
                let list = l.trim().strip_prefix("use std::{");
                list.is_some_and(|l| l.split([',', '}', ' ']).any(|name| name == module))
            }));
    Some((callee, if imported { format!("std::{path}") } else { path.to_owned() }))
}

/// `callee(…)` as `new(…).await`.
fn awaited(call: Node, callee: Node, new: String) -> Vec<Intention> {
    let caret = callee.start_byte() + new.len();
    vec![Intention {
        title: "Replace with '{new}'".into(),
        values: vec![("new", format!("{new}(…).await"))],
        edits: vec![(callee.byte_range(), new), (call.end_byte()..call.end_byte(), ".await".to_owned())],
        select: caret..caret,
        also: None,
        copy: None,
    }]
}

fn finding(producer: &'static str, range: Range<usize>, name: &str, fixes: Vec<Intention>) -> Finding {
    let message = "'{name}' blocks a thread of the async runtime".into();
    Finding { producer, reach: range.clone(), range, message, values: vec![("name", name.to_owned())], fixes }
}

pub(super) fn blocking(ask: &Ask, out: &mut Vec<Finding>) {
    const PRODUCER: &str = "rust-blocking-in-async";
    for (call, _) in calls(ask) {
        let Some((callee, path)) = path(call, ask) else { continue };
        let fixes = match path.as_str() {
            "std::thread::sleep" => awaited(call, callee, "tokio::time::sleep".to_owned()),
            "futures::executor::block_on" | "reqwest::blocking::get" => Vec::new(),
            "std::net::TcpStream::connect" | "std::net::TcpStream::connect_timeout" => Vec::new(),
            _ => continue,
        };
        out.push(finding(PRODUCER, callee.byte_range(), &path, fixes));
    }
}

pub(super) fn blocking_files(ask: &Ask, out: &mut Vec<Finding>) {
    for (call, function) in calls(ask) {
        // What a program reads before it serves anybody holds up nobody.
        let Some((callee, path)) = path(call, ask).filter(|_| function != "main") else { continue };
        let Some(name) = path.strip_prefix("std::fs::") else { continue };
        // `Permissions::from_mode` and `OpenOptions::new` touch no file.
        if name.contains("::") && !matches!(name, "File::open" | "File::create" | "File::create_new") {
            continue;
        }
        let fixes =
            if FILES.contains(&name) { awaited(call, callee, format!("tokio::fs::{name}")) } else { Vec::new() };
        out.push(finding("rust-blocking-files-in-async", callee.byte_range(), &path, fixes));
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::check;

    fn found(producer: &str, text: &str) -> Vec<(String, Option<String>)> {
        check("rust", producer, text).into_iter().map(|(_, at, after)| (at, after)).collect()
    }

    #[test]
    fn sleeping_and_waiting_threads_in_async_code() {
        let text =
            "use std::thread;\nasync fn a() { thread::sleep(D); tokio::task::spawn_blocking(|| thread::sleep(D)); }\n";
        let fixed = text.replacen("thread::sleep(D)", "tokio::time::sleep|(D).await", 1);
        assert_eq!(found("rust-blocking-in-async", text), [("thread::sleep".to_owned(), Some(fixed))]);
        let spawned = "fn a() { tokio::spawn(async move { let x = futures::executor::block_on(y); }); }";
        assert_eq!(found("rust-blocking-in-async", spawned), [("futures::executor::block_on".to_owned(), None)]);
    }

    #[test]
    fn files_read_on_the_runtime() {
        let text =
            "use tokio::sync::mpsc;\nasync fn a() -> R { let t = std::fs::read_to_string(p)?; std::fs::read_dir(p) }\n";
        let fixed = text.replace("std::fs::read_to_string(p)", "tokio::fs::read_to_string|(p).await");
        let expected = [("std::fs::read_to_string".to_owned(), Some(fixed)), ("std::fs::read_dir".to_owned(), None)];
        assert_eq!(found("rust-blocking-files-in-async", text), expected);
    }

    #[test]
    fn code_that_asks_for_a_runtime_first() {
        let text = "async fn a() {\n    if tokio::runtime::Handle::try_current().is_ok() { return b().await; }\n    std::thread::sleep(D);\n}\n";
        assert_eq!(found("rust-blocking-in-async", text), []);
    }

    #[test]
    fn code_that_may_block() {
        for text in [
            "use tokio::fs;\nasync fn a() { fs::read(p).await; }",
            "fn a() { std::fs::read(p); std::thread::sleep(D); } // tokio",
            "async fn a() { std::fs::read(p); std::thread::sleep(D); }",
            "use gpui::*; async fn a() { std::fs::read(p); std::thread::sleep(D); } // tokio",
            "#[tokio::test]\nasync fn a() { std::fs::read(p); std::thread::sleep(D); }",
            "#[cfg(test)]\nmod tests { async fn a() { std::fs::read(p); std::thread::sleep(D); } } // tokio",
            "#[cfg(all(test, unix))]\nimpl Queue { async fn a() { std::fs::read(p); std::thread::sleep(D); } } // tokio",
            "#[tokio::main]\nasync fn main() { std::fs::read(p); }",
            "async fn a() { std::fs::Permissions::from_mode(1); std::fs::OpenOptions::new(); } // tokio",
            "async fn help() { std::fs::read(p); std::thread::sleep(D); }\n#[tokio::test]\nasync fn a() { help().await; }",
            "async fn a() { fn b() { std::fs::read(p); std::thread::sleep(D); } } // tokio",
        ] {
            assert_eq!(found("rust-blocking-in-async", text), [], "{text}");
            assert_eq!(found("rust-blocking-files-in-async", text), [], "{text}");
        }
    }
}
