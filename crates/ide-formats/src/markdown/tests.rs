//! `|` stands for the caret.

use super::*;
use crate::{DiskFiles, Format, Project, check, complete, definition, fixes, hover, names, references};
use core::prelude::v1::test;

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

    fn all(&self) -> Vec<PathBuf> {
        fn below(folder: &Path, out: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(folder).unwrap().flatten() {
                if entry.path().is_dir() { below(&entry.path(), out) } else { out.push(entry.path()) }
            }
        }
        let mut out = Vec::new();
        below(self.dir.path(), &mut out);
        out.sort();
        out
    }

    fn with<T>(&self, path: &str, text: &str, run: impl FnOnce(File<'_>, &Context<'_>) -> T) -> T {
        let whole = path.split('/').fold(self.dir.path().to_owned(), |at, part| at.join(part));
        let names = || self.all().iter().filter_map(|p| relative(self.dir.path(), p)).collect();
        let context = Context {
            root: Some(self.dir.path()),
            read: &|p| std::fs::read_to_string(p).ok(),
            files: &|accepts| self.all().into_iter().filter(|p| accepts(p)).collect(),
            project: Some(Project { files: &self.files, path, contexts: &[] }),
            indexed: &|| Some(names()),
            ..Context::NONE
        };
        let format = Format::of("markdown", &whole).unwrap();
        run(File { format, path: &whole, text }, &context)
    }

    /// The marked text of each problem, with its code after `markdown-`. The same with either line break.
    fn problems(&self, path: &str, text: &str) -> Vec<(String, String)> {
        let found = |text: &str| {
            let problems = self.with(path, text, check);
            let of = |p: Problem| (text[p.span].to_owned(), p.code.trim_start_matches("markdown-").to_owned());
            problems.into_iter().map(of).collect::<Vec<_>>()
        };
        let lf = text.replace("\r\n", "\n");
        let all = found(&lf);
        assert_eq!(found(&lf.replace('\n', "\r\n")), all, "with CRLF");
        all
    }

    fn at<T>(&self, path: &str, marked: &str, run: impl FnOnce(File<'_>, usize, &Context<'_>) -> T) -> T {
        let (at, text) = (marked.find('|').expect("a caret"), marked.replacen('|', "", 1));
        self.with(path, &text, |f, c| run(f, at, c))
    }

    /// The labels offered at the caret.
    fn offered(&self, path: &str, marked: &str) -> Vec<String> {
        self.at(path, marked, |f, at, c| complete(f, at, c).into_iter().map(|i| i.label).collect())
    }

    /// The text once `label` is chosen.
    fn chosen(&self, path: &str, marked: &str, label: &str) -> String {
        self.at(path, marked, |f, at, c| {
            let item = complete(f, at, c).into_iter().find(|i| i.label == label).expect("the item");
            format!("{}{}{}", &f.text[..item.replace.start], item.insert, &f.text[item.replace.end..])
        })
    }

    /// The file and the text at each target.
    fn shown(&self, text: &str, targets: Vec<Target>) -> Vec<(String, String)> {
        let of = |t: Target| match t.file {
            Some((path, text)) => (relative(self.dir.path(), &path).unwrap(), text[t.span].to_owned()),
            None => (String::new(), text[t.span].to_owned()),
        };
        targets.into_iter().map(of).collect()
    }

    fn defined(&self, path: &str, marked: &str) -> Vec<(String, String)> {
        self.at(path, marked, |f, at, c| self.shown(f.text, definition(f, at, c)))
    }

    fn used(&self, path: &str, marked: &str) -> Vec<(String, String)> {
        self.at(path, marked, |f, at, c| self.shown(f.text, references(f, at, c, false)))
    }

    fn hovered(&self, path: &str, marked: &str) -> Option<String> {
        self.at(path, marked, |f, at, c| hover(f, at, c).map(|(_, text)| text))
    }

    /// Every changed file as it is after the name at the caret became `name`; the file itself without a path.
    fn renamed(&self, path: &str, marked: &str, name: &str) -> BTreeMap<String, String> {
        self.at(path, marked, |f, at, c| {
            let mut files: BTreeMap<String, (String, Vec<(Span, String)>)> = BTreeMap::new();
            for change in Markdown.renamed(f, at, name, c) {
                let (path, text) = change.target.file.map_or((String::new(), f.text.to_owned()), |(p, text)| {
                    (relative(self.dir.path(), &p).unwrap(), text.to_string())
                });
                files.entry(path).or_insert((text, Vec::new())).1.push((change.target.span, change.text));
            }
            let done = |(mut text, mut edits): (String, Vec<(Span, String)>)| {
                edits.sort_by_key(|(span, _)| std::cmp::Reverse(span.start));
                edits.into_iter().for_each(|(span, new)| text.replace_range(span, &new));
                text
            };
            files.into_iter().map(|(path, file)| (path, done(file))).collect()
        })
    }

    /// The titles of the fixes and the text after the first.
    fn fixed(&self, path: &str, text: &str) -> Option<String> {
        let fix = self.with(path, text, fixes).into_iter().next()?;
        Some(format!("{}{}{}", &text[..fix.span.start], fix.text, &text[fix.span.end..]))
    }
}

