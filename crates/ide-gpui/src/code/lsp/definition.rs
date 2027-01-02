//! Go to Declaration: the places the server, the syntax tree, a manifest or a framework leads to.

use super::*;

/// A catalog, its entry, and the bytes of what names it in the script.
pub(super) type CatalogEntry =
    (Arc<crate::lang::jvm::build::catalog::CatalogFile>, crate::lang::jvm::build::catalog::Entry, Range<usize>);

/// A question to the version catalogs of a build, which are files: it is answered off the editor's thread.
pub(super) struct CatalogLookup {
    path: PathBuf,
    root: PathBuf,
    text: Rope,
    /// The line of the place, and where it starts.
    line: String,
    start: usize,
    offset: usize,
    finds: bool,
}

impl CatalogLookup {
    pub(super) fn find(self) -> Option<CatalogEntry> {
        use crate::lang::jvm::build::{catalog, cataloglookup};
        let Self { path, root, text, line, start, offset, finds } = self;
        if finds && let Some(found) = cataloglookup::entry(&path, &root, &text.to_string(), offset) {
            return Some(found);
        }
        if !catalog::is_script(&path) {
            return None;
        }
        let (from, to, segments) = catalog::chain_at(&line, offset - start)?;
        let file = catalog::file_catalog(&path, &root, segments[0])?;
        let entry = catalog::entry(&file.catalog, &segments[1..])?.clone();
        Some((file, entry, start + from..start + to))
    }
}

impl Provider {
    /// In a Docker Compose file, a service, network, volume, config or secret reference leads to its declaration.
    fn compose_definition(&self, text: &Rope, offset: usize, cx: &App) -> Option<lsp_types::LocationLink> {
        let path = self.view.upgrade()?.read(cx).path.clone();
        if !ide_buildfiles::compose::is_yaml(&path) {
            return None;
        }
        let whole = text.to_string();
        if !ide_buildfiles::compose::is_compose(&path, &whole) {
            return None;
        }
        let (decl, origin) = ide_buildfiles::compose::resolve(&whole, offset)?;
        let range = ide_core::Range::new(pos_at(text, decl.from), pos_at(text, decl.to));
        self.note.set(None);
        *self.definitions.borrow_mut() = vec![Location { path: path.clone().into(), range, uri: None }];
        let to_lsp = |p: Pos| lsp_types::Position::new(p.line, p.col);
        let target = lsp_types::Range::new(to_lsp(range.start), to_lsp(range.end));
        Some(lsp_types::LocationLink {
            origin_selection_range: Some(lsp_types::Range::new(
                to_lsp(pos_at(text, origin.start)),
                to_lsp(pos_at(text, origin.end)),
            )),
            target_uri: uri_of(&path)?,
            target_range: target,
            target_selection_range: target,
        })
    }

    /// The action or reusable workflow a `uses:` of a GitHub workflow names: its file, or its page on GitHub.
    fn workflow_definition(&self, text: &Rope, offset: usize, cx: &App) -> Option<lsp_types::LocationLink> {
        let path = self.view.upgrade()?.read(cx).path.clone();
        if !crate::lang::config::workflows::applies(&path) {
            return None;
        }
        let lsp_range =
            |r: Range<usize>| lsp_types::Range::new(text.offset_to_position(r.start), text.offset_to_position(r.end));
        let whole = text.to_string();
        let Some((origin, target)) = crate::lang::config::workflows::target(&path, &whole, offset) else {
            let (origin, target) = crate::lang::config::workflowexpr::declaration(
                &whole,
                offset,
                crate::lang::config::workflowexpr::file(&path)?,
            )?;
            let range = ide_core::Range { start: pos_at(text, target.start), end: pos_at(text, target.end) };
            *self.definitions.borrow_mut() = vec![Location { path: path.clone().into(), range, uri: None }];
            return Some(lsp_types::LocationLink {
                origin_selection_range: Some(lsp_range(origin)),
                target_uri: uri_of(&path)?,
                target_range: lsp_range(target.clone()),
                target_selection_range: lsp_range(target),
            });
        };
        let target_uri = match target {
            crate::lang::config::workflows::Target::Url(url) => {
                self.definitions.borrow_mut().clear();
                url.parse().ok()?
            }
            crate::lang::config::workflows::Target::File(file) => {
                let start = ide_core::Range::new(Pos::new(0, 0), Pos::new(0, 0));
                *self.definitions.borrow_mut() = vec![Location { path: file.clone().into(), range: start, uri: None }];
                uri_of(&file)?
            }
        };
        let start = lsp_types::Range::default();
        Some(lsp_types::LocationLink {
            origin_selection_range: Some(lsp_range(origin)),
            target_uri,
            target_range: start,
            target_selection_range: start,
        })
    }

