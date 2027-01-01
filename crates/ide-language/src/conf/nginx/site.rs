//! The files one nginx reads: `nginx.conf` and what it includes, with what they define and refer to.

use super::super::{ConfFiles, Location, MAX_CONF_BYTES, Span, normalized};
use super::parse::{Directive, Nginx, Word};
use super::place::{self, Installed};
use super::reference::{Family, Reference};
use super::{is_table, parse_with};
use crate::registry::wildcard_match;
use std::cell::OnceCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MAX_FILES: usize = 256;

/// Folders nginx is installed to. A project keeps the files that go there next to its own `nginx.conf`.
pub(super) const PREFIXES: &[&str] = &[
    "/etc/nginx/",
    "/usr/local/nginx/conf/",
    "/usr/local/etc/nginx/",
    "/opt/homebrew/etc/nginx/",
    "/usr/local/openresty/nginx/conf/",
];

/// Where a directive stands: `server` of `http`. `None`: not known, as in a file included from elsewhere.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Context {
    pub family: Option<Family>,
    /// As the documentation names it: `main`, `http`, `location`, `if in location`…
    pub name: Option<String>,
}

impl Context {
    pub(super) fn named(family: Option<Family>, name: &str) -> Self {
        Self { family, name: Some(name.to_owned()) }
    }

    /// The context inside of the block of `directive`.
    pub(crate) fn inside(&self, directive: &str) -> Self {
        match directive {
            "http" | "stream" | "mail" | "mgmt" => Self::named(Family::of(directive), directive),
            "if" => match self.name.as_deref() {
                Some(name @ ("server" | "location")) => Self::named(self.family, &format!("if in {name}")),
                _ => Self { family: self.family, name: None },
            },
            _ => Self::named(self.family, directive),
        }
    }
}

/// One reading of a file: a file included in two contexts is there twice.
#[derive(Debug)]
pub struct SiteFile {
    pub path: PathBuf,
    pub text: Arc<str>,
    pub tree: Nginx,
    /// Of the directives on the top level.
    pub context: Context,
}

#[derive(Clone, Debug)]
pub struct IncludeUse {
    pub file: usize,
    /// The name without its quotes.
    pub span: Span,
    pub target: String,
    /// The files it reads.
    pub files: Vec<usize>,
    /// It has wildcards, so there may be no files for it.
    pub mask: bool,
}