fn some(all: &[(&str, &str)]) -> Vec<(String, String)> {
    all.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect()
}

const GUIDE: &str = "# Guide\n\nHow to use it.\n\n## Set up\n\nRun `make`.\n\n## Usage\n\n## Usage\n";

fn project() -> Folder {
    Folder::new(&[
        ("docs/guide.md", GUIDE),
        ("docs/план работ.md", "# План работ (2026)\n\n## Шаг первый\n\n## 安装 说明\n"),
        ("docs/a (b).md", "# A\n"),
        ("docs/img/logo.png", ""),
        ("docs/README.md", "# Docs\n"),
        ("LICENSE", ""),
        ("src/main.rs", ""),
        (".gitignore", "/build\n"),
    ])
}

#[test]
fn files_and_folders_that_do_not_exist_are_reported() {
    let f = project();
    let text = "[a](docs/guide.md) [b](docs/) [c](./LICENSE \"title\") [d](docs/gone.md) ![e](docs/img/no.png)\n\
        ![f](<docs/img/logo.png>) [g](docs/gone/) [h][l] [i](docs/img/logo.png?raw=true)\n\n[l]: ../outside.md\n[m]: nope.md 'x'\n\n\
        <img src=\"docs/img/x.png\"> <a href='docs/guide.md'>x</a>\n\n[![n](docs/n.png)](docs/guide.md)\n";
    let missing = ["docs/gone.md", "docs/img/no.png", "docs/gone/", "nope.md", "docs/img/x.png", "docs/n.png"];
    assert_eq!(f.problems("README.md", text), missing.map(|m| (m.to_owned(), "missing-file".to_owned())));
    assert_eq!(
        f.problems("docs/new.md", "[a](guide.md) [b](../LICENSE) [c](img) [d](../src/main.rs#L10) [e](.)\n"),
        []
    );
    let message = f.with("a.md", "[x](no/)[y](b.md)", check);
    let message: Vec<String> = message.into_iter().map(|p| p.message).collect();
    assert_eq!(message, ["Folder \"no/\" does not exist", "File \"b.md\" does not exist"]);
}