    /// What the accessor (`libs.ktor.client`) or lookup at `offset` of a Gradle build script asks of its version
    /// catalogs. Those of a project on another machine are not here.
    pub(super) fn catalog_lookup(&self, text: &Rope, offset: usize, cx: &App) -> Option<CatalogLookup> {
        use crate::lang::jvm::build::{catalog, cataloglookup};
        if self.backend.is_remote() {
            return None;
        }
        let view = self.view.upgrade()?;
        let (path, root) = {
            let v = view.read(cx);
            (v.path.clone(), v.root.clone())
        };
        let row = text.offset_to_point(offset).row;
        let (start, end) = (text.line_start_offset(row), text.line_end_offset(row));
        let line = text.slice(start..end).to_string();
        let finds = line.contains("find") && cataloglookup::applies(&path);
        let accesses = catalog::is_script(&path) && catalog::chain_at(&line, offset - start).is_some();
        // The nearest settings script up the folders decides the build, as Gradle finds it; without one, the
        // project's folder (or the script's own) is the build.
        let root = root.or_else(|| path.parent().map(Path::to_path_buf)).unwrap_or_default();
        (finds || accesses).then(|| CatalogLookup { path, root, text: text.clone(), line, start, offset, finds })
    }

    /// In a Gradle build script, a version catalog accessor (`libs.ktor.client`) leads to its alias in the TOML file.
    fn catalog_link(&self, text: &Rope, (file, entry, origin): CatalogEntry) -> Option<lsp_types::LocationLink> {
        let path = &file.catalog.path;
        let alias_end = entry.col + entry.alias.encode_utf16().count() as u32;
        let range = ide_core::Range::new(Pos::new(entry.line, entry.col), Pos::new(entry.line, alias_end));
        self.note.set(None);
        *self.definitions.borrow_mut() = vec![Location { path: path.clone().into(), range, uri: None }];
        let to_lsp = |p: Pos| lsp_types::Position::new(p.line, p.col);
        let target = lsp_types::Range::new(to_lsp(range.start), to_lsp(range.end));
        Some(lsp_types::LocationLink {
            origin_selection_range: Some(lsp_types::Range::new(
                text.offset_to_position(origin.start),
                text.offset_to_position(origin.end),
            )),
            target_uri: uri_of(path)?,
            target_range: target,
            target_selection_range: target,
        })
    }

    /// Cmd+click on a module path or `replace` target of a `go.mod`: its folder (Project tree, or module cache).
    fn go_mod_folder(&self, text: &Rope, offset: usize, cx: &App) -> Option<lsp_types::LocationLink> {
        let path = self.view.upgrade()?.read(cx).path.clone();
        if path.file_name().is_none_or(|n| n != "go.mod") {
            return None;
        }
        let full = text.to_string();
        let row = full[..offset.min(full.len())].matches('\n').count();
        let col = offset - full[..offset.min(full.len())].rfind('\n').map_or(0, |i| i + 1);
        // The module cache of another machine is not read from here.
        if self.backend.is_remote() {
            return None;
        }
        let cache = match self.backend.local_project() {
            Some(project) => {
                crate::lang::go::golang::project_module_cache(&project.root, &project.settings.effective())
            }
            None => crate::lang::go::golang::module_cache(),
        };
        let dir = crate::lang::go::golang::go_mod_target(&full, row, col, &path, &cache?)?;
        self.link_to(dir, text, offset)
    }

