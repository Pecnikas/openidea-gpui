use crate::LanguageConfig;
use crate::plugin_point::PluginLanguages;
use ide_core::settings::{CustomFileType, FileSettings, FileTypeAssociation};
use ide_core::{IdeError, IdeResult, LanguageId};
use parking_lot::RwLock;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

/// Built-in definitions, embedded at compile time. Add new languages here.
const BUILTIN: &[(&str, &str)] = &[
    ("arduino", include_str!("../../../languages/arduino.toml")),
    ("arkts", include_str!("../../../languages/arkts.toml")),
    ("asciidoc", include_str!("../../../languages/asciidoc.toml")),
    ("astro", include_str!("../../../languages/astro.toml")),
    ("asm", include_str!("../../../languages/asm.toml")),
    ("axaml", include_str!("../../../languages/axaml.toml")),
    ("bat", include_str!("../../../languages/bat.toml")),
    ("blade", include_str!("../../../languages/blade.toml")),
    ("c", include_str!("../../../languages/c.toml")),
    ("cfml", include_str!("../../../languages/cfml.toml")),
    ("cfscript", include_str!("../../../languages/cfscript.toml")),
    ("clojure", include_str!("../../../languages/clojure.toml")),
    ("cmake", include_str!("../../../languages/cmake.toml")),
    ("codeowners", include_str!("../../../languages/codeowners.toml")),
    ("cpp", include_str!("../../../languages/cpp.toml")),
    ("csharp", include_str!("../../../languages/csharp.toml")),
    ("css", include_str!("../../../languages/css.toml")),
    ("d", include_str!("../../../languages/d.toml")),
    ("dart", include_str!("../../../languages/dart.toml")),
    ("diff", include_str!("../../../languages/diff.toml")),
    ("django-html", include_str!("../../../languages/django-html.toml")),
    ("dockerfile", include_str!("../../../languages/dockerfile.toml")),
    ("dotenv", include_str!("../../../languages/dotenv.toml")),
    ("ejs", include_str!("../../../languages/ejs.toml")),
    ("elixir", include_str!("../../../languages/elixir.toml")),
    ("erb", include_str!("../../../languages/erb.toml")),
    ("erlang", include_str!("../../../languages/erlang.toml")),
    ("fish", include_str!("../../../languages/fish.toml")),
    ("freemarker", include_str!("../../../languages/freemarker.toml")),
    ("fsharp", include_str!("../../../languages/fsharp.toml")),
    ("fsharp-signature", include_str!("../../../languages/fsharp-signature.toml")),
    ("gitattributes", include_str!("../../../languages/gitattributes.toml")),
    ("gdscript", include_str!("../../../languages/gdscript.toml")),
    ("gdshader", include_str!("../../../languages/gdshader.toml")),
    ("gleam", include_str!("../../../languages/gleam.toml")),
    ("go", include_str!("../../../languages/go.toml")),
    ("gotmpl", include_str!("../../../languages/gotmpl.toml")),
    ("gohtml", include_str!("../../../languages/gohtml.toml")),
    ("gherkin", include_str!("../../../languages/gherkin.toml")),
    ("glsl", include_str!("../../../languages/glsl.toml")),
    ("gomod", include_str!("../../../languages/gomod.toml")),
    ("gosum", include_str!("../../../languages/gosum.toml")),
    ("gowork", include_str!("../../../languages/gowork.toml")),
    ("godot-resource", include_str!("../../../languages/godot-resource.toml")),
    ("graphql", include_str!("../../../languages/graphql.toml")),
    ("groovy", include_str!("../../../languages/groovy.toml")),
    ("handlebars", include_str!("../../../languages/handlebars.toml")),
    ("haskell", include_str!("../../../languages/haskell.toml")),
    ("hcl", include_str!("../../../languages/hcl.toml")),
    ("helm-template", include_str!("../../../languages/helm-template.toml")),
    ("hlsl", include_str!("../../../languages/hlsl.toml")),
    ("hocon", include_str!("../../../languages/hocon.toml")),
    ("html", include_str!("../../../languages/html.toml")),
    ("http", include_str!("../../../languages/http.toml")),
    ("ignore", include_str!("../../../languages/ignore.toml")),
    ("ini", include_str!("../../../languages/ini.toml")),
    ("java", include_str!("../../../languages/java.toml")),
    ("jinja", include_str!("../../../languages/jinja.toml")),
    ("jinja-html", include_str!("../../../languages/jinja-html.toml")),
    ("javascript", include_str!("../../../languages/javascript.toml")),
    ("javascriptreact", include_str!("../../../languages/javascriptreact.toml")),
    ("json", include_str!("../../../languages/json.toml")),
    ("jsonc", include_str!("../../../languages/jsonc.toml")),
    ("jsonl", include_str!("../../../languages/jsonl.toml")),
    ("jsp", include_str!("../../../languages/jsp.toml")),
    ("julia", include_str!("../../../languages/julia.toml")),
    ("just", include_str!("../../../languages/just.toml")),
    ("kotlin", include_str!("../../../languages/kotlin.toml")),
    ("latex", include_str!("../../../languages/latex.toml")),
    ("less", include_str!("../../../languages/less.toml")),
    ("liquid", include_str!("../../../languages/liquid.toml")),
    ("log", include_str!("../../../languages/log.toml")),
    ("lua", include_str!("../../../languages/lua.toml")),
    ("makefile", include_str!("../../../languages/makefile.toml")),
    ("markdown", include_str!("../../../languages/markdown.toml")),
    ("mdx", include_str!("../../../languages/mdx.toml")),
    ("metal", include_str!("../../../languages/metal.toml")),
    ("nginx", include_str!("../../../languages/nginx.toml")),
    ("nix", include_str!("../../../languages/nix.toml")),
    ("objective-c", include_str!("../../../languages/objective-c.toml")),
    ("objective-cpp", include_str!("../../../languages/objective-cpp.toml")),
    ("ocaml", include_str!("../../../languages/ocaml.toml")),
    ("ocaml-interface", include_str!("../../../languages/ocaml-interface.toml")),
    ("odin", include_str!("../../../languages/odin.toml")),
    ("pbxproj", include_str!("../../../languages/pbxproj.toml")),
    ("perl", include_str!("../../../languages/perl.toml")),
    ("php", include_str!("../../../languages/php.toml")),
    ("plaintext", include_str!("../../../languages/plaintext.toml")),
    ("powershell", include_str!("../../../languages/powershell.toml")),
    ("prisma", include_str!("../../../languages/prisma.toml")),
    ("properties", include_str!("../../../languages/properties.toml")),
    ("proto", include_str!("../../../languages/proto.toml")),
    ("python", include_str!("../../../languages/python.toml")),
    ("r", include_str!("../../../languages/r.toml")),
    ("razor", include_str!("../../../languages/razor.toml")),
    ("restructuredtext", include_str!("../../../languages/restructuredtext.toml")),
    ("ruby", include_str!("../../../languages/ruby.toml")),
    ("rust", include_str!("../../../languages/rust.toml")),
    ("sass", include_str!("../../../languages/sass.toml")),
    ("scala", include_str!("../../../languages/scala.toml")),
    ("scss", include_str!("../../../languages/scss.toml")),
    ("shaderlab", include_str!("../../../languages/shaderlab.toml")),
    ("shellscript", include_str!("../../../languages/shellscript.toml")),
    ("slint", include_str!("../../../languages/slint.toml")),
    ("sql", include_str!("../../../languages/sql.toml")),
    ("svelte", include_str!("../../../languages/svelte.toml")),
    ("templ", include_str!("../../../languages/templ.toml")),
    ("starlark", include_str!("../../../languages/starlark.toml")),
    ("strings", include_str!("../../../languages/strings.toml")),
    ("swift", include_str!("../../../languages/swift.toml")),
    ("systemd", include_str!("../../../languages/systemd.toml")),
    ("t4", include_str!("../../../languages/t4.toml")),
    // Before `terraform`: the later definition wins, so a user's terraform.toml that lists `tftest.hcl` keeps it.
    ("terraform-deploy", include_str!("../../../languages/terraform-deploy.toml")),
    ("terraform-mock", include_str!("../../../languages/terraform-mock.toml")),
    ("terraform-search", include_str!("../../../languages/terraform-search.toml")),
    ("terraform-stack", include_str!("../../../languages/terraform-stack.toml")),
    ("terraform-test", include_str!("../../../languages/terraform-test.toml")),
    ("terraform", include_str!("../../../languages/terraform.toml")),
    ("terraform-vars", include_str!("../../../languages/terraform-vars.toml")),
    ("textproto", include_str!("../../../languages/textproto.toml")),
    ("toml", include_str!("../../../languages/toml.toml")),
    ("twig", include_str!("../../../languages/twig.toml")),
    ("typescript", include_str!("../../../languages/typescript.toml")),
    ("typescriptreact", include_str!("../../../languages/typescriptreact.toml")),
    ("typst", include_str!("../../../languages/typst.toml")),
    ("vue", include_str!("../../../languages/vue.toml")),
    ("wgsl", include_str!("../../../languages/wgsl.toml")),
    ("xcconfig", include_str!("../../../languages/xcconfig.toml")),
    ("xml", include_str!("../../../languages/xml.toml")),
    ("unity-yaml", include_str!("../../../languages/unity-yaml.toml")),
    ("uss", include_str!("../../../languages/uss.toml")),
    ("uxml", include_str!("../../../languages/uxml.toml")),
    ("yaml", include_str!("../../../languages/yaml.toml")),
    ("zig", include_str!("../../../languages/zig.toml")),
];

