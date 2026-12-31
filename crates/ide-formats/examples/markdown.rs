//! Checks the links of every Markdown file below a folder:
//! `cargo run --release -p ide-formats --example markdown -- <folder>`. Prints `file:line: message` for each problem.
//! With `--generate <files>` the folder is filled with a project first, and what the editor waits for is measured.

use ide_formats::markdown::is_held;
use ide_formats::{Context, DiskFiles, File, Format, Project, Support, check};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn generate(root: &Path, files: usize) {
    for n in 0..files {
        let folder = root.join(format!("part-{}", n / 50));
        std::fs::create_dir_all(&folder).expect("a folder");
        let mut text = format!("# Page {n}\n\n[Setup](#setup) [all](../part-0/page-0.md#setup)\n");
        for section in 0..20 {
            let to = (n * 7 + section * 13) % files;
            let words = "Some words that make up a paragraph of the usual length. ".repeat(6);
            text += &format!(
                "\n## Section {section}\n\n{words}[p{to}](../part-{}/page-{to}.md#section-{section})\n",
                to / 50
            );
        }
        text += "\n## Setup\n\n```sh\nmake\n```\n";
        std::fs::write(folder.join(format!("page-{n}.md")), text).expect("a file");
    }
}

fn median(mut all: Vec<Duration>) -> Duration {
    all.sort();
    all[all.len() / 2]
}

/// Memory of the process that is not shared, in MB.
fn memory() -> f64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = status.lines().find_map(|l| l.strip_prefix("RssAnon:"));
    line.and_then(|l| l.split_whitespace().next()?.parse::<f64>().ok()).unwrap_or_default() / 1024.0
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let root = PathBuf::from(args.first().expect("a folder")).canonicalize().expect("a folder that exists");
    let generated = args.iter().position(|a| a == "--generate").map(|i| args[i + 1].parse().expect("a number"));
    if let Some(files) = generated {
        generate(&root, files);
    }
    let walk = ignore::WalkBuilder::new(&root).hidden(false).filter_entry(|e| e.file_name() != ".git").build();
    let all: Vec<PathBuf> = walk.flatten().map(|e| e.into_path()).filter(|p| p.is_file()).collect();
    let name = |p: &Path| p.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
    let mut names: Vec<String> = all.iter().map(|p| name(p)).collect();
    names.sort();
    let disk = DiskFiles { root: root.clone() };
    let format = Format::of("markdown", Path::new("a.md")).unwrap();
    let ask = |path: &Path, run: &dyn Fn(File<'_>, &Context<'_>)| {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let relative = name(path);
        let context = Context {
            root: Some(&root),
            read: &|p| std::fs::read_to_string(p).ok(),
            files: &|accepts| all.iter().filter(|p| accepts(p)).cloned().collect(),
            project: Some(Project { files: &disk, path: &relative, contexts: &[] }),
            indexed: &|| Some(names.clone()),
            ..Context::NONE
        };
        run(File { format, path, text: &text }, &context);
    };
    let timed = |path: &Path, run: &dyn Fn(File<'_>, &Context<'_>)| {
        let started = Instant::now();
        ask(path, run);
        started.elapsed()
    };
    let support: &dyn Support = format.support().unwrap();
    let markdown: Vec<&PathBuf> =
        all.iter().filter(|p| p.extension().is_some_and(|e| e == "md" || e == "markdown")).collect();
    if generated.is_some() {
        let page = root.join("part-0/page-0.md");
        let checked = |f: File<'_>, c: &Context<'_>| assert_eq!(check(f, c), []);
        println!("nothing read:         {:.1} MB", memory());
        println!("first check:          {:.2?}", timed(&page, &checked));
        println!("held after it:        {:.1} MB", memory());
        println!("check while typing:   {:.2?}", median((0..200).map(|_| timed(&page, &checked)).collect()));
        let usages = |f: File<'_>, c: &Context<'_>| {
            let at = f.text.rfind("## Setup").unwrap() + 4;
            assert!(support.references(f, at, c).len() > markdown.len());
        };
        println!("first usages:         {:.1?}", timed(&page, &usages));
        println!("held after it:        {:.1} MB", memory());
        println!("usages again:         {:.1?}", timed(&page, &usages));
        support.changed(&root.join("part-1/page-60.md"));
        println!("after a file changed: {:.1?}", timed(&page, &usages));
        support.release();
        assert!(!is_held(&root));
        return;
    }
    let started = Instant::now();
    for path in &markdown {
        ask(path, &|file, context| {
            for p in check(file, context) {
                let line = file.text[..p.span.start].matches('\n').count() + 1;
                println!("{}:{line}: {} [{}]", name(path), p.message, p.code);
            }
        });
    }
    eprintln!("{} files in {:.1?}", markdown.len(), started.elapsed());
}
