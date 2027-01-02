//! The Markdown files of a project, as far as something asked about them: where a link leads, and who links to a place.

use super::page::{self, Link, LinkKind, Page, loose};
use crate::{Context, Entry, File, Files};
use ide_docker::dockerfile::parent;
use std::cell::OnceCell;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const EXTENSIONS: [&str; 9] = ["md", "markdown", "mdx", "mdown", "mkd", "mkdn", "mdwn", "ronn", "workbook"];
/// Files and folders that tell a project whose tool makes notes of `[[…]]`.
const VAULTS: [&str; 3] = [".obsidian", ".marksman.toml", ".moxide.toml"];
/// Those of tools that make a site, whose pages can link to each other without an extension.
const SITES: [&str; 17] = [
    ".eleventy.js",
    ".vitepress",
    ".vuepress",
    "_config.yml",
    "_quarto.yml",
    "astro.config.mjs",
    "astro.config.ts",
    "docs.json",
    "docusaurus.config.js",
    "docusaurus.config.ts",
    "eleventy.config.js",
    "gatsby-config.js",
    "hugo.toml",
    "hugo.yaml",
    "mint.json",
    "mkdocs.yml",
    "zensical.toml",
];

pub fn is_markdown(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, e)| EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

fn is_mdx(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, e)| e.eq_ignore_ascii_case("mdx"))
}

/// The name of a note: its file's without folders and extension.
pub fn stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    if is_markdown(name) { name.rsplit_once('.').map_or(name, |(s, _)| s) } else { name }
}

pub fn is_vault_mark(path: &str) -> bool {
    path.split('/').any(|part| VAULTS.contains(&part))
}

/// `path` in `folder`, from the root of the project; `None` when it leaves that.
pub fn join(folder: &str, path: &str) -> Option<String> {
    let mut out: Vec<&str> = Vec::new();
    for part in folder.split('/').chain(path.split('/')) {
        match part {
            "" | "." => {}
            ".." => {
                out.pop()?;
            }
            part => out.push(part),
        }
    }
    Some(if out.is_empty() { ".".to_owned() } else { out.join("/") })
}

/// Where a link's address leads by its text alone, from the root of the project; `None` when that is out of it.
pub fn wanted(from: &str, link: &Link) -> Option<String> {
    if link.path.is_empty() {
        return Some(from.to_owned());
    }
    join(if link.path.starts_with('/') { "." } else { parent(from) }, &link.path)
}

/// Whether the address is of a page of the site that hosts the repository: `../../issues`, `../blob/main/x`.
fn is_hosted(path: &str) -> bool {
    const PAGES: [&str; 12] = [
        "actions",
        "blob",
        "commits",
        "compare",
        "discussions",
        "issues",
        "pull",
        "pulls",
        "releases",
        "security",
        "tree",
        "wiki",
    ];
    path.starts_with("../") && path.split('/').find(|p| *p != "..").is_some_and(|p| PAGES.contains(&p))
}

/// Whether `link` names a note, which can be anywhere, and not an address.
fn is_note(link: &Link) -> bool {
    link.kind == LinkKind::Wiki && !link.path.starts_with("./") && !link.path.starts_with("../")
}

/// Whether `wanted` can be how a link writes `path`: whole, without its extension, or as the page made of it. Another
/// file can have that address: [`Around::at_address`] tells.
fn names_file(wanted: &str, path: &str) -> bool {
    let (wanted, path) = (wanted.to_lowercase(), path.to_lowercase());
    let bare = |p: &str| p.strip_suffix(".html").or(p.strip_suffix(".htm")).unwrap_or(p).to_owned();
    wanted == path
        || is_markdown(&path) && path.rsplit_once('.').is_some_and(|(stem, _)| stem == wanted || stem == bare(&wanted))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reached {
    /// A Markdown file.
    Page(String),
    File(String),
    Folder(String),
    /// With the path that isn't there.
    Missing(String),
    /// A `[[note]]` nobody wrote.
    NoNote,
    /// Nothing can be said about it.
    Unknown,
}

/// What stays in memory between two questions.
#[derive(Default)]
pub struct Pages {
    /// By the path from the root; `None` for one that can't be read.
    read: HashMap<String, Option<Arc<Page>>>,
    /// Whether every file is there.
    all: bool,
    /// Whether they were read with `[[…]]` as links.
    vault: bool,
}

impl Pages {
    /// The file was changed, made or deleted.
    pub fn forget(&mut self, path: &str) {
        self.read.remove(path);
        // The next search reads what is missing.
        self.all = false;
    }
}

/// The file asked about, among the others.
pub struct Around<'a> {
    pub file: File<'a>,
    pub context: &'a Context<'a>,
    pub files: &'a dyn Files,
    /// The file, from the root.
    pub path: &'a str,
    pub root: PathBuf,
    pub own: Arc<Page>,
    pub pages: &'a mut Pages,
    /// Whether `[[…]]` are links here.
    pub vault: bool,
    own_text: OnceCell<Arc<str>>,
    /// Of the other files the answer is made of; `None` for one that can't be read.
    texts: HashMap<String, Option<Arc<str>>>,
    site: OnceCell<bool>,
    /// Every file of the project the index knows.
    names: OnceCell<Option<Vec<String>>>,
    /// Where in `names` the files with a name are: its lower case, and for a note [`loose`] without the extension.
    named: OnceCell<HashMap<String, Vec<usize>>>,
}