#[test]
fn what_is_no_link_of_the_project_is_left_alone() {
    let f = project();
    let text = "[a](https://example.com/x.md) [b](mailto:a@b.c) [c](//example.com/x) [d]({{ base }}/x.md) [e](${ROOT}/x.md)\n\
        [f](/docs/nothing) [g](../../issues/12) [h](../blob/main/x.md) `[i](no.md)` [j]() [k](#) [l](www.example.com)\n\
        [m](%zz.md) [n](@site/x.md) [o](~/x.md) [p](build/report.html) [q](docs/{{page}}.md) [r](me@example.com) [s](#top)\n\n\
        ```\n[t](no.md)\n<img src=\"no.png\">\n```\n\n    [u](no.md)\n\n<!-- [v](no.md) <img src=\"no.png\"> -->\n\n\\[w](no.md)\n\n[//]: # (x)\n";
    assert_eq!(f.problems("README.md", text), []);
    // Front matter is not Markdown.
    assert_eq!(f.problems("README.md", "---\ntitle: \"[a](no.md)\"\n---\n\n[b](LICENSE)\n"), []);
    // From the root when there is such a file.
    assert_eq!(f.problems("docs/new.md", "[a](/docs/guide.md#no)\n"), some(&[("no", "missing-heading")]));
}

#[test]
fn pages_of_a_site_are_linked_without_their_extension() {
    let f = project();
    assert_eq!(f.problems("README.md", "[a](docs/guide) [b](docs/guide.html#set-up)\n"), []);
    assert_eq!(f.problems("README.md", "[a](docs/other)\n"), some(&[("docs/other", "missing-file")]));
    std::fs::write(f.dir.path().join("mkdocs.yml"), "").unwrap();
    assert_eq!(f.problems("README.md", "[a](docs/other) [b](no.md)\n"), some(&[("no.md", "missing-file")]));
}

#[test]
fn headings_are_found_by_their_anchors() {
    let f = project();
    let good = "# Main\n\n## A & B\n\n## `code` [link](LICENSE) *em*\n\n## Main\n\n## What's new?\n\n### snake_case v1.2\n\n\
        <a name=\"Old\"></a> <h2 id='own'>x</h2>\n\n## Named {#given}\n\nSetext\n---\n\n> ## Quoted\n\n\
        [1](#main) [2](#main-1) [3](#a--b) [4](#a-b) [5](#code-link-em) [6](#Old) [7](#own) [8](#given) [9](#setext)\n\
        [10](#quoted) [11](#whats-new) [12](#snake_case-v12) [13](#snake-case-v1-2) [14](#Main) [15](docs/guide.md#usage-1)\n\
        [16](#named) [17](docs/guide.md#L3) [18](#user-content-main) [19](docs/guide.md#:~:text=make) [20](#what-s-new)\n";
    assert_eq!(f.problems("README.md", good), []);
    let bad = "# Main\n\n[1](#main-1) [2](docs/guide.md#nothing) [3](#a)\n\n```\n# A\n```\n";
    let missing = [("main-1", "missing-heading"), ("nothing", "missing-heading"), ("a", "missing-heading")];
    assert_eq!(f.problems("README.md", bad), some(&missing));
}

#[test]
fn names_in_other_alphabets_are_read_whole() {
    let f = project();
    let good = "[а](docs/план%20работ.md) [б](<docs/план работ.md#шаг-первый>) [в](docs/%D0%BF%D0%BB%D0%B0%D0%BD%20%D1%80%D0%B0%D0%B1%D0%BE%D1%82.md#安装-说明)\n\
        [г](docs/план%20работ.md#%D1%88%D0%B0%D0%B3-%D0%BF%D0%B5%D1%80%D0%B2%D1%8B%D0%B9) [д](docs/a%20\\(b\\).md) [е](<docs/a (b).md>) [ё](docs/план%20работ.md#план-работ-2026)\n";
    assert_eq!(f.problems("Начало.md", good), []);
    let bad = "[а](docs/плана.md) ![图](docs/图.png) [й](docs/план%20работ.md#шаг-второй)\n\n[т][нет метки]\n";
    let missing = [
        ("docs/плана.md", "missing-file"),
        ("docs/图.png", "missing-file"),
        ("шаг-второй", "missing-heading"),
        ("нет метки", "undefined-label"),
    ];
    assert_eq!(f.problems("Начало.md", bad), some(&missing));
    // Every place of such a text can be asked about.
    f.with("Начало.md", bad, |file, c| {
        for at in (0..=bad.len()).filter(|i| bad.is_char_boundary(*i)) {
            complete(file, at, c);
            hover(file, at, c);
            definition(file, at, c);
            references(file, at, c, false);
            Markdown.renamed(file, at, "Новый 名", c);
        }
    });
}

