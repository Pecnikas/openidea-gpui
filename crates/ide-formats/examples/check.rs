//! Checks files without the IDE: `find . -type f | cargo run --release -p ide-formats --example check -- [schema.json]`.
//! Prints `file:line: message` for each problem.

use ide_formats::schema::Schema;
use ide_formats::{Context, File, Format, check};
use std::io::BufRead;
use std::path::Path;
use std::sync::Arc;

fn language(path: &Path) -> Option<&'static str> {
    let name = path.file_name()?.to_str()?;
    Some(match path.extension().and_then(|e| e.to_str()).unwrap_or(name) {
        "toml" => "toml",
        "json" => "json",
        "jsonc" => "jsonc",
        "yaml" | "yml" => "yaml",
        "xml" | "xsd" | "svg" | "pom" => "xml",
        "proto" => "proto",
        "properties" => "properties",
        "ini" | "cfg" => "ini",
        "mk" | "Makefile" => "makefile",
        "conf" | "nginx" => "nginx",
        "Dockerfile" | "dockerfile" => "dockerfile",
        _ => return None,
    })
}

fn main() {
    let schema = std::env::args().nth(1).map(|path| {
        let text = std::fs::read(&path).expect("schema file");
        let value: Arc<serde_json::Value> = Arc::new(serde_json::from_slice(&text).expect("JSON"));
        let schema = Schema::load("https://example.com/schema.json", &mut |url| {
            (url == "https://example.com/schema.json").then(|| value.clone())
        });
        Arc::new(schema.expect("schema"))
    });
    let mut files = 0;
    let started = std::time::Instant::now();
    for path in std::io::stdin().lock().lines().map_while(Result::ok) {
        let path = Path::new(&path);
        let Some(format) = language(path).and_then(|l| Format::of(l, path)) else { continue };
        let Ok(text) = std::fs::read_to_string(path) else { continue };
        files += 1;
        let import = |name: &str| {
            let mut above = path.ancestors().skip(1).map(|d| d.join(name));
            above.find_map(|p| Some((p.clone(), std::fs::read_to_string(p).ok()?)))
        };
        let read = |path: &Path| std::fs::read_to_string(path).ok();
        let list = |dir: &Path| {
            let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
            entries.map(|e| e.file_name().to_string_lossy().into_owned()).collect()
        };
        let context =
            Context { schema: &|_| schema.clone(), import: &import, read: &read, list: &list, ..Context::NONE };
        for p in check(File { format, path, text: &text }, &context) {
            let line = text[..p.span.start].matches('\n').count() + 1;
            println!("{}:{line}: {:?}: {}", path.display(), p.severity, p.message);
        }
    }
    eprintln!("{files} files in {:.1?}", started.elapsed());
}
