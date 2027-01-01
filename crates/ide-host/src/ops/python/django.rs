//! What Django and Jinja2 templates refer to in the project (templates, URL names, static files, tag libraries), read once and
//! again after a file of theirs changes, and the answers for a template: completion, declarations, problems.

use crate::ops::routes;
use crate::{Host, Project};
use ide_command::command;
use ide_core::{IdeResult, IpcPath};
use ide_language::django::{self, Completion, DjangoProject, Library, Named, Place, Target, Url};
use ide_language::jinja;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::SystemTime;

/// Files of `templates` and `static` folders kept, and the size of a Python module worth reading.
const MAX_FILES: usize = 20_000;
const MAX_MODULE_BYTES: u64 = 2 * 1024 * 1024;

type Cache = Mutex<HashMap<PathBuf, Arc<DjangoProject>>>;
static CACHE: LazyLock<Cache> = LazyLock::new(Default::default);
/// Bumped on every invalidation, so a scan that raced with a file change is not stored.
static EPOCH: AtomicUsize = AtomicUsize::new(0);

/// Bytes `from..to` of the asked text.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DjangoCompletions {
    pub from: u32,
    pub options: Vec<Completion>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DjangoDeclaration {
    pub from: u32,
    pub to: u32,
    pub targets: Vec<Place>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DjangoProblem {
    pub producer: String,
    pub from: u32,
    pub to: u32,
    pub message: String,
    /// The libraries that bring an unknown tag or filter.
    pub libraries: Vec<String>,
    /// The template file to create for a missing one.
    pub create: Option<IpcPath>,
}

fn has_folder(path: &Path, name: &str) -> bool {
    path.parent().is_some_and(|dir| dir.iter().any(|part| part == name))
}

/// The name `path` has below its innermost folder `folder`.
fn below(path: &Path, folder: &str) -> Option<String> {
    let parts: Vec<&str> = path.iter().map(|p| p.to_str()).collect::<Option<_>>()?;
    let at = parts[..parts.len() - 1].iter().rposition(|p| *p == folder)?;
    Some(parts[at + 1..].join("/"))
}

fn is_settings(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "py")
        && (path.file_name().is_some_and(|n| n == "settings.py")
            || path.parent().is_some_and(|dir| dir.file_name().is_some_and(|n| n == "settings")))
}

/// Files that came, went or changed may change what the templates of the project refer to.
pub(crate) fn files_changed(root: &Path, changed: &[PathBuf], removed: &[PathBuf]) {
    if changed.is_empty() && removed.is_empty() {
        return;
    }
    let Ok(mut cache) = CACHE.lock() else { return };
    EPOCH.fetch_add(1, Ordering::SeqCst);
    let Some(known) = cache.get(root) else { return };
    // A template or static file whose text alone changed is the same file.
    let listed = |path: &Path| {
        let mut all = known.templates.iter().chain(&known.statics);
        all.any(|n| n.place.path.0 == path)
    };
    let matters = |path: &PathBuf| path.extension().is_some_and(|e| e == "py") || !listed(path);
    if changed.iter().any(matters) || !removed.is_empty() {
        cache.remove(root);
    }
}

async fn project(host: &Host, window: &str) -> IdeResult<Arc<DjangoProject>> {
    let project = host.project(window)?;
    let root = project.root.clone();
    if let Some(found) = CACHE.lock().ok().and_then(|c| c.get(&root).cloned()) {
        return Ok(found);
    }
    let epoch = EPOCH.load(Ordering::SeqCst);
    let (names, endpoints) = routes::url_names(host, window).await?;
    let found = host
        .blocking(move || {
            let packages = crate::ops::pytest_fixtures::interpreter_site_packages(&project);
            let mut found = scan(&project, &packages);
            found.open_urls = names.open;
            found.urls = names
                .names
                .into_iter()
                .map(|n| Url {
                    name: n.name,
                    place: Place { path: n.path.into(), line: n.line, col: n.col },
                    url: n.url,
                    arguments: n.arguments,
                })
                .collect();
            let endpoint = |e: routes::FlaskEndpoint| {
                let place = Place { path: e.path.into(), line: e.line, col: e.col };
                Named { name: e.name, place }
            };
            found.endpoints = endpoints.into_iter().map(endpoint).collect();
            Ok(Arc::new(found))
        })
        .await?;
    if let Ok(mut cache) = CACHE.lock()
        && EPOCH.load(Ordering::SeqCst) == epoch
    {
        cache.insert(root, found.clone());
    }
    Ok(found)
}