pub struct LanguageRegistry {
    /// Built-in definitions and the user's `languages/*.toml`.
    base: Vec<LanguageConfig>,
    /// Languages of enabled plugins, shared by every fork; `base` wins on id clashes.
    plugins: OnceLock<Arc<PluginLanguages>>,
    plugin_filter: Option<Arc<PluginFilter>>,
    state: RwLock<Arc<State>>,
    file_types: RwLock<FileTypes>,
}

type PluginFilter = dyn Fn(&str) -> bool + Send + Sync;

/// Maximum filename byte length lowercased on the stack by [`NameClassifier`].
const MAX_STACK_NAME_LEN: usize = 128;

/// Calls `f` with `name` ASCII-lowercased, using a stack buffer for short ASCII names.
fn with_ascii_lowercase<R>(name: &str, f: impl FnOnce(&str) -> R) -> R {
    if name.len() <= MAX_STACK_NAME_LEN && name.is_ascii() {
        let mut buf = [0u8; MAX_STACK_NAME_LEN];
        for (dst, &src) in buf.iter_mut().zip(name.as_bytes()) {
            *dst = src.to_ascii_lowercase();
        }
        f(std::str::from_utf8(&buf[..name.len()]).unwrap_or_default())
    } else {
        f(&name.to_ascii_lowercase())
    }
}