    /// Cmd+click on a path in a Vite configuration or on a project of a Gradle build: its file or folder.
    fn build_path(&self, text: &Rope, offset: usize, cx: &App) -> Option<lsp_types::LocationLink> {
        let path = self.view.upgrade()?.read(cx).path.clone();
        let name = path.file_name()?.to_str()?;
        let found = if name.starts_with("vite") {
            crate::exec::buildtargets::vite_path(&path, &text.to_string(), offset)?
        } else if crate::lang::jvm::build::catalog::is_script(&path) {
            crate::exec::buildtargets::gradle_project(&path, &text.to_string(), offset)?
        } else {
            return None;
        };
        self.link_to(found, text, offset)
    }

    /// The link from the word at `offset` to the start of a file, or to a folder.
    fn link_to(&self, dir: PathBuf, text: &Rope, offset: usize) -> Option<lsp_types::LocationLink> {
        let zero = ide_core::Range::new(Pos::new(0, 0), Pos::new(0, 0));
        self.note.set(None);
        *self.definitions.borrow_mut() = vec![Location { path: dir.clone().into(), range: zero, uri: None }];
        let word = text
            .word_range(offset)
            .map(|r| lsp_types::Range::new(text.offset_to_position(r.start), text.offset_to_position(r.end)));
        let start = lsp_types::Range::default();
        Some(lsp_types::LocationLink {
            origin_selection_range: word,
            target_uri: uri_of(&dir)?,
            target_range: start,
            target_selection_range: start,
        })
    }

    /// PHPDoc's `{@inheritDoc}` at `offset`.
    fn inherit_doc(&self, text: &Rope, offset: usize, cx: &App) -> Option<InheritDoc> {
        let php = self.view.upgrade().is_some_and(|v| v.read(cx).language == "php");
        php.then(|| self.backend.host.syntax().php_inherit_doc(&text.to_string(), offset)).flatten()
    }

    /// Go to Declaration by Rails conventions (`rails.rs`), which ruby-lsp does not know: a callback's method
    /// symbol, a route's controller action. The targets and the byte range of the name it was asked on.
    fn rails_definition(path: &Path, text: &Rope, offset: usize) -> Option<(Vec<Location>, Range<usize>)> {
        let source = text.to_string();
        let routes = ide_buildfiles::rails::is_routes(path).is_some();
        let reference = ide_buildfiles::rails::reference_at(&source, offset, routes)?;
        let origin = match &reference {
            ide_buildfiles::rails::Reference::Method { from, to, .. }
            | ide_buildfiles::rails::Reference::Action { from, to, .. } => *from..*to,
        };
        let locations: Vec<Location> = ide_buildfiles::rails::declarations(path, &source, &reference)
            .into_iter()
            .map(|(target, line, _)| {
                let col = std::fs::read_to_string(&target)
                    .ok()
                    .and_then(|t| t.lines().nth(line as usize).map(|l| (l.len() - l.trim_start().len()) as u32))
                    .unwrap_or(0);
                let at = Pos { line, col };
                Location { path: target.into(), range: ide_core::Range { start: at, end: at }, uri: None }
            })
            .collect();
        (!locations.is_empty()).then_some((locations, origin))
    }
}