#[test]
fn labels_nobody_defines_are_reported() {
    let f = project();
    let text = "[a][one] [b][Two  words] ![c][no] [one] [d][] list[0][1] [1][2] [x][^1] [e][{{ y }}] map[a][b] `[f][no]`\n\n\
        [one]: LICENSE\n[two words]: https://example.com\n\n[^1]: note\n";
    assert_eq!(f.problems("README.md", text), some(&[("no", "undefined-label")]));
    // Its address is checked once, where it is written.
    assert_eq!(f.problems("README.md", "[a][x] [b][x]\n\n[x]: no.md\n"), some(&[("no.md", "missing-file")]));
}

#[test]
fn letters_in_the_wrong_case_are_reported_with_the_right_ones() {
    let f = project();
    let text = "[a](Docs/Guide.md#set-up)\n";
    assert_eq!(f.problems("README.md", text), some(&[("Docs/Guide.md", "missing-file")]));
    assert_eq!(f.fixed("README.md", text).as_deref(), Some("[a](docs/guide.md#set-up)\n"));
}

#[test]
fn the_only_likely_name_is_offered() {
    let f = project();
    for (text, wanted) in [
        ("[a](docs/giude.md)", Some("[a](docs/guide.md)")),
        ("[a](./docs/giude.md#usage)", Some("[a](./docs/guide.md#usage)")),
        // Moved.
        ("[a](guide.md)", Some("[a](docs/guide.md)")),
        ("[a](docs/a%20(d).md)", Some("[a](docs/a%20%28b%29.md)")),
        ("[a](<docs/a (d).md>)", Some("[a](<docs/a (b).md>)")),
        ("[a](docs/guide.md#setup)", Some("[a](docs/guide.md#set-up)")),
        ("[a](docs/im/)", Some("[a](docs/img/)")),
        ("[a](docs/план%20рабат.md)", Some("[a](docs/план%20работ.md)")),
        ("[a][lable]\n\n[label]: LICENSE", Some("[a][label]\n\n[label]: LICENSE")),
        // Two are as near.
        ("[a][tab]\n\n[tap]: LICENSE\n[tax]: LICENSE", None),
        ("[a](docs/nothing-like-it.md)", None),
    ] {
        assert_eq!(f.fixed("README.md", text).as_deref(), wanted, "{text}");
    }
}

#[test]
fn paths_are_completed() {
    let f = project();
    assert_eq!(f.offered("README.md", "[a](|)"), ["docs/", "src/", "LICENSE"]);
    let docs = ["a (b).md", "guide.md", "README.md", "план работ.md", "img/"];
    assert_eq!(f.offered("README.md", "[a](docs/|)"), docs);
    assert_eq!(f.offered("README.md", "see [a](docs/gu|"), docs);
    assert_eq!(f.offered("docs/guide.md", "[a](|)"), ["a (b).md", "README.md", "план работ.md", "img/"]);
    assert_eq!(f.offered("docs/guide.md", "![a](img/|)"), ["logo.png"]);
    assert_eq!(f.offered("docs/guide.md", "[a]: ../|"), ["docs/", "src/", "LICENSE"]);
    assert_eq!(f.offered("docs/guide.md", "[a](/s|)"), ["docs/", "src/", "LICENSE"]);
    assert_eq!(f.offered("docs/guide.md", "[a](../../|)"), <[&str; 0]>::default());
    assert_eq!(f.chosen("README.md", "[a](docs/a|bc.md#x)", "a (b).md"), "[a](docs/a%20%28b%29.md#x)");
    assert_eq!(f.chosen("README.md", "[a](<docs/|>)", "a (b).md"), "[a](<docs/a (b).md>)");
    assert_eq!(f.chosen("README.md", "[a](d|)", "docs/"), "[a](docs/)");
    assert_eq!(f.chosen("README.md", "[a](docs/п|)", "план работ.md"), "[a](docs/план%20работ.md)");
    for nothing in ["text (|)", "`[a](|)`", "```\n[a](|)\n```", "[a](LICENSE) |", "[a](https://|)", "# |", "a/|"] {
        assert_eq!(f.offered("README.md", nothing), <[&str; 0]>::default(), "{nothing}");
    }
}