fn read_module(path: &Path) -> Option<String> {
    std::fs::metadata(path).ok().filter(|m| m.len() <= MAX_MODULE_BYTES)?;
    std::fs::read_to_string(path).ok()
}

type Folders = HashMap<PathBuf, (Option<SystemTime>, Vec<PathBuf>)>;

/// The template folders the Python file `path` declares, read again when it changed.
fn template_folders(path: &Path) -> Vec<PathBuf> {
    static READ: LazyLock<Mutex<Folders>> = LazyLock::new(Default::default);
    let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    if let Ok(read) = READ.lock()
        && let Some((at, folders)) = read.get(path)
        && *at == modified
    {
        return folders.clone();
    }
    let found = read_module(path).map(|text| django::template_folders(path, &text)).unwrap_or_default();
    if let Ok(mut read) = READ.lock() {
        if read.len() >= MAX_FILES {
            read.clear();
        }
        read.insert(path.to_path_buf(), (modified, found.clone()));
    }
    found
}

fn scan(project: &Project, packages: &[PathBuf]) -> DjangoProject {
    let files: Mutex<Vec<PathBuf>> = Mutex::default();
    for root in std::iter::once(project.root.clone()).chain(project.content_roots()) {
        ide_vfs::walk_files(&root, &project.search_excludes_in(&root), |path| {
            if let Ok(mut files) = files.lock() {
                files.push(path.to_path_buf());
            }
        });
    }
    let mut files = files.into_inner().unwrap_or_default();
    files.retain(|p| !p.iter().any(|part| part == "node_modules" || part == "site-packages"));
    files.sort();
    files.dedup();
    let mut out = DjangoProject { root: project.root.clone().into(), ..read_files(&files) };
    let (installed, known) = installed_templates(packages);
    // A folder that `TEMPLATES` names may have any name: a file at the end of whose path a template is may be it.
    let is_page = |p: &&PathBuf| {
        p.extension().is_some_and(|e| {
            e == "html" || e == "htm" || e == "txt" || e == "xml" || e == "j2" || e == "jinja" || e == "jinja2"
        })
    };
    for page in files.iter().filter(is_page).filter(|p| !has_folder(p, "templates")).take(MAX_FILES) {
        let parts: Vec<_> =
            page.strip_prefix(&project.root).unwrap_or(page).iter().filter_map(|p| p.to_str()).collect();
        out.other_templates.extend((0..parts.len()).map(|from| parts[from..].join("/")));
    }
    out.other_templates.extend(installed);
    out.packages_known = known;
    out
}

/// What the files of a project give its templates, without its URL names.
fn read_files(files: &[PathBuf]) -> DjangoProject {
    let mut out = DjangoProject::default();
    let manage: Vec<&Path> =
        files.iter().filter(|p| p.file_name().is_some_and(|n| n == "manage.py")).filter_map(|p| p.parent()).collect();
    let mut static_dirs: Vec<PathBuf> = Vec::new();
    let mut collected: Vec<PathBuf> = Vec::new();
    let mut libraries: Vec<Library> = Vec::new();
    let mut folders: Vec<PathBuf> = Vec::new();
    for path in files.iter().filter(|p| p.extension().is_some_and(|e| e == "py")) {
        folders.extend(template_folders(path));
        if let Some(name) = django::library_of(path) {
            let Some(text) = read_module(path) else { continue };
            let mut library = Library { name, ..Library::default() };
            django::read_library(&text, &mut library);
            libraries.push(library);
        } else if is_settings(path) {
            let Some(text) = read_module(path) else { continue };
            // `BASE_DIR` of the project template is the folder of `manage.py`.
            let base =
                manage.iter().copied().filter(|dir| path.starts_with(dir)).max_by_key(|d| d.components().count());
            let base = base.or_else(|| path.ancestors().nth(2)).unwrap_or(path);
            let settings = django::read_settings(&text, base);
            out.builtins.extend(settings.builtins);
            static_dirs.extend(settings.static_dirs);
            collected.extend(settings.static_root);
            out.settings.extend(settings.constants.into_iter().map(|c| {
                let line = text[..c.bytes.start].rfind('\n').map_or(0, |n| n + 1);
                let place = Place {
                    path: path.clone().into(),
                    line: text[..line].matches('\n').count() as u32,
                    col: text[line..c.bytes.start].encode_utf16().count() as u32,
                };
                Named { name: c.name, place }
            }));
        }
    }
    out.libraries = libraries;
    let named = |name: String, path: &Path| Named { name, place: Place { path: path.into(), line: 0, col: 0 } };
    let in_folder = |path: &Path| {
        let folder = folders.iter().filter(|dir| path.starts_with(dir)).max_by_key(|dir| dir.components().count())?;
        let name = path.strip_prefix(folder).ok()?.iter().filter_map(|p| p.to_str()).collect::<Vec<_>>().join("/");
        (path.extension().is_some_and(|e| e != "py")).then_some(name)
    };
    for path in files {
        if out.templates.len() < MAX_FILES
            && let Some(name) = in_folder(path).or_else(|| below(path, "templates"))
        {
            out.templates.push(named(name, path));
        }
        if out.statics.len() >= MAX_FILES || collected.iter().any(|dir| path.starts_with(dir)) {
            continue;
        }
        let listed = static_dirs.iter().find_map(|dir| {
            Some(path.strip_prefix(dir).ok()?.iter().filter_map(|p| p.to_str()).collect::<Vec<_>>().join("/"))
        });
        if let Some(name) = listed.or_else(|| below(path, "static")) {
            out.statics.push(named(name, path));
        }
    }
    out
}