impl<'a> Around<'a> {
    pub fn new(file: File<'a>, context: &'a Context<'a>, pages: &'a mut Pages) -> Option<Self> {
        let project = context.project.as_ref()?;
        let root = file.path.ancestors().nth(Path::new(project.path).components().count())?.to_owned();
        let vault = above(project.path)
            .any(|folder| VAULTS.iter().any(|m| join(folder, m).is_some_and(|p| project.files.entry(&p).is_some())));
        if pages.vault != vault {
            *pages = Pages { vault, ..Pages::default() };
        }
        let own = Arc::new(page::read(file.text, vault));
        Some(Self {
            file,
            context,
            files: project.files,
            path: project.path,
            root,
            own,
            pages,
            vault,
            own_text: OnceCell::new(),
            texts: HashMap::new(),
            site: OnceCell::new(),
            names: OnceCell::new(),
            named: OnceCell::new(),
        })
    }

    pub fn absolute(&self, path: &str) -> PathBuf {
        if path == "." { self.root.clone() } else { path.split('/').fold(self.root.clone(), |at, part| at.join(part)) }
    }

    fn read(&self, path: &str) -> Option<Arc<str>> {
        (self.context.read)(&self.absolute(path)).map(Into::into)
    }

    /// The text of a file, read once: the answers to one question share it.
    pub fn snapshot(&mut self, path: &str) -> Option<Arc<str>> {
        if path == self.path {
            return Some(self.own_text.get_or_init(|| self.file.text.into()).clone());
        }
        if let Some(known) = self.texts.get(path) {
            return known.clone();
        }
        let text = self.read(path);
        self.texts.insert(path.to_owned(), text.clone());
        text
    }

    /// Makes [`Self::page`] the one of [`Self::snapshot`]. `true` when it was of another text: a change on disk is
    /// reported a while after it was made, and the places in the page are of the text before it.
    pub fn bring_up_to_date(&mut self, path: &str) -> bool {
        if path == self.path {
            return false;
        }
        let now = self.snapshot(path).map(|text| page::digest(&text));
        if self.page(path).map(|page| page.digest) == now {
            return false;
        }
        self.pages.read.remove(path);
        self.page(path);
        true
    }

    /// A Markdown file as it is now.
    pub fn page(&mut self, path: &str) -> Option<Arc<Page>> {
        if path == self.path { Some(self.own.clone()) } else { self.shared(path) }
    }

    /// The page every file of the project is answered with: read through the context, also the file asked about. Its
    /// own text may be older than a change that was reported already.
    fn shared(&mut self, path: &str) -> Option<Arc<Page>> {
        if let Some(known) = self.pages.read.get(path) {
            return known.clone();
        }
        let text = self.texts.get(path).cloned().unwrap_or_else(|| self.read(path));
        let page = text.map(|text| {
            let mut page = if is_mdx(path) { page::read_mdx(&text, self.vault) } else { page::read(&text, self.vault) };
            // Only the file itself is asked for these.
            (page.labels, page.unknown, page.code) = Default::default();
            page.links.shrink_to_fit();
            page.headings.shrink_to_fit();
            page.digest = page::digest(&text);
            Arc::new(page)
        });
        self.pages.read.insert(path.to_owned(), page.clone());
        page
    }

    /// Reads every Markdown file of the project; `false` when the question was given up meanwhile.
    pub fn read_all(&mut self) -> bool {
        if self.pages.all {
            return true;
        }
        let files = (self.context.files)(&|p| p.to_str().is_some_and(is_markdown));
        for file in files {
            if (self.context.cancelled)() {
                return false;
            }
            if let Some(path) = relative(&self.root, &file) {
                self.shared(&path);
            }
        }
        self.pages.all = !(self.context.cancelled)();
        self.pages.all
    }

    /// Every file that was read, and the file itself as it is in the editor.
    pub fn known(&self) -> Vec<(String, Arc<Page>)> {
        let others = self.pages.read.iter().filter(|(path, _)| **path != self.path);
        let mut all: Vec<_> = others.filter_map(|(path, page)| Some((path.clone(), page.clone()?))).collect();
        all.push((self.path.to_owned(), self.own.clone()));
        all.sort_by(|a, b| a.0.cmp(&b.0));
        all
    }