/// Lightweight filename-to-language classifier backed by a snapshot of [`LanguageRegistry`]'s
/// precomputed lookup tables (including user File Types and plugin languages).
///
/// Creating one clones a single `Arc`; lookups perform no disk I/O and avoid heap allocations
/// for typical ASCII filenames.
#[derive(Clone)]
pub struct NameClassifier {
    state: Arc<State>,
}

impl NameClassifier {
    /// Detects the language of `file_name` by exact filename, filename glob, or longest matching
    /// compound extension. Returns `None` when no definition matches (plain text / unknown).
    pub fn detect_name(&self, file_name: &str) -> Option<&LanguageId> {
        let (t, languages) = (&self.state.tables, &self.state.languages);
        if let Some(&i) = t.by_name.get(file_name) {
            return Some(&languages[i].id);
        }
        if let Some((_, i)) = t.name_globs.iter().find(|(p, _)| wildcard_match(p, file_name)) {
            return Some(&languages[*i].id);
        }
        if !file_name.contains('.') {
            return None;
        }
        with_ascii_lowercase(file_name, |lower| Self::detect_ext(t, languages, lower))
    }

    fn detect_ext<'a>(t: &Tables, languages: &'a [LanguageConfig], lower: &str) -> Option<&'a LanguageId> {
        let mut rest = lower;
        while let Some(dot) = rest.find('.') {
            rest = &rest[dot + 1..];
            if let Some(&i) = t.by_ext.get(rest) {
                return Some(&languages[i].id);
            }
        }
        None
    }
}

/// The effective definitions and their lookup tables (the user's file types applied).
struct State {
    languages: Vec<LanguageConfig>,
    tables: Tables,
    /// [`PluginLanguages::revision`] they were built from.
    plugins_revision: u64,
}

/// The user's file type associations (Settings › Editor › File Types) and
/// per-file overrides (Override File Type), resolved for one project.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FileTypes {
    /// Language id → patterns added to / removed from its definition.
    pub associations: BTreeMap<String, FileTypeAssociation>,
    /// Language id → a file type the user defined.
    pub custom: BTreeMap<String, CustomFileType>,
    /// Absolute path → language id.
    pub overrides: HashMap<PathBuf, LanguageId>,
}