#[test]
fn headings_and_labels_are_completed() {
    let f = project();
    assert_eq!(f.offered("README.md", "[a](docs/guide.md#|)"), ["guide", "set-up", "usage", "usage-1"]);
    assert_eq!(f.offered("README.md", "# One\n\n[a](#|)\n\n## Two"), ["one", "two"]);
    assert_eq!(f.chosen("README.md", "[a](docs/guide.md#s|x)", "set-up"), "[a](docs/guide.md#set-up)");
    assert_eq!(f.offered("README.md", "[a](docs/план%20работ.md#|)"), ["план-работ-2026", "шаг-первый", "安装-说明"]);
    let text = "[a][|] [b]\n\n[One two]: LICENSE\n[b]: https://example.com\n";
    assert_eq!(f.offered("README.md", text), ["One two", "b"]);
    assert_eq!(f.chosen("README.md", text, "One two"), text.replace('|', "One two"));
}

#[test]
fn a_link_shows_where_it_leads() {
    let f = project();
    let shown = |marked: &str| f.hovered("README.md", marked);
    assert_eq!(shown("[|a](docs/guide.md#set-up)").as_deref(), Some("`docs/guide.md`\n\n**Set up**\n\nRun `make`."));
    assert_eq!(shown("[a](docs/gu|ide.md)").as_deref(), Some("`docs/guide.md`\n\n**Guide**\n\nHow to use it."));
    assert_eq!(shown("[a][|x]\n\n[x]: docs/img/").as_deref(), Some("`docs/img/`"));
    assert_eq!(shown("[a][|x]\n\n[x]: https://example.com").as_deref(), Some("`https://example.com`"));
    assert_eq!(shown("[a](|no.md)"), None);
    assert_eq!(shown("te|xt"), None);
    let long = format!(
        "[a](#b|)\n\n# B\n\n[x](y.md) ![z](https://example.com/z.png)<br>and **bold**\n\n{}\n",
        "слово ".repeat(400)
    );
    let text = shown(&long).unwrap();
    assert!(text.starts_with("`README.md`\n\n**B**\n\nx and **bold**\n\nслово"), "{text}");
    assert!(text.ends_with("слово\n\n…") && text.len() < 1000, "{text}");
    let code = shown(&format!("[a](#b|)\n\n# B\n\n```sh\n{}```\n", "make\n".repeat(40))).unwrap();
    assert!(code.ends_with("make\n```\n\n…"), "{code}");
}

#[test]
fn links_and_labels_lead_to_what_they_name() {
    let f = project();
    let to = |marked: &str| f.defined("README.md", marked);
    assert_eq!(to("[a](docs/guide.md#usa|ge)"), some(&[("docs/guide.md", "Usage")]));
    assert_eq!(to("[|a](docs/guide.md)"), some(&[("docs/guide.md", "")]));
    assert_eq!(to("[a](#o|ne)\n\n# One #\n"), some(&[("", "One")]));
    assert_eq!(to("[a][o|ne]\n\n[One]: LICENSE\n"), some(&[("", "One")]));
    assert_eq!(to("[a][one]\n\n[One]: docs/gu|ide.md\n"), some(&[("docs/guide.md", "")]));
    assert_eq!(to("[a](|no.md)"), []);
    assert_eq!(to("[a](|LICENSE)"), []);
}