    pub fn names(&self) -> Option<&[String]> {
        self.names.get_or_init(self.context.indexed).as_deref()
    }

    /// The files that `[[want]]` can mean by its last part.
    fn like(&self, names: &[String], want: &str) -> Vec<usize> {
        let named = self.named.get_or_init(|| {
            let mut named: HashMap<String, Vec<usize>> = HashMap::new();
            for (n, path) in names.iter().enumerate() {
                let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
                if is_markdown(&name) {
                    named.entry(loose(stem(&name))).or_default().push(n);
                }
                named.entry(name).or_default().push(n);
            }
            named
        });
        let last = want.rsplit('/').next().unwrap_or(want);
        let mut found: Vec<usize> =
            [last.to_owned(), loose(last)].iter().filter_map(|k| named.get(k)).flatten().copied().collect();
        found.sort_unstable();
        found.dedup();
        found
    }

    /// The path as it is written on the disk, when only the case of its letters is wrong.
    pub fn other_case(&self, path: &str) -> Option<String> {
        let mut at = ".".to_owned();
        for part in path.split('/') {
            let names = self.files.list(&at);
            let mut like = names.iter().filter(|(n, _)| n.to_lowercase() == part.to_lowercase());
            let name = match names.iter().find(|(n, _)| n == part) {
                Some((name, _)) => name,
                None => &like.next().filter(|_| like.next().is_none())?.0,
            };
            at = join(&at, name)?;
        }
        (at != path).then_some(at)
    }

    fn entry(&self, path: &str) -> Option<Entry> {
        if path == "." {
            return Some(Entry::Folder);
        }
        self.files.entry(path).or_else(|| {
            // Two ways to write one letter (`й`) are one name for the disk of a Mac.
            let there = self.absolute(path).metadata().ok()?;
            let entry = if there.is_dir() { Entry::Folder } else { Entry::File };
            self.other_case(path).is_none().then_some(entry)
        })
    }

    fn found(&self, path: &str) -> Option<Reached> {
        Some(match self.entry(path)? {
            Entry::Folder => Reached::Folder(path.to_owned()),
            Entry::File if is_markdown(path) => Reached::Page(path.to_owned()),
            Entry::File => Reached::File(path.to_owned()),
        })
    }

    fn is_site(&self) -> bool {
        *self.site.get_or_init(|| {
            above(self.path)
                .any(|folder| SITES.iter().any(|s| join(folder, s).is_some_and(|p| self.entry(&p).is_some())))
        })
    }

    /// What is at the address `path`: that file or folder, else the page a site makes it of.
    fn at_address(&self, path: &str) -> Option<Reached> {
        self.found(path).or_else(|| {
            let bare = path.strip_suffix(".html").or(path.strip_suffix(".htm")).unwrap_or(path);
            let mut pages = EXTENSIONS.iter().map(|extension| format!("{bare}.{extension}"));
            pages.find(|page| self.entry(page) == Some(Entry::File)).map(Reached::Page)
        })
    }

    pub fn reach(&mut self, link: &Link) -> Reached {
        if link.path.is_empty() {
            return Reached::Page(self.path.to_owned());
        }
        if is_note(link) {
            return self.note(self.path, &link.path);
        }
        let Some(path) = wanted(self.path, link) else { return Reached::Unknown };
        if let Some(found) = self.at_address(&path) {
            return found;
        }
        let last = path.rsplit('/').next().unwrap_or_default();
        let page_of = last.strip_suffix(".html").or(last.strip_suffix(".htm"));
        let route = page_of.is_some() || !last.contains('.');
        // The address on a site, a page of one, or what a build makes.
        let other = link.path.starts_with('/') || is_hosted(&link.path) || route && self.is_site();
        if other || self.files.generated(&path) {
            return Reached::Unknown;
        }
        Reached::Missing(path)
    }