impl FileTypes {
    /// From `files.fileTypes` / `files.fileTypeOverrides`; relative override paths resolve against `root`.
    pub fn from_settings(files: &FileSettings, root: Option<&Path>) -> Self {
        let overrides = files
            .file_type_overrides
            .iter()
            .filter(|(_, lang)| !lang.trim().is_empty())
            .filter_map(|(path, lang)| {
                let p = Path::new(path.as_str());
                let abs = if p.is_absolute() { p.to_path_buf() } else { root?.join(p) };
                Some((abs, LanguageId::new(lang.trim())))
            })
            .collect();
        Self { associations: files.file_types.clone(), custom: files.custom_file_types.clone(), overrides }
    }
}

#[derive(Default)]
struct Tables {
    by_ext: HashMap<String, usize>,
    by_name: HashMap<String, usize>,
    /// File-name patterns with wildcards, e.g. `Dockerfile.*`, `tsconfig.*.json`; the user's first.
    name_globs: Vec<(String, usize)>,
    /// Interpreter names of user hashbang patterns.
    hashbangs: Vec<(String, usize)>,
    first_line: Vec<(regex_lite::Regex, usize)>,
    overrides: HashMap<PathBuf, usize>,
    /// Extensions the user's File Types associate.
    user_exts: HashSet<String>,
}

/// How a file name pattern is looked up.
enum Pattern<'a> {
    /// `*.ext` (lower-cased).
    Ext(String),
    Name(&'a str),
    Glob(&'a str),
}

fn classify(pattern: &str) -> Pattern<'_> {
    let wild = |s: &str| s.contains(['*', '?']);
    match pattern.strip_prefix("*.") {
        Some(ext) if !ext.is_empty() && !wild(ext) => Pattern::Ext(ext.to_ascii_lowercase()),
        _ if wild(pattern) => Pattern::Glob(pattern),
        _ => Pattern::Name(pattern),
    }
}

impl Tables {
    fn build(languages: &[LanguageConfig], file_types: &FileTypes) -> Self {
        let mut t = Tables::default();
        let index_of = |id: &str| languages.iter().position(|l| l.id.as_str() == id);
        let removed = |l: &LanguageConfig, pattern: &str| {
            file_types.associations.get(l.id.as_str()).is_some_and(|a| {
                a.removed_patterns.iter().any(|r| r.trim() == pattern || r.trim().eq_ignore_ascii_case(pattern))
            })
        };
        // `*.conf` in the user's File Types covers the names of `.conf` files built-in languages take, too.
        let conf_is_users = file_types.associations.iter().any(|(id, a)| {
            index_of(id).is_some() && a.patterns.iter().any(|p| p.trim().eq_ignore_ascii_case("*.conf"))
        });
        let mut builtin_globs = Vec::new();
        for (i, l) in languages.iter().enumerate() {
            for ext in &l.extensions {
                if !removed(l, &format!("*.{ext}")) {
                    t.by_ext.insert(ext.to_ascii_lowercase(), i);
                }
            }
            for name in l.filenames.iter().filter(|n| !removed(l, n)) {
                if conf_is_users && name.ends_with(".conf") {
                    continue;
                }
                if name.contains(['*', '?']) {
                    builtin_globs.push((name.clone(), i));
                } else {
                    t.by_name.insert(name.clone(), i);
                }
            }
            if let Some(pattern) = l.first_line.as_deref() {
                match regex_lite::Regex::new(pattern) {
                    Ok(re) => t.first_line.push((re, i)),
                    Err(e) => tracing::warn!("language {}: invalid first-line pattern: {e}", l.id),
                }
            }
        }
        // The user's patterns win over the definitions'.
        let mut user_globs = Vec::new();
        for (id, assoc) in &file_types.associations {
            let Some(i) = index_of(id) else { continue };
            for pattern in assoc.patterns.iter().map(|p| p.trim()).filter(|p| !p.is_empty()) {
                match classify(pattern) {
                    Pattern::Ext(ext) => {
                        t.user_exts.insert(ext.clone());
                        t.by_ext.insert(ext, i);
                    }
                    Pattern::Name(name) => {
                        t.by_name.insert(name.to_owned(), i);
                    }
                    Pattern::Glob(glob) => user_globs.push((glob.to_owned(), i)),
                }
            }
            for h in assoc.hashbangs.iter().map(|h| h.trim()).filter(|h| !h.is_empty()) {
                t.hashbangs.push((h.to_owned(), i));
            }
        }
        // More specific (longer) patterns first: `tsconfig.*.json` before `*.json`-like ones.
        user_globs.sort_by_key(|(p, _): &(String, usize)| std::cmp::Reverse(p.len()));
        builtin_globs.sort_by_key(|(p, _): &(String, usize)| std::cmp::Reverse(p.len()));
        t.name_globs = user_globs.into_iter().chain(builtin_globs).collect();
        t.overrides =
            file_types.overrides.iter().filter_map(|(p, id)| Some((p.clone(), index_of(id.as_str())?))).collect();
        t
    }
}

