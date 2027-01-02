//! Go to Declaration and Find Usages between Kotlin code and what it names in strings: the keys and modules of
//! `application.conf` or `application.yaml`, the providers of `authenticate`, the routes that a client's URL reaches and
//! the stubs of WireMock. Related Symbol goes from a plugin or a provider to what configures it.

use crate::ops::koin::KoinPlace;
use crate::ops::routes::{self, Code, RouteSource};
use crate::{Host, Project};
use ide_command::command;
use ide_core::{DocId, IdeResult, IpcPath, Location, Pos, Range};
use ide_language::conf::hocon::{KeyPlace, Layers, is_application_yaml, parse_path, render_path};
use ide_language::conf::{ConfFiles, TextIndex};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The key whose list names the functions a Ktor server starts.
const MODULES: &str = "ktor.application.modules";

/// The files of a configuration, open documents first.
struct Files<'a>(&'a Project);

impl ConfFiles for Files<'_> {
    fn read(&self, path: &Path) -> Option<Arc<str>> {
        crate::ops::string_keys::text_of(self.0, path).map(Into::into)
    }

    fn list(&self, dir: &Path) -> Vec<String> {
        routes::file_names(dir)
    }
}

fn places(project: &Project, dir: &Path, key: &str) -> Vec<KeyPlace> {
    Layers::of_application(dir, &Files(project), &|| false).places(key)
}

/// The key in the configuration that the code in `source` runs with: of its own module, or for a module without one
/// of the only other that has the key, as a library's code is started by an application.
fn places_from(project: &Project, code: &Code, source: &Path, key: &str) -> Vec<(PathBuf, KeyPlace)> {
    let own = routes::resource_dirs(source);
    let of = |dir: &PathBuf| -> Vec<(PathBuf, KeyPlace)> {
        places(project, dir, key).into_iter().map(|p| (dir.clone(), p)).collect()
    };
    let found: Vec<_> = own.iter().flat_map(of).collect();
    if !found.is_empty() || own.iter().any(|dir| code.configs.contains(dir)) {
        return found;
    }
    let mut others: Vec<_> = code.configs.iter().map(of).filter(|found| !found.is_empty()).collect();
    if others.len() == 1 { others.remove(0) } else { Vec::new() }
}

fn kotlin_or_java(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "kt" || e == "java")
}

fn conf(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "conf") || is_application_yaml(path)
}

fn with_text(sources: &[RouteSource], path: &Path, text: &str) -> Vec<RouteSource> {
    let others = sources.iter().filter(|s| s.path.0 != *path).cloned();
    others.chain([RouteSource { path: path.to_path_buf().into(), text: text.to_owned() }]).collect()
}

/// The sources with the text of those that were changed and not saved.
fn as_open(project: &Project, sources: &[RouteSource]) -> Vec<RouteSource> {
    let unsaved: HashMap<_, _> = project.documents.unsaved_texts(kotlin_or_java).into_iter().collect();
    let text = |s: &RouteSource| unsaved.get(&s.path.0).unwrap_or(&s.text).clone();
    sources.iter().map(|s| RouteSource { path: s.path.clone(), text: text(s) }).collect()
}

/// Where the string at `pos` leads; none when it is nothing of these and the usual request has to answer.
pub(crate) async fn definition(host: &Host, window: &str, doc: DocId, pos: Pos) -> Option<Vec<Location>> {
    let project = host.project(window).ok()?;
    let path = project.documents.identity(doc).ok()?.0;
    if !(kotlin_or_java(&path) || conf(&path)) {
        return None;
    }
    let text = project.documents.text_of(&path)?;
    let offset = TextIndex::new(&text).offset(pos);
    let found = if conf(&path) {
        module_function(host, window, project, path, pos).await
    } else if in_string(&text, offset) && routes::names_places(&text) {
        in_code(host, window, project, path, text, offset).await
    } else {
        return None;
    };
    match found {
        Ok(found) => Some(found).filter(|f| !f.is_empty()),
        Err(e) => {
            tracing::debug!("the string at {pos:?} was not looked up: {e}");
            None
        }
    }
}

/// Whether there may be a string at `offset`: a quote on both sides in its line. Cheap, before anything is parsed.
fn in_string(text: &str, offset: usize) -> bool {
    let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let end = text[offset..].find('\n').map_or(text.len(), |i| offset + i);
    text[start..offset].contains('"') && text[offset..end].contains('"')
}