#[test]
fn usages_of_a_heading_are_found_in_every_file() {
    let f = project();
    std::fs::write(f.dir.path().join("a.md"), "[x](docs/guide.md#set-up) [y](docs/guide.md) [z](docs/guide#set-up)\n")
        .unwrap();
    std::fs::write(f.dir.path().join("docs/b.mdx"), "<Card>\n  [x](./guide.md#set-up)\n</Card>\n").unwrap();
    let own = "# Guide\n\n[s](#set-up)\n\n## Se|t up\n";
    let links = [("a.md", "set-up"), ("a.md", "set-up"), ("docs/b.mdx", "set-up"), ("", "set-up")];
    assert_eq!(f.used("docs/guide.md", own), some(&links));
    // From a link to it, and of the file itself.
    assert_eq!(f.used("a.md", "[x](docs/guide.md#s|et-up)").len(), 2);
    assert_eq!(f.used("a.md", "[x](docs/|guide.md) [y](#z)").len(), 2);
    let labels = "[a][x] [x] [b][ X ]\n\n[x]: LICENSE\n[y]: LICENSE\n[X]: LICENSE\n";
    f.with("README.md", labels, |file, _| {
        let names = names(file);
        assert_eq!(names.len(), 2);
        assert_eq!((names[0].declared.len(), names[0].used.len()), (2, 3));
    });
}

#[test]
fn a_heading_is_renamed_with_the_links_to_it() {
    let f = project();
    std::fs::write(
        f.dir.path().join("a.md"),
        "[x](docs/guide.md#usage) [y](docs/guide.md#usage-1) [z](docs/guide.md#set-up)\n",
    )
    .unwrap();
    let own = "[t](#usage)\n\n## Set up\n\n## Us|age ##\n\n## Usage\n";
    let done = f.renamed("docs/guide.md", own, "Как пользоваться");
    // The second one is the first now.
    assert_eq!(
        done["a.md"],
        "[x](docs/guide.md#как-пользоваться) [y](docs/guide.md#usage) [z](docs/guide.md#set-up)\n"
    );
    assert_eq!(done[""], "[t](#как-пользоваться)\n\n## Set up\n\n## Как пользоваться ##\n\n## Usage\n");
    assert_eq!(f.renamed("docs/guide.md", own, "a\nb"), BTreeMap::new());
    assert_eq!(f.renamed("docs/guide.md", "te|xt", "b"), BTreeMap::new());

    let escaped = "[a](#%D1%88%D0%B0%D0%B3)\n\n# Ш|аг\n";
    assert_eq!(f.renamed("b.md", escaped, "Ход")[""], "[a](#%D1%85%D0%BE%D0%B4)\n\n# Ход\n");
}

#[test]
fn a_link_to_another_file_of_a_like_name_stays() {
    let links = "[a](guide.md#start) [b](Guide.md#start) [c](page.html#start) [d](page#start) [e](page.md#start)\n";
    let files = [("docs/a.md", links), ("docs/Guide.md", "# Start\n"), ("docs/guide.md", "# Start\n")];
    let f = Folder::new(&[&files[..], &[("docs/page.md", "# Start\n"), ("docs/page.html", "<h1>")]].concat());
    // Not on a disk that takes the two for one file.
    if f.all().len() == 5 {
        let done = f.renamed("docs/Guide.md", "# St|art\n", "Begin");
        assert_eq!(done["docs/a.md"], links.replace("Guide.md#start", "Guide.md#begin"));
        assert_eq!(f.used("docs/guide.md", "# St|art\n").len(), 1);
    }
    let done = f.renamed("docs/page.md", "# St|art\n", "Begin");
    let renamed = links.replace("(page#start", "(page#begin").replace("page.md#start", "page.md#begin");
    assert_eq!(done["docs/a.md"], renamed);
}

#[test]
fn a_note_is_the_one_nearest_to_the_link() {
    let link = "[[log#Start]] [[./log#Start]]\n";
    let log = "# Start\n";
    let f =
        Folder::new(&[(".obsidian/x", ""), ("a/x.md", link), ("a/log.md", log), ("b/x.md", link), ("b/log.md", log)]);
    let done = f.renamed("b/log.md", "# St|art\n", "Begin");
    assert_eq!(done.keys().collect::<Vec<_>>(), ["", "b/x.md"]);
    assert_eq!(done["b/x.md"], link.replace("Start", "Begin"));
}