/// Whether the `#!` line runs `interpreter` (`#!/usr/bin/env node`, `#!/bin/node -x` for `node`).
fn hashbang_runs(line: &str, interpreter: &str) -> bool {
    let Some(rest) = line.strip_prefix("#!") else { return false };
    rest.split(|c: char| c.is_whitespace() || c == '/').any(|token| token == interpreter)
}

impl LanguageRegistry {
    /// Loads the built-in definitions plus `*.toml` overrides from `user_dir`
    /// (a user file with the same `id` replaces the built-in one).
    pub fn load(user_dir: Option<&Path>) -> IdeResult<Self> {
        let mut configs = Vec::new();
        for (name, src) in BUILTIN {
            configs.push(parse(src).map_err(|e| IdeError::internal(format!("languages/{name}.toml: {e}")))?);
        }
        if let Some(dir) = user_dir.filter(|d| d.is_dir()) {
            for entry in std::fs::read_dir(dir)?.flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|e| e == "toml") {
                    match std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|s| parse(&s)) {
                        Ok(cfg) => configs.push(cfg),
                        Err(e) => tracing::warn!("ignoring {}: {e}", path.display()),
                    }
                }
            }
        }
        Ok(Self::from_configs(configs))
    }

    /// Builds a registry from explicit configs; later entries override earlier ones by id.
    pub fn from_configs(configs: Vec<LanguageConfig>) -> Self {
        let mut languages: Vec<LanguageConfig> = Vec::new();
        for cfg in configs {
            match languages.iter_mut().find(|l| l.id == cfg.id) {
                Some(existing) => *existing = cfg,
                None => languages.push(cfg),
            }
        }
        let tables = Tables::build(&languages, &FileTypes::default());
        let state = State { languages: languages.clone(), tables, plugins_revision: 0 };
        Self {
            base: languages,
            plugins: OnceLock::new(),
            plugin_filter: None,
            state: RwLock::new(Arc::new(state)),
            file_types: RwLock::default(),
        }
    }

    /// Adds the languages of enabled plugins (once, before projects fork the
    /// registry). They follow the store: installing, disabling or changing a
    /// grant takes effect on the next lookup in every fork.
    pub fn attach_plugins(&self, plugins: Arc<PluginLanguages>) {
        if self.plugins.set(plugins).is_err() {
            tracing::warn!("plugin languages are already attached");
        }
    }

    /// A registry with the same definitions and no user file types (one per project).
    pub fn fork(&self) -> Self {
        let mut fork = Self::from_configs(self.base.clone());
        fork.plugin_filter = self.plugin_filter.clone();
        if let Some(p) = self.plugins.get() {
            let _ = fork.plugins.set(p.clone());
        }
        fork
    }

    /// A project fork that excludes disabled plugins when rebuilding its language tables.
    pub fn fork_for_plugins(&self, enabled: impl Fn(&str) -> bool + Send + Sync + 'static) -> Self {
        let mut fork = self.fork();
        fork.plugin_filter = Some(Arc::new(enabled));
        fork
    }

    /// The current effective state, rebuilt when the plugin languages changed.
    fn state(&self) -> Arc<State> {
        let Some(plugins) = self.plugins.get() else { return self.state.read().clone() };
        let revision = plugins.revision();
        {
            let state = self.state.read();
            if state.plugins_revision == revision {
                return state.clone();
            }
        }
        let file_types = self.file_types.read();
        let mut state = self.state.write();
        if state.plugins_revision != revision {
            *state = Arc::new(self.build(&file_types, Some(revision)));
        }
        state.clone()
    }

    fn build(&self, file_types: &FileTypes, revision: Option<u64>) -> State {
        let mut languages = self.base.clone();
        let mut plugins_revision = 0;
        if let Some(plugins) = self.plugins.get() {
            plugins_revision = revision.unwrap_or_else(|| plugins.revision());
            // A plugin adds languages; it can't take over a built-in or user
            // definition's id, extensions or file names (File Types can).
            let base_ext: std::collections::HashSet<String> =
                self.base.iter().flat_map(|l| &l.extensions).map(|e| e.to_ascii_lowercase()).collect();
            let base_names: std::collections::HashSet<&str> =
                self.base.iter().flat_map(|l| &l.filenames).map(String::as_str).collect();
            for mut cfg in plugins.effective_for(|id| self.plugin_filter.as_ref().is_none_or(|enabled| enabled(id))) {
                if languages.iter().any(|l| l.id == cfg.id) {
                    continue;
                }
                cfg.extensions.retain(|e| !base_ext.contains(&e.to_ascii_lowercase()));
                cfg.filenames.retain(|n| !base_names.contains(n.as_str()));
                languages.push(cfg);
            }
            // `languageServers` entries append after the definition's own servers,
            // which win on name clashes; they go through the same settings and
            // enabled-toggle path (`ide_sdk::apply::language_servers`).
            let contributed =
                plugins.effective_servers_for(|id| self.plugin_filter.as_ref().is_none_or(|enabled| enabled(id)));
            if !contributed.is_empty() {
                let mut by_language: std::collections::HashMap<String, Vec<crate::LanguageServerConfig>> =
                    std::collections::HashMap::new();
                for (server, ids) in contributed {
                    for id in ids {
                        by_language.entry(id).or_default().push(server.clone());
                    }
                }
                for cfg in &mut languages {
                    if let Some(servers) = by_language.get(&cfg.id.to_string()) {
                        let own: std::collections::HashSet<String> =
                            cfg.language_servers.iter().map(|s| s.name.clone()).collect();
                        cfg.language_servers.extend(servers.iter().filter(|s| !own.contains(&s.name)).cloned());
                    }
                }
            }
        }
        for (id, custom) in &file_types.custom {
            if !languages.iter().any(|l| l.id.as_str() == id) {
                languages.push(custom_language(id, custom));
            }
        }
        let tables = Tables::build(&languages, file_types);
        State { languages, tables, plugins_revision }
    }

    /// A copy with the same definitions and file types (to compare detection before / after a change).
    pub fn snapshot(&self) -> Self {
        let copy = self.fork();
        copy.set_file_types(self.file_types.read().clone());
        copy
    }

    /// Applies the user's file types; returns whether they changed.
    pub fn set_file_types(&self, file_types: FileTypes) -> bool {
        let mut current = self.file_types.write();
        if *current == file_types {
            return false;
        }
        let state = self.build(&file_types, None);
        *self.state.write() = Arc::new(state);
        *current = file_types;
        true
    }

    /// Lightweight filename-only classifier using the current effective language tables
    /// (including user File Types and enabled plugins) without cloning definitions.
    pub fn name_classifier(&self) -> NameClassifier {
        NameClassifier { state: self.state() }
    }

    /// Built-in, user and plugin definitions.
    pub fn all(&self) -> Vec<LanguageConfig> {
        self.state().languages.clone()
    }

    pub fn get(&self, id: &LanguageId) -> Option<LanguageConfig> {
        self.state().languages.iter().find(|l| &l.id == id).cloned()
    }

    /// The `languageId` the server named `server` is told for a `language`
    /// document: its `language-id` there, else the language's own id.
    pub fn server_language_id(&self, language: &LanguageId, server: &str) -> String {
        let state = self.state();
        state
            .languages
            .iter()
            .find(|l| &l.id == language)
            .and_then(|l| l.language_servers.iter().find(|s| s.name == server))
            .and_then(|s| s.language_id.clone())
            .unwrap_or_else(|| language.as_str().to_owned())
    }

    /// The `framework-ui-modes` mode of a `language` file at `path`: the first
    /// whose root marker is in a directory above it, up to `project_root` (any
    /// directory without one: loose files). `None` keeps the language's own
    /// `ui-mode`.
    pub fn framework_ui_mode(&self, language: &LanguageId, path: &Path, project_root: Option<&Path>) -> Option<String> {
        let state = self.state();
        let cfg = state.languages.iter().find(|l| &l.id == language)?;
        let path = &*crate::project_spelling(path, |p| project_root.is_none_or(|root| p.starts_with(root)));
        cfg.framework_ui_modes
            .iter()
            .find(|f| crate::marked_root(project_root, path, &f.root_markers).is_some())
            .map(|f| f.ui_mode.clone())
    }

    /// Creating or removing `path` can change a file's `framework_ui_mode` or its
    /// language (`framework-files`): it is a framework's root marker.
    pub fn is_framework_marker(&self, path: &Path) -> bool {
        let state = self.state();
        let modes = state.languages.iter().flat_map(|l| &l.framework_ui_modes).map(|f| &f.root_markers);
        let files = state.languages.iter().flat_map(|l| &l.framework_files);
        let files = files.flat_map(|f| [&f.root_markers, &f.exclude_markers]);
        modes.chain(files).flatten().any(|m| crate::markers::is_marker_path(path, m))
    }

    /// Editing `path` in place can change a file's language: a `framework-files` marker
    /// that reads its content (`requirements*.txt::flask`).
    pub fn is_content_marker(&self, path: &Path) -> bool {
        let state = self.state();
        let files = state.languages.iter().flat_map(|l| &l.framework_files);
        files
            .flat_map(|f| f.root_markers.iter().chain(&f.exclude_markers))
            .any(|m| m.contains("::") && crate::markers::is_marker_path(path, m))
    }

    /// Detects by Override File Type, exact file name, then file-name pattern
    /// (`Dockerfile.*`), then extension (longest compound first, e.g. `d.ts`),
    /// then hashbang / first line and toolchain headers; falls back to plaintext. The user's patterns
    /// win over the definitions'. `text` is what is known of the file's text, at least its first line: a `.conf`
    /// file is told by more of it.
    pub fn detect(&self, path: &Path, text: Option<&str>) -> LanguageId {
        let state = self.state();
        let (t, languages) = (&state.tables, &state.languages);
        if !t.overrides.is_empty()
            && let Some(&i) = t.overrides.get(path)
        {
            return languages[i].id.clone();
        }
        let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if let Some(&i) = t.by_name.get(file_name) {
            return languages[i].id.clone();
        }
        if let Some((_, i)) = t.name_globs.iter().find(|(p, _)| wildcard_match(p, file_name)) {
            return languages[*i].id.clone();
        }
        let user_ext = !t.user_exts.is_empty()
            && with_ascii_lowercase(file_name, |lower| {
                lower.match_indices('.').any(|(dot, _)| t.user_exts.contains(&lower[dot + 1..]))
            });
        let framework_language = |root_marker_in_parent| {
            languages.iter().find(|l| {
                l.framework_files
                    .iter()
                    .filter(|f| !(user_ext && is_nearest(f)))
                    .any(|f| f.root_marker_in_parent == root_marker_in_parent && is_framework_file(f, path))
            })
        };
        if let Some(l) = framework_language(true).or_else(|| framework_language(false)) {
            return l.id.clone();
        }
        if !user_ext
            && let Some(id) = crate::conf::detect::language(path, text)
            && let Some(l) = languages.iter().find(|l| l.id.as_str() == id)
        {
            return l.id.clone();
        }
        let ext = with_ascii_lowercase(file_name, |lower| {
            let mut rest = lower;
            while let Some(dot) = rest.find('.') {
                rest = &rest[dot + 1..];
                if let Some(&i) = t.by_ext.get(rest) {
                    return Some(i);
                }
            }
            None
        });
        if let Some(i) = ext {
            return languages[i].id.clone();
        }
        if let Some(line) = text.map(|t| t.lines().next().unwrap_or_default()) {
            if let Some((_, i)) = t.hashbangs.iter().find(|(h, _)| hashbang_runs(line, h)) {
                return languages[*i].id.clone();
            }
            if let Some((_, i)) = t.first_line.iter().find(|(re, _)| re.is_match(line)) {
                return languages[*i].id.clone();
            }
        }
        if is_cpp_toolchain_header(path, file_name)
            && let Some(cpp) = languages.iter().find(|l| l.id.as_str() == "cpp")
        {
            return cpp.id.clone();
        }
        LanguageId::plain_text()
    }
}