async fn in_code(
    host: &Host,
    window: &str,
    project: Arc<Project>,
    path: PathBuf,
    text: String,
    offset: usize,
) -> IdeResult<Vec<Location>> {
    let code = routes::code(host, window).await?;
    let endpoints = routes::project_endpoints(host, window).await?;
    host.blocking(move || {
        let kotlin = with_text(&as_open(&project, &code.kotlin), &path, &text);
        if let Some(key) = routes::config::key_at(&kotlin, &path, offset) {
            let found = places_from(&project, &code, &path, &render_path(&key));
            return Ok(found.into_iter().map(|(_, p)| Location::file(p.path, p.range)).collect());
        }
        let providers = routes::plugins::providers_at(&kotlin, &path, offset);
        if !providers.is_empty() {
            return Ok(providers.into_iter().map(|(path, range)| Location::file(path, range)).collect());
        }
        let jvm = with_text(&as_open(&project, &code.jvm), &path, &text);
        let found = routes::reach::targets(&kotlin, &jvm, &endpoints, &path, offset);
        Ok(found.into_iter().map(|(path, range)| Location::file(path, range)).collect())
    })
    .await
}

/// The function that the element at `pos` of `ktor.application.modules` names.
async fn module_function(
    host: &Host,
    window: &str,
    project: Arc<Project>,
    path: PathBuf,
    pos: Pos,
) -> IdeResult<Vec<Location>> {
    let (conf, own) = (path.clone(), project.clone());
    let named = move || {
        let layers = Layers::load(&conf, &Files(&own), &|| false);
        let own = layers.places(MODULES).into_iter().filter(|p| p.path == conf).flat_map(|p| p.elements);
        let at = own.into_iter().find(|e| e.range.start <= pos && pos <= e.range.end);
        Ok(at.and_then(|e| e.text))
    };
    let Some(name) = host.blocking(named).await? else { return Ok(Vec::new()) };
    let code = routes::code(host, window).await?;
    host.blocking(move || {
        let found = routes::config::module_function(&as_open(&project, &code.kotlin), &name, &routes::module_of(&path));
        Ok(found.into_iter().map(|(path, range)| Location::file(path, range)).collect())
    })
    .await
}

/// The Kotlin code that reads the key at `pos` of an application's configuration.
pub(crate) async fn config_uses(host: &Host, window: &str, doc: DocId, pos: Pos) -> Vec<Location> {
    let found = async {
        let project = host.project(window).ok()?;
        let path = project.documents.identity(doc).ok()?.0;
        if !conf(&path) {
            return None;
        }
        let (own, at) = (project.clone(), path.clone());
        let key = host.blocking(move || {
            let layers = Layers::load(&at, &Files(&own), &|| false);
            Ok(layers.key_at(&at, pos).filter(|_| layers.application))
        });
        let key = parse_path(&key.await.ok()??)?;
        let code = routes::code(host, window).await.ok()?;
        let uses = host.blocking(move || {
            let written = render_path(&key);
            // Code of the same source set runs with the same configuration.
            let mut known: HashMap<Vec<PathBuf>, bool> = HashMap::new();
            let mut reads = |source: &Path| {
                *known.entry(routes::resource_dirs(source)).or_insert_with(|| {
                    let found = places_from(&project, &code, source, &written);
                    found.iter().any(|(_, p)| p.path == path)
                })
            };
            let uses = routes::config::uses(&as_open(&project, &code.kotlin), &key);
            Ok(uses.into_iter().filter(|u| reads(&u.path)).map(|u| Location::file(u.path, u.range)).collect())
        });
        uses.await.ok()
    };
    found.await.unwrap_or_default()
}

/// What configures the plugin of the `install(…)` or the provider of the `authenticate(…)` at `at` in the Kotlin file
/// `path`, and from a provider the routes that ask for it.
#[command(trust = trusted)]
pub async fn ktor_related(
    host: &Host,
    window: &str,
    path: IpcPath,
    text: String,
    at: Pos,
) -> IdeResult<Vec<KoinPlace>> {
    if !text.contains("io.ktor.") {
        return Ok(Vec::new());
    }
    let project = host.project(window)?;
    let code = routes::code(host, window).await?;
    host.blocking(move || {
        let kotlin = with_text(&as_open(&project, &code.kotlin), &path.0, &text);
        let offset = TextIndex::new(&text).offset(at);
        let found = routes::plugins::settings(&kotlin, &path.0, offset);
        let mut places = found.places;
        if let Some((source, key)) = found.key {
            let keys = places_from(&project, &code, &source, &render_path(&key));
            places.extend(keys.into_iter().map(|(_, p)| (p.path, p.range)));
        }
        let files = Files(&project);
        let place = |(path, range): (PathBuf, Range)| {
            let of_code = kotlin.iter().find(|s| s.path.0 == path).map(|s| s.text.as_str().into());
            let text = of_code.or_else(|| files.read(&path)).unwrap_or_default();
            let line = text.lines().nth(range.start.line as usize).unwrap_or_default().trim().to_owned();
            KoinPlace { path: path.into(), pos: range.start, text: line }
        };
        Ok(places.into_iter().map(place).collect())
    })
    .await
}

ide_command::domain!(ktor: ktor_related);

#[cfg(test)]
#[path = "ktor_tests.rs"]
mod tests;