#[test]
fn a_label_is_renamed_without_changing_what_is_shown() {
    let f = project();
    let text = "[a][one] [one][] [one] ![one]\n\n[o|ne]: LICENSE\n[two]: LICENSE\n";
    let done = "[a][uno] [one][uno] [one][uno] ![one][uno]\n\n[uno]: LICENSE\n[two]: LICENSE\n";
    assert_eq!(f.renamed("README.md", text, "uno")[""], done);
    assert_eq!(f.renamed("README.md", text, "Two"), BTreeMap::new());
}

#[test]
fn notes_are_links_only_in_the_projects_that_have_them() {
    let text = "[[Guide]] [[guide#Set up|here]] [[#Own]] [[no note]] [[Guide#No such]] ![[logo.png]] [[Guide#^block]]\n\n# Own\n";
    let f = project();
    assert_eq!(f.problems("README.md", text), []);
    assert_eq!(f.offered("README.md", "[[|"), <[&str; 0]>::default());
    std::fs::create_dir(f.dir.path().join(".obsidian")).unwrap();
    std::fs::write(f.dir.path().join("docs/titled.md"), "# Известное имя\n").unwrap();
    let wrong = [("no note", "missing-note"), ("No such", "missing-heading")];
    assert_eq!(f.problems("README.md", text), some(&wrong));
    assert_eq!(f.problems("README.md", "[[известное имя]] [[План Работ]] [[docs/guide]]\n"), []);
    assert_eq!(f.offered("README.md", "[[|]]"), ["README", "a (b)", "guide", "titled", "план работ"]);
    assert_eq!(f.offered("README.md", "[[guide#|]]"), ["Guide", "Set up", "Usage", "Usage"]);
    assert_eq!(f.defined("README.md", "[[gui|de#Usage]]"), some(&[("docs/guide.md", "Usage")]));
    assert_eq!(f.fixed("README.md", "[[giude]]").as_deref(), Some("[[guide]]"));
    std::fs::write(f.dir.path().join("a.md"), "[[guide#Set up|x]] [y](docs/guide.md#set-up)\n").unwrap();
    Markdown.changed(&f.dir.path().join("a.md"));
    let done = f.renamed("docs/guide.md", &GUIDE.replace("## Set", "## |Set"), "Install");
    assert_eq!(done["a.md"], "[[guide#Install|x]] [y](docs/guide.md#install)\n");
}

#[test]
fn the_headings_of_mdx_are_known_without_its_components() {
    let f = Folder::new(&[("a.mdx", "import X from './x'\n\n<Card>\n  ## In card\n</Card>\n\n## После\n")]);
    assert_eq!(f.defined("b.md", "[x](a.mdx#in-c|ard)"), some(&[("a.mdx", "In card")]));
    assert_eq!(f.defined("b.md", "[x](a.mdx#посл|е)"), some(&[("a.mdx", "После")]));
    // One of them may make this one.
    assert_eq!(f.problems("b.md", "[x](a.mdx#generated)\n"), []);
}

#[test]
fn only_what_a_shown_file_links_to_wakes_its_check() {
    let f = project();
    f.problems("README.md", "[a](docs/guide.md) [b](docs/later.md) [c](new/page.md)\n");
    let changed = |path: &str| Markdown.changed(&path.split('/').fold(f.dir.path().to_owned(), |at, p| at.join(p)));
    for path in ["docs/guide.md", "docs/later.md", "docs/Later.md", "docs", "new"] {
        assert!(changed(path), "{path}");
    }
    for path in ["docs/README.md", "src/main.rs", "do", "docs/guides/x.md"] {
        assert!(!changed(path), "{path}");
    }
    // What was read is read again.
    assert_eq!(f.problems("README.md", "[a](docs/guide.md#new)\n"), some(&[("new", "missing-heading")]));
    std::fs::write(f.dir.path().join("docs/guide.md"), "# New\n").unwrap();
    assert!(changed("docs/guide.md"));
    assert_eq!(f.problems("README.md", "[a](docs/guide.md#new)\n"), []);
}

