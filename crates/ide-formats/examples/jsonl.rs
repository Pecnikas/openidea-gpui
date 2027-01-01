//! Time and memory of checking JSON Lines: `cargo run --release -p ide-formats --example jsonl -- [MB …]`, 1, 50 and
//! 300 by default (Linux: reads /proc).

use ide_core::{ChangeSet, TextChange};
use ide_formats::jsonl::Records;
use ide_formats::schema::Schema;
use ide_formats::value::Node;
use ide_text::Document;
use std::sync::Arc;
use std::time::Instant;

fn resident_mb() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = status.lines().find(|l| l.starts_with("RssAnon:")).unwrap_or_default();
    line.split_whitespace().nth(1).and_then(|n| n.parse::<u64>().ok()).unwrap_or(0) >> 10
}

/// Records of about 270 bytes, as a service logs them; with `long`, one of a megabyte among them for every ten.
fn log(megabytes: usize, long: bool) -> String {
    let mut text = String::with_capacity((megabytes + 2) << 20);
    let mut n = 0usize;
    while text.len() < megabytes << 20 {
        let id = n.wrapping_mul(2654435761) % 1_000_003;
        text.push_str(&format!(
            "{{\"ts\": \"2026-12-31T23:59:{:02}.{:03}Z\", \"level\": \"info\", \"msg\": \"Заказ {id} принят\", \"user\": {{\"id\": {id}, \"tags\": [\"a\", \"b\", {n}]}}, \"ms\": {}.5, \"ok\": true, \"url\": \"https://example.com/orders/{id}?page=\\\"1\\\"\", \"trace\": \"{id:032x}\"}}\n",
            n % 60,
            n % 1000,
            n % 977
        ));
        n += 1;
        if long && n.is_multiple_of(35_000) {
            text.push_str(&format!("{{\"data\": [{}1]}}\n", "12.5, \"ж\", ".repeat(85_000)));
        }
    }
    text
}

fn main() {
    let mut sizes: Vec<usize> = std::env::args().skip(1).filter_map(|a| a.parse().ok()).collect();
    if sizes.is_empty() {
        sizes = vec![1, 50, 300];
    }
    let schema = Arc::new(serde_json::json!({
        "type": "object",
        "required": ["ts", "level"],
        "properties": {
            "ts": { "type": "string" },
            "level": { "enum": ["debug", "info", "warn", "error"] },
            "user": { "type": "object", "properties": { "id": { "type": "integer" } } },
            "ms": { "type": "number" }
        }
    }));
    let schema = Arc::new(Schema::load("https://example.com/s.json", &mut |_| Some(schema.clone())).expect("schema"));
    let pick = |_: &Node| Some(schema.clone());
    for (megabytes, long) in sizes.into_iter().flat_map(|m| [(m, false), (m, true)]) {
        let text = log(megabytes, long);
        let mut document = Document::new(&text);
        drop(text);
        let before = resident_mb();
        let name = format!("{megabytes} MB{}", if long { " with long lines" } else { "" });
        let timed = |records: &mut Records, document: &Document, schema: bool| {
            let started = Instant::now();
            assert!(records.check(document, schema.then_some(&pick), &|| false));
            (started.elapsed(), records.problems().count(), records.stopped())
        };
        let mut records = Records::default();
        let (all, found, stopped) = timed(&mut records, &document, false);
        println!(
            "{name}, {} lines: {all:.1?}, {found} problems, stopped: {stopped:?}, +{} MB",
            document.line_count(),
            resident_mb().saturating_sub(before)
        );
        let (described, ..) = timed(&mut Records::default(), &document, true);
        let mut worst = Default::default();
        // Typing a broken record in the middle and mending it, and a log growing by a line.
        for n in 0..50u32 {
            let length = document.len_utf16();
            let (from, insert) = match n % 5 {
                4 => (length, "{\"a\": 1}\n"),
                _ => (length.min(40 << 20) / 2 + n, "{"),
            };
            let change = TextChange { from, to: from, insert: insert.into() };
            let (applied, _) =
                document.apply_detailed(document.version(), &ChangeSet { changes: vec![change] }).expect("edit");
            let started = Instant::now();
            for c in applied {
                let first = c.range.start.line as usize;
                records.edited(first, c.range.end.line as usize, first + c.text.matches('\n').count());
            }
            timed(&mut records, &document, false);
            worst = started.elapsed().max(worst);
        }
        println!("  with a schema: {described:.1?}; after an edit, the slowest of 50: {worst:.1?}");
    }
    // Something else altogether.
    let document = Document::new(&"let a = {\n".repeat(5 << 20));
    let (time, found) = (Instant::now(), &mut Records::default());
    found.check(&document, None, &|| false);
    println!("50 MB that are no JSON: {:.1?}, {} problems", time.elapsed(), found.problems().count());
}