    /// The file `[[name]]` in the file `from` means: anywhere in the project, the nearest of several.
    fn note(&mut self, from: &str, name: &str) -> Reached {
        let want = name.trim_matches('/').to_lowercase();
        let Some(names) = self.names() else { return Reached::Unknown };
        let folder = parent(from);
        let ends = |path: &str| path == want || path.strip_suffix(&want).is_some_and(|p| p.ends_with('/'));
        let like = loose(&want);
        let mut found: Option<(usize, &String)> = None;
        for path in self.like(names, &want).into_iter().map(|n| &names[n]) {
            let lower = path.to_lowercase();
            let bare = if is_markdown(&lower) { lower.rsplit_once('.').map_or(&*lower, |(s, _)| s) } else { &*lower };
            let rank = if ends(&lower) || ends(bare) {
                0
            } else if is_markdown(&lower) && loose(stem(bare)) == like && !like.is_empty() {
                2
            } else {
                continue;
            };
            let rank = rank + usize::from(parent(path) != folder);
            let better = |(r, p): (usize, &String)| (rank, path.len(), path) < (r, p.len(), p);
            if found.is_none_or(better) {
                found = Some((rank, path));
            }
        }
        if let Some((_, path)) = found {
            let path = path.clone();
            return if is_markdown(&path) { Reached::Page(path) } else { Reached::File(path) };
        }
        // Marksman knows a note by its title.
        if !self.read_all() {
            return Reached::Unknown;
        }
        let titled = self.known().into_iter().find(|(_, p)| p.headings.first().is_some_and(|h| loose(&h.text) == like));
        titled.filter(|_| !like.is_empty()).map_or(Reached::NoNote, |(path, _)| Reached::Page(path))
    }

    /// The links to the file `path`, with the file each is in, as the [`Self::snapshot`] of that has them.
    pub fn links_to(&mut self, path: &str) -> Vec<(String, Arc<Page>, usize)> {
        loop {
            let found = self.links_known_to(path);
            let files: BTreeSet<&str> = found.iter().map(|(from, ..)| from.as_str()).collect();
            // A file is read once, so that this ends.
            if files.into_iter().filter(|from| self.bring_up_to_date(from)).count() == 0 {
                return found;
            }
        }
    }

    fn links_known_to(&mut self, path: &str) -> Vec<(String, Arc<Page>, usize)> {
        let notes = |link: &Link| {
            let want = link.path.to_lowercase();
            let lower = path.to_lowercase();
            let bare = lower.rsplit_once('.').map_or(&*lower, |(s, _)| s);
            [&*lower, bare].iter().any(|p| *p == want || p.strip_suffix(&*want).is_some_and(|p| p.ends_with('/')))
                || loose(stem(bare)) == loose(&want)
        };
        let mut out = Vec::new();
        // By the address: many links have the same one.
        let mut resolved: HashMap<String, bool> = HashMap::new();
        for (from, page) in self.known() {
            for (n, link) in page.links.iter().enumerate() {
                let leads = match link.kind {
                    _ if link.path.is_empty() => from == path,
                    _ if is_note(link) => notes(link) && self.note(&from, &link.path) == Reached::Page(path.to_owned()),
                    _ => wanted(&from, link).filter(|w| names_file(w, path)).is_some_and(|w| {
                        let leads = |w: &String| self.at_address(w) == Some(Reached::Page(path.to_owned()));
                        *resolved.entry(w).or_insert_with_key(leads)
                    }),
                };
                if leads {
                    out.push((from.clone(), page.clone(), n));
                }
            }
        }
        out
    }
}

/// What a link names in its file; `None` when that is nothing or a paragraph of a note.
pub fn fragment(link: &Link) -> Option<&str> {
    let text = link.fragment.as_ref()?.text.as_str();
    // `[[note#one#two]]` is `two` in `one`.
    let text = if link.kind == LinkKind::Wiki { text.rsplit('#').next()?.trim() } else { text };
    (!text.is_empty() && !text.starts_with('^')).then_some(text)
}

/// The folders of a file, up to the root.
fn above(path: &str) -> impl Iterator<Item = &str> {
    let first = parent(path);
    std::iter::successors(Some(first), |f| (*f != ".").then(|| parent(f)))
}

/// `path` from `root`, with `/`.
pub fn relative(root: &Path, path: &Path) -> Option<String> {
    let parts = path.strip_prefix(root).ok()?.components().map(|c| c.as_os_str().to_str());
    Some(parts.collect::<Option<Vec<_>>>()?.join("/"))
}

/// `path` as a link in `from` writes it.
pub fn from_folder(from: &str, path: &str) -> String {
    let folder: Vec<&str> = parent(from).split('/').filter(|p| *p != ".").collect();
    let to: Vec<&str> = path.split('/').collect();
    let shared = folder.iter().zip(&to).take_while(|(a, b)| a == b).count().min(to.len() - 1);
    let mut out = vec![".."; folder.len() - shared];
    out.extend(&to[shared..]);
    out.join("/")
}

/// `name` as an address can have it, `<…>` or not.
pub fn encoded(name: &str, angle: bool) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        match c {
            '%' | '#' | '?' | '<' | '>' | '\\' => out.push_str(&format!("%{:02X}", c as u32)),
            ' ' | '(' | ')' if !angle => out.push_str(&format!("%{:02X}", c as u32)),
            c => out.push(c),
        }
    }
    out
}