/// A user-defined file type as a language; the UI highlights its keywords from the settings.
fn custom_language(id: &str, custom: &CustomFileType) -> LanguageConfig {
    let delimiter = |s: &str| Some(s.trim().to_owned()).filter(|s| !s.is_empty());
    LanguageConfig {
        id: LanguageId::new(id),
        name: custom.name.clone(),
        extensions: Vec::new(),
        filenames: Vec::new(),
        first_line: None,
        line_comment: delimiter(&custom.line_comment),
        block_comment: delimiter(&custom.block_comment_start).zip(delimiter(&custom.block_comment_end)),
        indent: None,
        ui_mode: None,
        framework_ui_modes: Vec::new(),
        framework_files: Vec::new(),
        tree_sitter: None,
        language_servers: Vec::new(),
        debugger: None,
        formatter: None,
        scratch_template: None,
        rainbow_brackets: Default::default(),
        editing: Default::default(),
    }
}

fn is_cpp_toolchain_header(path: &Path, name: &str) -> bool {
    if name.is_empty() || !name.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_') {
        return false;
    }
    let named = |dir: &Path, expected: &str| {
        dir.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.eq_ignore_ascii_case(expected))
    };
    path.ancestors().skip(1).any(|dir| {
        // libstdc++ and libc++ use include/c++; MSVC uses MSVC/<version>/include.
        (named(dir, "c++") && dir.parent().is_some_and(|parent| named(parent, "include")))
            || (named(dir, "include") && dir.parent().and_then(Path::parent).is_some_and(|p| named(p, "MSVC")))
    })
}

