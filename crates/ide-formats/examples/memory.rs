//! Memory and time of schemas: `cargo run --release -p ide-formats --example memory -- schema.json …`
//! (Linux: reads /proc).

use ide_formats::schema::Schema;
use ide_formats::value::{Data, Node};
use std::sync::Arc;
use std::time::Instant;

fn resident_kb() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = status.lines().find(|l| l.starts_with("RssAnon:")).unwrap_or_default();
    line.split_whitespace().nth(1).and_then(|n| n.parse().ok()).unwrap_or(0)
}

fn main() {
    let empty = Node::new(0..2, Data::Object(Vec::new()));
    let mut held = Vec::new();
    println!("start: {} KB", resident_kb());
    for path in std::env::args().skip(1) {
        let (before, started) = (resident_kb(), Instant::now());
        let text = std::fs::read(&path).expect("schema file");
        let value: Arc<serde_json::Value> = Arc::new(serde_json::from_slice(&text).expect("JSON"));
        drop(text);
        let parsed = (resident_kb(), started.elapsed());
        let schema = Schema::load("https://example.com/schema.json", &mut |url| {
            (url == "https://example.com/schema.json").then(|| value.clone())
        });
        let schema = schema.expect("schema");
        let found = schema.validate(&empty, ide_formats::Severity::Error).len();
        println!(
            "{path}: JSON +{} KB in {:.1?}, validator +{} KB in {:.1?}, {found} problems of {{}}{}",
            parsed.0 - before,
            parsed.1,
            resident_kb() - parsed.0,
            started.elapsed() - parsed.1,
            schema.problem.as_deref().map(|p| format!(", FAILED: {p}")).unwrap_or_default()
        );
        held.push(schema);
    }
    println!("all held: {} KB", resident_kb());
}