#[test]
fn the_file_asked_about_first_is_known_to_the_next() {
    let a = "# A\n\n[b](b.md#b)\n";
    let f = Folder::new(&[("a.md", a), ("b.md", "# B\n")]);
    assert_eq!(f.used("a.md", "# |A\n\n[b](b.md#b)\n"), []);
    assert_eq!(f.used("b.md", "# |B\n"), some(&[("a.md", "b")]));
    assert_eq!(f.renamed("b.md", "# |B\n", "C")["a.md"], a.replace("#b", "#c"));
    // Its page goes with a change of it, as any other.
    std::fs::write(f.dir.path().join("a.md"), "# A\n").unwrap();
    Markdown.changed(&f.dir.path().join("a.md"));
    assert_eq!(f.used("b.md", "# |B\n"), []);
}

#[test]
fn a_file_with_many_links_is_read_once() {
    let links = "[x](docs/guide.md#set-up)\n".repeat(200);
    let f = Folder::new(&[("a.md", &links), ("b.md", &links), ("docs/guide.md", GUIDE)]);
    let read = std::cell::RefCell::new(BTreeMap::<PathBuf, usize>::new());
    f.with("docs/guide.md", GUIDE, |file, context| {
        let count = |p: &Path| {
            *read.borrow_mut().entry(p.to_owned()).or_default() += 1;
            (context.read)(p)
        };
        let context = Context { read: &count, ..*context };
        let at = GUIDE.find("Set up").unwrap();
        // Once for its page, which stays, and once for the text of each answer.
        for (n, renames) in [(2, true), (3, false)] {
            let targets: Vec<Target> = match renames {
                true => Markdown.renamed(file, at, "Install", &context).into_iter().map(|c| c.target).collect(),
                false => references(file, at, &context, false),
            };
            let texts: Vec<_> = targets.into_iter().filter_map(|t| t.file).collect();
            assert_eq!(texts.len(), 400);
            assert!(texts.iter().all(|(path, text)| {
                let first = texts.iter().find(|(p, _)| p == path).unwrap();
                std::sync::Arc::ptr_eq(&first.1, text)
            }));
            assert_eq!(read.borrow()[&f.dir.path().join("a.md")], n);
            assert_eq!(read.borrow()[&f.dir.path().join("b.md")], n);
        }
    });
}

#[test]
fn a_change_nobody_has_reported_yet_is_seen() {
    let link = "[x](b.md#b)\n";
    let f = Folder::new(&[("a.md", link), ("b.md", "# B\n")]);
    assert_eq!(f.used("b.md", "# |B\n"), some(&[("a.md", "b")]));
    let changed = format!("Text. [y](c.md)\n\n{link}{link}");
    std::fs::write(f.dir.path().join("a.md"), &changed).unwrap();
    assert_eq!(f.renamed("b.md", "# |B\n", "C")["a.md"], changed.replace("#b", "#c"));
    std::fs::write(f.dir.path().join("b.md"), "Text.\n\n# B\n").unwrap();
    assert_eq!(f.defined("a.md", "[x](b.md#|b)\n"), some(&[("b.md", "B")]));
}

#[test]
fn a_question_given_up_reads_no_more_files() {
    let f = project();
    let read = std::cell::Cell::new(0);
    f.with("docs/guide.md", GUIDE, |file, context| {
        let count = |p: &Path| {
            read.set(read.get() + 1);
            (context.read)(p)
        };
        let context = Context { cancelled: &|| read.get() > 0, read: &count, ..*context };
        assert_eq!(references(file, GUIDE.find("Set up").unwrap(), &context, false), []);
    });
    assert_eq!(read.get(), 1);
}