/// `path` has a listed extension and lies under a matching folder with a root marker.
fn is_framework_file(files: &crate::FrameworkFiles, path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else { return false };
    if !files.extensions.iter().any(|e| e.eq_ignore_ascii_case(ext)) {
        return false;
    }
    let mut folders =
        path.ancestors().skip(1).filter(|dir| dir.file_name().is_some_and(|name| name == files.folder.as_str()));
    if files.root_marker_in_parent {
        folders
            .filter_map(Path::parent)
            .any(|parent| crate::marked_root(Some(parent), parent, &files.root_markers).is_some())
    } else if is_nearest(files) {
        folders.next().is_some_and(|folder| nearest_declares(files, folder))
    } else {
        folders.next().is_some_and(|folder| crate::marked_root(None, folder, &files.root_markers).is_some())
    }
}

fn is_nearest(files: &crate::FrameworkFiles) -> bool {
    !files.exclude_markers.is_empty() || !files.stop_markers.is_empty()
}

/// The nearest directory from `folder` up with an exclude, root or stop marker has a root marker.
fn nearest_declares(files: &crate::FrameworkFiles, folder: &Path) -> bool {
    let home = std::env::home_dir();
    let has = |dir: &Path, markers: &[String]| markers.iter().any(|m| crate::markers::has_marker(dir, m));
    for dir in folder.ancestors().take_while(|dir| Some(*dir) != home.as_deref()) {
        if has(dir, &files.exclude_markers) {
            return false;
        }
        if has(dir, &files.root_markers) {
            return true;
        }
        if has(dir, &files.stop_markers) {
            return false;
        }
    }
    false
}

