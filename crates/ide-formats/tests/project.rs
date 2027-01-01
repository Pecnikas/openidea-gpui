//! Formats that look at the project around the file. `|` stands for the caret.

use ide_formats::{Context, DiskFiles, Entry, File, Files, Format, Project, Severity};
use std::path::Path;

struct Folder {
    dir: tempfile::TempDir,
    files: DiskFiles,
}

impl Folder {
    fn new(files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in files {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let files = DiskFiles { root: dir.path().to_owned() };
        Self { dir, files }
    }

    fn with<T>(&self, path: &str, run: impl FnOnce(Format, &Context<'_>) -> T) -> T {
        let index = || {
            fn below(files: &DiskFiles, folder: &str, out: &mut Vec<String>) {
                for (name, entry) in files.list(folder) {
                    let path = if folder == "." { name } else { format!("{folder}/{name}") };
                    match entry {
                        Entry::Folder => below(files, &path, out),
                        Entry::File => out.push(path),
                    }
                }
            }
            let mut out = Vec::new();
            below(&self.files, ".", &mut out);
            out.sort();
            Some(out)
        };
        let project = Project { files: &self.files, path, contexts: &[] };
        let language = if path.ends_with("CODEOWNERS") { "codeowners" } else { "ignore" };
        let format = Format::of(language, Path::new(path)).unwrap();
        assert!(self.dir.path().is_dir());
        run(format, &Context { project: Some(project), indexed: &index, ..Context::NONE })
    }

    fn problems(&self, path: &str, text: &str) -> Vec<(usize, String)> {
        self.with(path, |format, context| {
            let found = ide_formats::check(File { format, path: Path::new(path), text }, context);
            let line = |at: usize| text[..at].matches('\n').count() + 1;
            found.into_iter().map(|p| (line(p.span.start), p.code.to_owned())).collect()
        })
    }

    fn labels(&self, path: &str, marked: &str) -> Vec<String> {
        let (at, text) = (marked.find('|').unwrap(), marked.replace('|', ""));
        self.with(path, |format, context| {
            let found = ide_formats::complete(File { format, path: Path::new(path), text: &text }, at, context);
            found.into_iter().map(|i| i.label).collect()
        })
    }

    fn hover(&self, path: &str, text: &str) -> String {
        self.with(path, |format, context| {
            ide_formats::hover(File { format, path: Path::new(path), text }, 0, context).unwrap_or_default().1
        })
    }
}

fn shop() -> Folder {
    Folder::new(&[
        ("src/main.rs", ""),
        ("src/api/mod.rs", ""),
        ("docs/guide.md", ""),
        ("README.md", ""),
        ("build/a.log", ""),
        ("build/b.log", ""),
        (".github/CODEOWNERS", ""),
    ])
}

#[test]
fn code_owners() {
    let shop = shop();
    let text = "* @all\n/docs/ @docs\n/doc/ @docs\n*.py @snakes\n/src/api/ @org/api\n";
    let gone = |line| (line, "unmatched-rule".to_owned());
    assert_eq!(shop.problems(".github/CODEOWNERS", text), [gone(3), gone(4)]);
    assert_eq!(shop.labels(".github/CODEOWNERS", "/s|"), [".github", "build", "docs", "src", "README.md"]);
    assert_eq!(shop.labels(".github/CODEOWNERS", "/src/|"), ["api", "main.rs"]);
    assert_eq!(shop.labels(".github/CODEOWNERS", "* @all\n/src |"), ["@all"]);
    assert_eq!(shop.hover(".github/CODEOWNERS", "*.md @docs"), "Matches 2 paths:\n\n- `README.md`\n- `docs/guide.md`");
}

#[test]
fn exclusions_of_code_owners() {
    let project = Folder::new(&[("src/main.rs", ""), ("src/gen/api.rs", ""), ("tests/generated/a.rs", "")]);
    let text = "/src/ @dev\n!/src/gen/\n";
    let wrong = (2, "owners-negation".to_owned());
    assert_eq!(project.problems(".github/CODEOWNERS", text), [wrong]);
    assert_eq!(project.problems(".gitlab/CODEOWNERS", text), []);
    // Nothing tells whose file it is.
    for path in ["CODEOWNERS", "docs/CODEOWNERS"] {
        assert_eq!(project.problems(path, text), [], "{path}");
    }
    let sections = "[Tests]\n/tests/ @qa\n!/tests/generated/\n/tests/generated/a.rs @dev\n";
    assert_eq!(project.problems("CODEOWNERS", sections), [(4, "overridden-owners".to_owned())]);

    // The hover and Go to Declaration leave the excluded files out.
    assert_eq!(project.hover(".gitlab/CODEOWNERS", text), "Matches 1 path:\n\n- `src/main.rs`");
    assert_eq!(project.hover(".gitlab/CODEOWNERS", "!/src/gen/\n/src/ @dev"), "Matches 1 path:\n\n- `src/gen/api.rs`");
    assert_eq!(
        project.hover(".gitlab/CODEOWNERS", "/tests/ @qa\n!*.rs\n"),
        "Nothing in the project matches, apart from files that `!` excludes"
    );
    assert_eq!(project.hover("CODEOWNERS", text), "Matches 2 paths:\n\n- `src/gen/api.rs`\n- `src/main.rs`");

    // GitLab's pipeline tells too.
    let pipeline = Folder::new(&[("src/main.rs", ""), ("src/gen/api.rs", ""), (".gitlab-ci.yml", "")]);
    for path in ["CODEOWNERS", "docs/CODEOWNERS"] {
        assert_eq!(pipeline.hover(path, text), "Matches 1 path:\n\n- `src/main.rs`", "{path}");
    }
    assert_eq!(pipeline.problems(".github/CODEOWNERS", text), [(2, "owners-negation".to_owned())]);
}

/// Before the index is ready the folders are read, and a folder can be excluded in part.
#[test]
fn exclusions_without_the_index() {
    let project = Folder::new(&[("src/main.rs", ""), ("src/gen/api.rs", "")]);
    let found = project.with(".gitlab/CODEOWNERS", |format, context| {
        let context = Context { indexed: &|| None, ..*context };
        let file = File { format, path: Path::new(".gitlab/CODEOWNERS"), text: "/src/ @dev\n!/src/gen/\n" };
        ide_formats::hover(file, 0, &context).unwrap().1
    });
    assert_eq!(found, "Matches 1 path:\n\n- `src/main.rs`");
}

#[test]
fn ignore_files() {
    let shop = shop();
    assert_eq!(shop.problems(".gitignore", "*.log\nnot-yet/\n"), []);
    assert_eq!(shop.hover(".gitignore", "*.log"), "Matches 2 paths:\n\n- `build/a.log`\n- `build/b.log`");
    assert_eq!(shop.hover(".gitignore", "/build/"), "Matches 1 path:\n\n- `build/`");
    assert_eq!(shop.hover("src/.gitignore", "api"), "Matches 1 path:\n\n- `src/api/`");
    assert_eq!(shop.labels("src/.gitignore", "!/|"), ["api", "main.rs"]);
    // Docker's `*.log` stays at the top.
    assert_eq!(shop.hover(".dockerignore", "*.log"), "Nothing in the project matches");
    assert_eq!(shop.hover(".dockerignore", "**/*.log"), "Matches 2 paths:\n\n- `build/a.log`\n- `build/b.log`");
    assert_eq!(shop.problems(".dockerignore", "*.log\n"), [(1, "top-only".to_owned())]);
    assert_eq!(Format::of("ignore", Path::new(".hgignore")), None);
}

#[test]
fn fixes_do_what_they_say() {
    let fixed = |format, path: &str, text: &str| {
        let fixes = ide_formats::fixes(File { format, path: Path::new(path), text }, &Context::NONE);
        let fix = fixes.into_iter().next().expect("a fix");
        let mut out = text.to_owned();
        out.replace_range(fix.span, &fix.text);
        out
    };
    assert_eq!(fixed(Format::Ignore, ".gitignore", "a\r\nb\r\na\r\nc"), "a\r\nb\r\nc");
    assert_eq!(fixed(Format::Ignore, ".gitignore", "a\nout\\bin\n"), "a\nout/bin\n");
    assert_eq!(fixed(Format::Dockerfile, "Dockerfile", "FROM a:1\r\nRUM x\r\n"), "FROM a:1\r\nRUN x\r\n");
}

/// Line breaks of Windows change neither the problems nor their places.
#[test]
fn windows_line_breaks() {
    let cases = [
        (
            Format::Dockerfile,
            "# escape=`\nFROM a:1 AS b\nRUN x `\n  && y\nRUN <<EOF\nz\nEOF\nCOPY --from=c C:\\a C:\\b\\\nENV A\n",
        ),
        (Format::Ignore, "a\nbuild/\n!build/x\na\n*.log # b\n"),
        (Format::Dockerignore, "a\n*.log\na\n[b\n"),
        (Format::CodeOwners, "/a/ @x\n* @y\n/b z\n"),
    ];
    for (format, text) in cases {
        let found = |text: &str| -> Vec<(usize, usize, String, Severity)> {
            let place =
                |at: usize| (text[..at].matches('\n').count(), at - text[..at].rfind('\n').map_or(0, |i| i + 1));
            let all = ide_formats::check(File { format, path: Path::new("x"), text }, &Context::NONE).into_iter();
            all.map(|p| (place(p.span.start).0, place(p.span.start).1, p.message, p.severity)).collect()
        };
        assert!(!found(text).is_empty());
        assert_eq!(found(text), found(&text.replace('\n', "\r\n")), "{format:?}");
    }
}

/// A long list of rules is still checked while one types.
#[test]
fn long_ignore_files_stay_fast() {
    let rules: String = (0..1500).map(|i| format!("dir{i}/*.log\n*.ext{i}\n!keep{}\n", i % 7)).collect();
    let started = std::time::Instant::now();
    for (format, name) in [(Format::Ignore, ".gitignore"), (Format::Dockerignore, ".dockerignore")] {
        ide_formats::check(File { format, path: Path::new(name), text: &rules }, &Context::NONE);
    }
    let owners: String = (0..1500).map(|i| format!("/dir{i}/**/*.log @a\n")).collect();
    ide_formats::check(
        File { format: Format::CodeOwners, path: Path::new("CODEOWNERS"), text: &owners },
        &Context::NONE,
    );
    assert!(started.elapsed().as_secs() < 10, "{:?}", started.elapsed());
}