/// The names of the templates of installed packages; whether the packages were found.
fn installed_templates(packages: &[PathBuf]) -> (BTreeSet<String>, bool) {
    fn templates(dir: &Path, prefix: &str, out: &mut BTreeSet<String>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let Ok(name) = entry.file_name().into_string() else { continue };
            let name = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                templates(&entry.path(), &name, out);
            } else if out.len() < MAX_FILES {
                out.insert(name);
            }
        }
    }
    fn folders(dir: &Path, depth: usize, out: &mut BTreeSet<String>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let name = entry.file_name();
            if name == "templates" {
                templates(&entry.path(), "", out);
            } else if depth < 6 && name != "__pycache__" && name != "locale" && name != "node_modules" {
                folders(&entry.path(), depth + 1, out);
            }
        }
    }
    let mut out = BTreeSet::new();
    let known = packages.iter().any(|p| p.is_dir());
    packages.iter().for_each(|dir| folders(dir, 0, &mut out));
    (out, known)
}

fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// What completes at byte `at` of the template `text`, a Jinja2 one or a Django one.
#[command(trust = trusted)]
pub async fn django_complete(
    host: &Host,
    window: &str,
    path: IpcPath,
    text: String,
    at: u32,
    jinja: bool,
) -> IdeResult<Option<DjangoCompletions>> {
    let project = project(host, window).await?;
    host.blocking(move || {
        let find = if jinja { jinja::complete } else { django::complete };
        let found = text.get(..at as usize).and_then(|_| find(&text, &path.0, at as usize, &project, &read));
        Ok(found.map(|c| DjangoCompletions { from: c.from as u32, options: c.options }))
    })
    .await
}

/// Where the name at byte `at` of the template `text` is declared.
#[command(trust = trusted)]
pub async fn django_declaration(
    host: &Host,
    window: &str,
    path: IpcPath,
    text: String,
    at: u32,
    jinja: bool,
) -> IdeResult<Option<DjangoDeclaration>> {
    let project = project(host, window).await?;
    host.blocking(move || {
        if jinja {
            let found = text.get(..at as usize);
            let found = found.and_then(|_| jinja::declaration(&text, &path.0, at as usize, &project, &read));
            let answer = |(name, targets): (std::ops::Range<usize>, _)| DjangoDeclaration {
                from: name.start as u32,
                to: name.end as u32,
                targets,
            };
            return Ok(found.map(answer));
        }
        let found =
            text.get(..at as usize).and_then(|_| django::declaration(&text, &path.0, at as usize, &project, &read));
        Ok(found.map(|(name, targets)| {
            let place = |target| match target {
                Target::Here(bytes) => {
                    let (line, col) = django::line_col(&text, bytes.start);
                    Place { path: path.clone(), line, col }
                }
                Target::There(place) => place,
            };
            DjangoDeclaration {
                from: name.start as u32,
                to: name.end as u32,
                targets: targets.into_iter().map(place).collect(),
            }
        }))
    })
    .await
}