/// `*` matches any (possibly empty) run of characters, `?` exactly one; everything else is literal.
pub fn wildcard_match(pattern: &str, name: &str) -> bool {
    if pattern.is_ascii() && name.is_ascii() {
        return wildcard_match_bytes(pattern.as_bytes(), name.as_bytes());
    }
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    let (mut pi, mut ni) = (0, 0);
    // Position after the last `*` and the name position it is matched up to.
    let mut star: Option<(usize, usize)> = None;
    while ni < n.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi + 1, ni));
            pi += 1;
        } else if let Some((sp, sn)) = star {
            pi = sp;
            ni = sn + 1;
            star = Some((sp, sn + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

/// ASCII fast path of [`wildcard_match`]: bytes are characters, so `?` matches exactly one byte.
fn wildcard_match_bytes(p: &[u8], n: &[u8]) -> bool {
    let (mut pi, mut ni) = (0, 0);
    // Position after the last `*` and the name position it is matched up to.
    let mut star: Option<(usize, usize)> = None;
    while ni < n.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star = Some((pi + 1, ni));
            pi += 1;
        } else if let Some((sp, sn)) = star {
            pi = sp;
            ni = sn + 1;
            star = Some((sp, sn + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == b'*')
}

fn parse(src: &str) -> Result<LanguageConfig, String> {
    toml::from_str(src).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests;