impl DefinitionProvider for Provider {
    fn definitions(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::LocationLink>>> {
        if let Some(lookup) = self.catalog_lookup(text, offset, cx) {
            let found = cx.background_spawn(async move { lookup.find() });
            let (view, text) = (self.view.clone(), text.clone());
            return cx.spawn(async move |cx| {
                let found = found.await;
                let Ok(Some(provider)) = view.read_with(cx, |v, _| v.provider()) else { return Ok(Vec::new()) };
                if let Some(link) = found.and_then(|found| provider.catalog_link(&text, found)) {
                    return Ok(vec![link]);
                }
                cx.update(|cx| provider.server_definitions(&text, offset, cx)).await
            });
        }
        let own = self.compose_definition(text, offset, cx);
        if let Some(link) = own.or_else(|| self.workflow_definition(text, offset, cx)) {
            return Task::ready(Ok(vec![link]));
        }
        if let Some(view) = self.view.upgrade()
            && let path = view.read(cx).path.clone()
            && let cucumber = crate::testing::cucumber::may_navigate(&path, text)
            && let django = (crate::lang::py::django::applies(&view.read(cx).language)
                || self.python && crate::lang::py::django::on_name(text, offset))
            && let inherited = self.inherit_doc(text, offset, cx)
            && let feature = (crate::lang::rust::packages::manifest::is_manifest(&path)
                && crate::lang::rust::packages::manifest::in_word_string(&text.to_string(), offset))
            && (feature || cucumber || django || inherited.is_some() || path.extension().is_some_and(|e| e == "rb"))
        {
            let guard = self.definition.begin(&self.backend.host);
            // Not the version at the host: that one moves when the last typed text arrives there.
            let edits = view.read(cx).edit_count();
            let index = view.read(cx).intel.read(cx).cucumber.clone();
            let language = view.read(cx).language.clone();
            let (view, text) = (self.view.clone(), text.clone());
            let (file, source, doc) = (path.clone(), text.clone(), self.doc);
            let lookup = self.backend.call(cx, move |host, w| async move {
                Ok(if let Some(InheritDoc { tag, member }) = inherited {
                    let found = match member {
                        Some((owner, method)) => {
                            let owner = pos_at(&source, owner);
                            crate::code::hints::inherited_doc(&host, &w, doc, owner, method).await.unwrap_or_default()
                        }
                        None => Vec::new(),
                    };
                    Some((found, tag))
                } else if feature {
                    let source = source.to_string();
                    let at = crate::lang::rust::packages::manifest::units(&source, offset);
                    crate::lang::rust::packages::manifest::feature_target(&host, &w, doc, &source, at).await
                } else if cucumber {
                    crate::testing::cucumber::navigate(&index, &host, &w, &file, &source.to_string(), offset).await
                } else if django {
                    crate::lang::py::django::definition(&host, &w, file, source.to_string(), offset, &language).await
                } else {
                    let look = tokio::task::spawn_blocking(move || Self::rails_definition(&file, &source, offset));
                    look.await.ok().flatten()
                })
            });
            return cx.spawn(async move |cx| {
                let found = lookup.await.ok().flatten();
                let current = view
                    .read_with(cx, |v, _| (v.path == path && v.edit_count() == edits).then(|| v.provider()).flatten());
                let Ok(Some(provider)) = current else { return Ok(Vec::new()) };
                if guard.slot.get() != Some(guard.id) {
                    return Ok(Vec::new());
                }
                guard.finish();
                if let Some((locations, origin)) = found {
                    let to_lsp = |p: Pos| lsp_types::Position::new(p.line, p.col);
                    let origin = lsp_types::Range::new(
                        text.offset_to_position(origin.start),
                        text.offset_to_position(origin.end),
                    );
                    provider.note.set(None);
                    let links = locations
                        .iter()
                        .filter_map(|location| {
                            let range = lsp_types::Range::new(to_lsp(location.range.start), to_lsp(location.range.end));
                            Some(lsp_types::LocationLink {
                                origin_selection_range: Some(origin),
                                target_uri: uri_of(&location.path)?,
                                target_range: range,
                                target_selection_range: range,
                            })
                        })
                        .collect();
                    *provider.definitions.borrow_mut() = locations;
                    return Ok(links);
                }
                cx.update(|cx| provider.server_definitions(&text, offset, cx)).await
            });
        }
        self.server_definitions(text, offset, cx)
    }
}

impl Provider {
    fn server_definitions(
        &self,
        text: &Rope,
        offset: usize,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::LocationLink>>> {
        let (text, pos) = (text.clone(), pos_at(text, offset));
        let python = self.python;
        let pydantic = python && crate::lang::py::python::maybe_pydantic_slot(&text_before(&text, offset));
        if let Some(link) = self.go_mod_folder(&text, offset, cx).or_else(|| self.build_path(&text, offset, cx)) {
            return Task::ready(Ok(vec![link]));
        }
        let path = self.view.upgrade().map(|v| v.read(cx).path.clone()).unwrap_or_default();
        let java = path
            .extension()
            .is_some_and(|e| e == "xml")
            .then(|| crate::lang::jvm::java::xmljava::segment_at(&text.to_string(), offset))
            .flatten();
        let request = path
            .extension()
            .is_some_and(|e| e == "http" || e == "rest")
            .then(|| crate::http::httpnav::target_at(&text.to_string(), offset))
            .flatten();
        let sass = self.view.upgrade().and_then(|v| {
            let language = &v.read(cx).language;
            matches!(language.as_str(), "scss" | "vue" | "svelte")
                .then(|| crate::lang::web::sassmembers::reference(language, &text.to_string(), offset))
                .flatten()
        });
        // A key, a URL: a string that leads somewhere does as a whole.
        let literal = path
            .extension()
            .is_some_and(|e| e == "kt" || e == "java")
            .then(|| crate::http::httpnav::literal_at(&text.to_string(), offset))
            .flatten();
        // The name by which a UI test finds an element, and the element's own.
        let language = self.view.upgrade().map(|v| v.read(cx).language.clone()).unwrap_or_default();
        let test_id = ide_language::has_test_ids(&language)
            .then(|| text.to_string())
            .and_then(|whole| Some((ide_language::test_id_at(&language, &whole, offset)?.range, whole)));
        // A variable of a `.env` file, in code or in the file.
        let env_name = (ide_language::ENV_LANGUAGES.contains(&&*language) || language == ide_language::DOTENV)
            .then(|| text.to_string())
            .and_then(|whole| Some((ide_language::env_name_at(&language, &whole, offset)?.range, whole)));
        // A table or a model that SQLAlchemy reads from a string.
        let model = python
            .then(|| text.to_string())
            .and_then(|whole| Some((ide_language::alchemy_name_at(&whole, offset)?.1, whole)));
        let segment = java
            .as_ref()
            .map(|s| s.range.clone())
            .or_else(|| test_id.as_ref().or(env_name.as_ref()).or(model.as_ref()).map(|(range, _)| range.clone()))
            .or(literal)
            .or_else(|| sass.as_ref().map(|s| s.range.clone()))
            .or_else(|| request.as_ref().map(|r| r.range.clone()));
        let jvm = self
            .view
            .upgrade()
            .map(|v| v.read(cx).path.clone())
            .filter(|p| crate::lang::jvm::java::javanav::applies(p));
        let jvm = jvm.map(|path| (path, text.to_string()));
        let libraries = self.backend.library_roots.lock().clone();
        let makefile = self.view.upgrade().filter(|v| v.read(cx).language == "makefile");
        let makefile = makefile.map(|v| (v.read(cx).path.clone(), text.to_string()));
        let strings = self
            .view
            .upgrade()
            .is_some_and(|v| ide_language::Syntax::PROPERTY_KEY_LANGUAGES.contains(&v.read(cx).language.as_str()));
        let named = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let by_name = named.clone();
        let plugins = self.backend.plugins();
        let ask = self.ask(&self.definition, text.len(), cx, move |host, w, id, doc| async move {
            if let Some((path, text)) = makefile {
                let found = tokio::task::spawn_blocking(move || {
                    ide_buildfiles::makefile_names::definitions(&path, &text, offset)
                });
                let location = |(path, text, at): (PathBuf, String, usize)| {
                    let at = pos_at(&Rope::from(text.as_str()), at);
                    Location { path: path.into(), range: ide_core::Range { start: at, end: at }, uri: None }
                };
                return Ok(found
                    .await
                    .ok()
                    .flatten()
                    .map(|(_, all)| all.into_iter().map(location).collect())
                    .unwrap_or_default());
            }
            // What a plugin's index says of its own files goes before a server that reads them as plain text.
            if let Some(plugins) = plugins
                && let Ok(Some(found)) =
                    ide_host::plugins::index_ops::plugin_navigation_goto(&host, &plugins, &w, doc, pos).await
                && !found.targets.is_empty()
            {
                return Ok(found.targets);
            }
            if let Some(segment) = java {
                let found = crate::lang::jvm::java::xmljava::targets(&host, &w, path, segment).await;
                if found.as_ref().is_ok_and(|f| !f.is_empty()) {
                    return found;
                }
                // A name that is nowhere, or that couldn't be looked up, is left to the XML server, if there is one,
                // and to the links.
                let server = ide_host::ops::lsp::lsp_goto(&host, &w, doc, pos, GotoKind::Definition).await;
                return if server.as_ref().is_ok_and(|s| !s.is_empty()) { server } else { found };
            }
            if let Some(request) = request {
                return crate::http::httpnav::definitions(&host, &w, &request).await;
            }
            if let Some(at) = sass {
                let members = ide_host::ops::nav::web_sass_members(&host, &w, doc).await.unwrap_or_default();
                if let Some(member) = crate::lang::web::sassmembers::find(&members, &at) {
                    return Ok(vec![member.location.clone()]);
                }
            }
            // A pytest fixture's name leads to the fixture pytest uses; the server sees a parameter.
            if python
                && let Some((_, fixture)) =
                    crate::lang::py::python::fixture_definition(&host, &w, doc, pos, pydantic).await
            {
                return Ok(vec![fixture]);
            }
            if let Some((_, whole)) = test_id {
                let found = ide_host::ops::nav::nav_test_ids(&host, &w, path.clone(), whole, offset as u32, id).await?;
                if let Some(found) = found.filter(|f| !f.is_empty()) {
                    return Ok(found);
                }
            }
            if let Some((_, whole)) = model {
                let found = ide_host::ops::nav::nav_alchemy(&host, &w, path.clone(), whole, offset as u32, id).await?;
                if let Some(found) = found.filter(|f| !f.is_empty()) {
                    return Ok(found);
                }
            }
            if let Some((_, whole)) = env_name {
                let found = ide_host::ops::nav::nav_env_vars(&host, &w, path.clone(), whole, offset as u32, id).await?;
                if let Some(found) = found.filter(|f| !f.is_empty()) {
                    return Ok(found);
                }
            }
            let found = ide_host::ops::lsp::lsp_goto(&host, &w, doc, pos, GotoKind::Definition).await;
            // A package or a property key, which a JVM server has no declaration for.
            if let Some((path, text)) = jvm.filter(|_| !found.as_ref().is_ok_and(|f| !f.is_empty())) {
                let own =
                    crate::lang::jvm::java::javanav::definitions(&host, &w, &path, &text, offset, libraries).await;
                if !own.is_empty() {
                    return Ok(own);
                }
            }
            // A string no type connects to the property it names (`['key']` for `{ key: 1 }`).
            if strings
                && !found.as_ref().is_ok_and(|f| !f.is_empty())
                && let Ok(Some(keys)) = ide_host::ops::nav::nav_string_keys(&host, &w, doc, pos, id).await
                && !keys.targets.is_empty()
            {
                named.store(true, std::sync::atomic::Ordering::Relaxed);
                return Ok(keys.targets.into_iter().map(|t| t.location).collect());
            }
            found
        });
        let (cell, note) = (self.definitions.clone(), self.note.clone());
        let view = self.view.clone();
        let c_family = self.is_c_family(cx);
        cx.spawn(async move |cx| {
            let (mut found, mut remark) = (ask.await, None);
            let nothing = match &found {
                Ok(found) => found.is_empty(),
                Err(e) => crate::code::hints::failure(e.as_ref()).kind != ide_core::error::ErrorKind::Cancelled,
            };
            if nothing {
                let provider = view.read_with(cx, |v, _| v.provider()).ok().flatten();
                let link = provider.map(|p| cx.update(|cx| p.link_at(&text, offset, cx)));
                if let Some(link) = link
                    && let Some(link) = link.await
                {
                    cell.borrow_mut().clear();
                    note.set(None);
                    return Ok(vec![link]);
                }
                let provider = view.read_with(cx, |v, _| v.provider()).ok().flatten();
                let answered = found.is_ok();
                let guess = provider.map(|p| cx.update(|cx| p.syntax_definitions(&text, offset, answered, cx)));
                if let Some(guess) = guess {
                    let guessed = guess.await;
                    if !guessed.is_empty() {
                        remark = match answered {
                            false => Some(crate::code::syntaxnav::NOTE),
                            true => c_family.then_some(crate::code::syntaxnav::INDEX_NOTE),
                        };
                        found = Ok(guessed);
                    }
                }
            }
            let found = match found {
                Ok(found) => found,
                Err(e) => {
                    let unavailable = e
                        .downcast_ref::<ide_core::IdeError>()
                        .is_some_and(|e| e.kind == ide_core::error::ErrorKind::Unavailable);
                    if unavailable {
                        view.update(cx, |v, cx| {
                            v.say(crate::ui::prompt::Level::Error, crate::code::hints::failure(e.as_ref()).message, cx)
                        })
                        .ok();
                    }
                    return Err(e);
                }
            };
            let mut found = found;
            if let Ok((path, language)) = view.read_with(cx, |v, _| (v.path.clone(), v.language.clone())) {
                let source = text.to_string();
                ide_edit::shorthand::without_itself(&mut found, &language, &path, &source, offset, pos);
            }
            // The whole path of an `#include` line is its link, as clangd's document link is.
            let row = text.offset_to_point(offset).row;
            let line_start = text.line_start_offset(row);
            let line = text.slice(line_start..text.line_end_offset(row)).to_string();
            let include =
                c_family.then(|| include_span(&line)).flatten().map(|s| line_start + s.start..line_start + s.end);
            let word = include
                .or(segment)
                .or_else(|| text.word_range(offset))
                .map(|r| lsp_types::Range::new(text.offset_to_position(r.start), text.offset_to_position(r.end)));
            let links = found
                .iter()
                .filter_map(|l| {
                    let to_lsp = |p: Pos| lsp_types::Position::new(p.line, p.col);
                    let range = lsp_types::Range::new(to_lsp(l.range.start), to_lsp(l.range.end));
                    Some(lsp_types::LocationLink {
                        origin_selection_range: word,
                        target_uri: uri_of(&l.path)?,
                        target_range: range,
                        target_selection_range: range,
                    })
                })
                .collect();
            *cell.borrow_mut() = found;
            let named = by_name.load(std::sync::atomic::Ordering::Relaxed);
            note.set(if named { Some("Matched by name only") } else { remark });
            Ok(links)
        })
    }

    pub(crate) fn open_place(&self, (path, at): crate::lang::go::godoc::Place, cx: &mut App) {
        self.intel.update(cx, |intel, cx| intel.open(path, Some(at), cx));
    }

    /// The document link, address or path at `offset`, for a place without a definition.
    fn link_at(&self, text: &Rope, offset: usize, cx: &mut App) -> Task<Option<lsp_types::LocationLink>> {
        let Some(view) = self.view.upgrade() else { return Task::ready(None) };
        let (path, doc, text) = (view.read(cx).path.clone(), self.doc, text.clone());
        let source = text.clone();
        let found = self.backend.call(cx, move |host, w| async move {
            Ok(crate::code::doclinks::at(&host, &w, doc, &path, &source, offset).await)
        });
        cx.background_spawn(async move {
            let (origin, target) = found.await.ok()??;
            let at = match &target {
                crate::code::doclinks::Target::Path(_, Some(at)) => lsp_types::Position::new(at.line, at.col),
                _ => lsp_types::Position::new(0, 0),
            };
            let origin =
                lsp_types::Range::new(text.offset_to_position(origin.start), text.offset_to_position(origin.end));
            Some(lsp_types::LocationLink {
                origin_selection_range: Some(origin),
                target_uri: crate::code::doclinks::uri(&target)?,
                target_range: lsp_types::Range::new(at, at),
                target_selection_range: lsp_types::Range::new(at, at),
            })
        })
    }

    /// The declarations the syntax tree and the project index have for the name at `offset`: of any name when no server
    /// answers, else (`answered`) of what a running one is known to miss, C and C++ without a compilation database and
    /// Java classes in Groovy code.
    fn syntax_definitions(&self, text: &Rope, offset: usize, answered: bool, cx: &mut App) -> Task<Vec<Location>> {
        let Some(view) = self.view.upgrade() else { return Task::ready(Vec::new()) };
        let (path, language) = (view.read(cx).path.clone(), view.read(cx).language.to_string());
        let groovy = answered && language == "groovy";
        if (answered && !groovy && !is_c_family(&path)) || ide_core::is_virtual_uri(&path.to_string_lossy()) {
            return Task::ready(Vec::new());
        }
        let (doc, pos, text) = (self.doc, pos_at(text, offset), text.clone());
        let found = self.backend.call(cx, move |host, w| async move {
            let text = text.to_string();
            if groovy {
                return Ok(crate::code::syntaxnav::imported_class(&host, &w, &path, &text, offset).await);
            }
            let asked =
                crate::code::syntaxnav::Asked { doc, path: &path, language: &language, text: &text, offset, pos };
            Ok(crate::code::syntaxnav::declarations(&host, &w, asked, !answered).await)
        });
        cx.background_spawn(async move { found.await.unwrap_or_default() })
    }
}