/// The problems of the template `text` that the inspections `on` look for.
#[command(trust = trusted)]
pub async fn django_problems(
    host: &Host,
    window: &str,
    path: IpcPath,
    text: String,
    on: Vec<String>,
    jinja: bool,
) -> IdeResult<Vec<DjangoProblem>> {
    let project = project(host, window).await?;
    host.blocking(move || {
        let on = |producer: &str| on.iter().any(|p| p == producer);
        let found = match jinja {
            true if on("jinja-missing-template") => jinja::problems(&text, &path.0, &project),
            true => Vec::new(),
            false => django::problems(&text, &path.0, &project, on),
        };
        let templates = project.root.0.join("templates");
        let problem = |p: django::TemplateProblem| {
            let name = &text[p.bytes.clone()];
            DjangoProblem {
                libraries: match p.producer {
                    "django-unloaded-tag" => django::libraries_with(&project, name, true),
                    "django-unloaded-filter" => django::libraries_with(&project, name, false),
                    _ => Vec::new(),
                },
                create: p
                    .producer
                    .ends_with("-missing-template")
                    .then(|| templates.join(name.split('#').next().unwrap_or(name)).into()),
                producer: p.producer.into(),
                from: p.bytes.start as u32,
                to: p.bytes.end as u32,
                message: p.message,
            }
        };
        Ok(found.into_iter().map(problem).collect())
    })
    .await
}

/// The constants of the project's settings modules.
#[command(trust = trusted)]
pub async fn django_settings(host: &Host, window: &str) -> IdeResult<Vec<Named>> {
    Ok(project(host, window).await?.settings.clone())
}

/// The endpoints of the project's Flask apps.
#[command(trust = trusted)]
pub async fn flask_endpoints(host: &Host, window: &str) -> IdeResult<Vec<Named>> {
    Ok(project(host, window).await?.endpoints.clone())
}

ide_command::domain!(django: django_complete, django_declaration, django_problems, django_settings, flask_endpoints);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_files_of_a_project_are_what_its_templates_refer_to() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let files = [
            ("manage.py", ""),
            ("config/settings.py", "STATICFILES_DIRS = [BASE_DIR / 'assets']\nSTATIC_ROOT = BASE_DIR / 'static'\n"),
            ("shop/templates/shop/a.html", ""),
            ("shop/templatetags/__init__.py", ""),
            (
                "shop/templatetags/prices.py",
                "from django import template\nregister = template.Library()\n@register.filter\ndef euros(v): ...\n",
            ),
            ("shop/static/shop/a.css", ""),
            ("assets/b.css", ""),
            ("static/shop/a.css", ""),
        ];
        let files: Vec<PathBuf> = files
            .iter()
            .map(|(name, text)| {
                let path = root.join(name);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, text).unwrap();
                path
            })
            .collect();
        let found = read_files(&files);
        let names = |list: &[Named]| list.iter().map(|n| n.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&found.templates), ["shop/a.html"]);
        assert_eq!(names(&found.statics), ["shop/a.css", "b.css"]);
        assert_eq!(names(&found.settings), ["STATICFILES_DIRS", "STATIC_ROOT"]);
        assert_eq!(found.settings[1].place.line, 1);
        assert_eq!(found.libraries.len(), 1);
        assert!(found.libraries[0].name == "prices" && found.libraries[0].filters.contains("euros"));
    }

    #[test]
    fn the_template_folder_of_a_flask_app_holds_templates() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, text: &str| {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            path
        };
        let files = [
            write("app.py", "app = Flask(__name__, template_folder='views')\n"),
            write("views/shop/a.html", ""),
            write("other/b.html", ""),
        ];
        let names: Vec<String> = read_files(&files).templates.into_iter().map(|t| t.name).collect();
        assert_eq!(names, ["shop/a.html"]);
    }

    #[test]
    fn templates_of_installed_packages_are_known() {
        let dir = tempfile::tempdir().unwrap();
        let admin = dir.path().join("django/contrib/admin/templates/admin");
        std::fs::create_dir_all(&admin).unwrap();
        std::fs::write(admin.join("base.html"), "").unwrap();
        let (found, known) = installed_templates(&[dir.path().to_path_buf()]);
        assert!(known && found.contains("admin/base.html"), "{found:?}");
        assert!(!installed_templates(&[dir.path().join("none")]).1);
    }
}