/// A name with its place: an upstream, a variable, a named location.
#[derive(Clone, Debug)]
pub struct Named {
    pub name: String,
    pub file: usize,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct Upstream {
    pub named: Named,
    pub servers: Vec<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct Server {
    pub file: usize,
    pub listens: Vec<String>,
    pub names: Vec<Named>,
}

#[derive(Debug)]
pub struct Site {
    pub files: Vec<SiteFile>,
    pub includes: Vec<IncludeUse>,
    pub upstreams: Vec<Upstream>,
    /// Hosts of `proxy_pass` and its kin.
    pub passes: Vec<Named>,
    /// Definitions of variables, with `$`.
    pub variables: Vec<Named>,
    /// Uses of variables, with `$`.
    pub uses: Vec<Named>,
    /// `location @name`.
    pub locations: Vec<Named>,
    /// `@name` in other directives.
    pub jumps: Vec<Named>,
    pub(crate) servers: Vec<Server>,
    /// The `nginx.conf` was read and includes the file asked for.
    pub whole: bool,
    pub reference: Arc<Reference>,
}

impl Site {
    /// The site `path` belongs to: of the nearest `nginx.conf` above that includes it, else the file with its
    /// neighbours in `conf.d` or `sites-enabled`.
    pub fn load(path: &Path, files: &dyn ConfFiles, cancelled: &dyn Fn() -> bool) -> Self {
        let path = normalized(path);
        let installed = OnceCell::new();
        let installed = || *installed.get_or_init(|| place::installed(&path, files));
        let mut loader =
            Loader { files, cancelled, root: PathBuf::new(), stack: Vec::new(), asked: &path, installed: &installed };
        for dir in path.ancestors().skip(1).take(4) {
            let main = dir.join("nginx.conf");
            loader.root = dir.to_owned();
            let mut site = Self::empty();
            // An `nginx.conf` that is a part itself may be included by another one above it.
            if site.read(&main, Context::named(None, "main"), &mut loader).is_some()
                && site.files.iter().any(|f| f.path == path)
                && (main != path || site.files[0].context.name.as_deref() == Some("main"))
            {
                site.whole = true;
                return site;
            }
        }
        let mut site = Self::empty();
        let dir = path.parent().unwrap_or(Path::new("")).to_owned();
        loader.root.clone_from(&dir);
        site.read(&path, place::by_name(&path), &mut loader);
        // The files of `conf.d` know each other's names; those a site keeps for its locations do not come into it.
        let context = site.files.first().map(|f| f.context.clone()).unwrap_or_default();
        if place::has_neighbours(&path) && context == Context::named(Some(Family::Http), "http") {
            let mut names = files.list(&dir);
            names.sort();
            for name in names.iter().filter(|n| n.ends_with(".conf")) {
                site.read(&dir.join(name), context.clone(), &mut loader);
            }
        }
        site
    }

    fn empty() -> Self {
        Self {
            files: Vec::new(),
            includes: Vec::new(),
            upstreams: Vec::new(),
            passes: Vec::new(),
            variables: Vec::new(),
            uses: Vec::new(),
            locations: Vec::new(),
            jumps: Vec::new(),
            servers: Vec::new(),
            whole: false,
            reference: Reference::get(),
        }
    }

    fn read(&mut self, path: &Path, context: Context, loader: &mut Loader) -> Option<usize> {
        if let Some(known) = self.files.iter().position(|f| f.path == path && f.context == context) {
            return Some(known);
        }
        if (loader.cancelled)() || self.files.len() >= MAX_FILES || loader.stack.iter().any(|p| p == path) {
            return None;
        }
        let text = loader.files.read(path).filter(|t| t.len() <= MAX_CONF_BYTES)?;
        let tree = parse_with(&text, &self.reference);
        let top = |name: &str| tree.directives.iter().any(|d| d.is(name) && d.block.is_some());
        let context = if top("http") || top("events") {
            Context::named(None, "main")
        } else if loader.stack.is_empty() {
            // Nothing includes it here: its content tells what would.
            let installed = (path == loader.asked).then(loader.installed).flatten();
            place::infer(&tree.directives, context, installed, &self.reference)
        } else {
            context
        };
        let index = self.files.len();
        let directives = tree.directives.clone();
        self.files.push(SiteFile { path: path.to_owned(), text: text.clone(), tree, context: context.clone() });
        loader.stack.push(path.to_owned());
        self.walk(&directives, index, &text, &context, loader);
        loader.stack.pop();
        Some(index)
    }

    fn walk(&mut self, directives: &[Directive], file: usize, text: &str, context: &Context, loader: &mut Loader) {
        for directive in directives {
            let name = directive.name.value.as_str();
            for word in &directive.args {
                self.words(word, file, text);
            }
            self.define(directive, file, text);
            if name == "include"
                && let [target] = directive.args.as_slice()
            {
                self.include(target, file, context, loader);
            }
            let Some(block) = directive.block.as_ref().filter(|b| !b.raw) else { continue };
            if is_table(name) {
                for entry in &block.children {
                    // `$geoip2_city default=x city names en;` in `geoip2`.
                    if name == "geoip2" && entry.name.value.starts_with('$') {
                        self.variables.push(named(&entry.name, file));
                    }
                    captures(&entry.name, file, text, &mut self.variables);
                    entry.args.iter().for_each(|w| self.words(w, file, text));
                    if entry.is("include")
                        && let [target] = entry.args.as_slice()
                    {
                        let inside = Context::named(context.family, name);
                        self.include(target, file, &inside, loader);
                    }
                }
                continue;
            }
            if name == "server" && context.name.as_deref() != Some("upstream") {
                self.servers.push(server(&block.children, file));
            }
            self.walk(&block.children, file, text, &context.inside(name), loader);
        }
    }

    /// The variables and named locations a word mentions.
    fn words(&mut self, word: &Word, file: usize, text: &str) {
        for span in variables_in(word.span, text) {
            let raw = span.of(text);
            let name = format!("${}", raw.trim_start_matches('$').trim_matches(['{', '}']));
            self.uses.push(Named { name, file, span });
        }
        if word.value.starts_with('@') {
            self.jumps.push(named(word, file));
        }
        captures(word, file, text, &mut self.variables);
    }

    fn define(&mut self, directive: &Directive, file: usize, text: &str) {
        let name = directive.name.value.as_str();
        let args = &directive.args;
        let block = directive.block.is_some();
        match name {
            "upstream" if block && !args.is_empty() => {
                let children = directive.block.iter().flat_map(|b| &b.children);
                let servers = children.filter(|d| d.is("server")).map(|d| d.arg(0).to_owned()).collect();
                self.upstreams.push(Upstream { named: named(&args[0], file), servers });
            }
            "location" => {
                if let Some(word) = args.last().filter(|w| w.value.starts_with('@')) {
                    self.jumps.retain(|j| !(j.file == file && j.span == word.span));
                    self.locations.push(named(word, file));
                }
            }
            "proxy_pass" | "grpc_pass" | "fastcgi_pass" | "uwsgi_pass" | "scgi_pass" | "memcached_pass" => {
                if let Some(host) = args.first().and_then(|w| host_of(w.span, text)) {
                    self.passes.push(Named { name: host.of(text).to_owned(), file, span: host });
                }
            }
            _ => {}
        }
        let defines = (block && is_table(name))
            || name.starts_with("set")
            || name.ends_with("_set")
            || matches!(name, "keyval" | "js_var" | "session_log_zone" | "userid" | "memc_pass");
        if defines {
            // `set $a $b` defines the first, `map $a $b` and `keyval $a $b` the last.
            let mut variables = args.iter().filter(|w| w.value.starts_with('$'));
            let found = if block || name == "keyval" { variables.next_back() } else { variables.next() };
            if let Some(word) = found {
                self.uses.retain(|u| !(u.file == file && u.span == word.span));
                self.variables.push(named(word, file));
            }
        }
    }

    fn include(&mut self, target: &Word, file: usize, context: &Context, loader: &mut Loader) {
        let value = target.value.as_str();
        let mask = value.contains(['*', '?', '[']);
        let inner = if target.quoted { Span::new(target.span.start + 1, target.span.end - 1) } else { target.span };
        let mut found = Vec::new();
        for pattern in self.spellings(value, file, loader) {
            for path in expand(&pattern, loader.files) {
                found.extend(self.read(&path, context.clone(), loader));
            }
            if !found.is_empty() {
                break;
            }
        }
        self.includes.push(IncludeUse { file, span: inner, target: value.to_owned(), files: found, mask });
    }

    /// The paths an include may mean, likelier ones first.
    fn spellings(&self, target: &str, file: usize, loader: &Loader) -> Vec<PathBuf> {
        let here = self.files[file].path.parent().unwrap_or(Path::new("")).to_owned();
        let mut out = Vec::new();
        if let Some(rest) = PREFIXES.iter().find_map(|p| target.strip_prefix(p)) {
            out.push(loader.root.join(rest));
            // `docker/nginx/conf.d/x.conf` without an `nginx.conf`: the folder of the site is one above.
            out.extend(here.parent().map(|above| above.join(rest)));
        }
        if target.starts_with('/') {
            out.push(PathBuf::from(target));
        } else {
            out.extend([loader.root.join(target), here.join(target)]);
            out.extend(here.parent().map(|above| above.join(target)));
        }
        out.iter().map(|p| normalized(p)).collect()
    }

    pub(crate) fn indexes(&self, path: &Path) -> Vec<usize> {
        (0..self.files.len()).filter(|i| self.files[*i].path == path).collect()
    }

    pub(crate) fn location(&self, named: &Named) -> Location {
        Location { path: self.files[named.file].path.clone(), span: named.span }
    }
}

struct Loader<'a> {
    files: &'a dyn ConfFiles,
    cancelled: &'a dyn Fn() -> bool,
    /// The folder of `nginx.conf`: relative includes start there.
    root: PathBuf,
    stack: Vec<PathBuf>,
    asked: &'a Path,
    /// Where the file asked about goes in an image.
    installed: &'a dyn Fn() -> Option<Installed>,
}

fn named(word: &Word, file: usize) -> Named {
    let span = if word.quoted { Span::new(word.span.start + 1, word.span.end - 1) } else { word.span };
    Named { name: word.value.clone(), file, span }
}

/// The files of a path whose parts may have wildcards, by name.
fn expand(pattern: &Path, files: &dyn ConfFiles) -> Vec<PathBuf> {
    let mut found = vec![PathBuf::new()];
    for part in pattern.components() {
        let name = part.as_os_str().to_str().unwrap_or_default();
        if !name.contains(['*', '?']) {
            found.iter_mut().for_each(|p| p.push(part));
            continue;
        }
        let mut next = Vec::new();
        for dir in &found {
            let mut names = files.list(dir);
            names.sort();
            let hidden = |n: &String| n.starts_with('.') && !name.starts_with('.');
            next.extend(names.iter().filter(|n| !hidden(n) && wildcard_match(name, n)).map(|n| dir.join(n)));
        }
        next.truncate(MAX_FILES);
        found = next;
    }
    found
}

fn server(children: &[Directive], file: usize) -> Server {
    let args = |name: &'static str| children.iter().filter(move |d| d.is(name));
    let mut listens: Vec<String> = args("listen").map(address).collect();
    if listens.is_empty() {
        listens.push("*:80".to_owned());
    }
    let names = args("server_name").flat_map(|d| &d.args).map(|w| named(w, file)).collect();
    Server { file, listens, names }
}

/// The address of a `listen` in one spelling: `80` is `*:80`.
fn address(listen: &Directive) -> String {
    let written = listen.arg(0);
    let (host, port) = if written.starts_with('[') {
        match written.split_once("]:") {
            Some((host, port)) => (format!("{host}]"), port),
            None => (written.to_owned(), "80"),
        }
    } else if written.starts_with("unix:") {
        (written.to_owned(), "")
    } else if written.bytes().all(|b| b.is_ascii_digit()) {
        ("*".to_owned(), written)
    } else {
        let (host, port) = written.split_once(':').unwrap_or((written, "80"));
        (if host == "0.0.0.0" { "*" } else { host }.to_owned(), port)
    };
    let udp = if listen.args.iter().any(|a| a.value == "quic") { " udp" } else { "" };
    format!("{host}:{port}{udp}")
}

/// `$name` and `${name}` in the text of a word.
pub(super) fn variables_in(word: Span, text: &str) -> Vec<Span> {
    let raw = word.of(text);
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(found) = raw[at..].find('$') {
        let start = at + found;
        let braced = raw[start + 1..].starts_with('{');
        let from = start + 1 + usize::from(braced);
        let len = raw[from..].bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'_').count();
        at = from + len;
        let named = raw.as_bytes().get(from).is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_');
        let escaped = raw[..start].ends_with('\\');
        let closed = !braced || raw[at..].starts_with('}');
        if named && !escaped && closed {
            at += usize::from(braced);
            out.push(Span::new(word.start + start, word.start + at));
        }
    }
    out
}

/// The variables that named groups of a regular expression define: `(?<name>…)`.
fn captures(word: &Word, file: usize, text: &str, out: &mut Vec<Named>) {
    let raw = word.span.of(text);
    for open in ["(?<", "(?P<", "(?'"] {
        for (i, _) in raw.match_indices(open) {
            let from = i + open.len();
            let len = raw[from..].bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'_').count();
            if len > 0 && raw[from + len..].starts_with(['>', '\'']) {
                let span = Span::new(word.span.start + from, word.span.start + from + len);
                out.push(Named { name: format!("${}", span.of(text)), file, span });
            }
        }
    }
}

/// The host in `http://host:80/path`, unless it is a variable or a socket.
fn host_of(word: Span, text: &str) -> Option<Span> {
    let raw = word.of(text);
    let quote = usize::from(raw.starts_with(['"', '\'']));
    let start = raw.find("://").map_or(quote, |i| i + 3);
    let len = raw[start..].find([':', '/', '"', '\'', '?']).unwrap_or(raw.len() - start);
    let host = &raw[start..start + len];
    let plain = !host.is_empty() && !host.contains('$') && host != "unix" && !host.starts_with('[');
    plain.then(|| Span::new(word.start + start, word.start + start + len))
}
