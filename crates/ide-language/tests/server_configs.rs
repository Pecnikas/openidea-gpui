//! `fixtures/server-configs`: languages and problems of the files as they lie on disk.

use ide_language::LanguageRegistry;
use ide_language::conf::{ConfFiles, Problem, Severity, TextIndex, hocon, nginx, systemd};
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct Disk;

impl ConfFiles for Disk {
    fn read(&self, path: &Path) -> Option<Arc<str>> {
        std::fs::read_to_string(path).ok().map(Into::into)
    }

    fn list(&self, dir: &Path) -> Vec<String> {
        let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
        entries.filter_map(|e| e.file_name().into_string().ok()).collect()
    }
}

fn fixture(name: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/server-configs");
    dunce::canonicalize(root).unwrap().join(name)
}

type Check<'a> = &'a dyn Fn(&Path) -> Vec<Problem>;

/// The numbers of the lines under a `# problem:` comment.
fn marked(text: &str) -> Vec<u32> {
    let marks = text.lines().enumerate().filter(|(_, l)| l.trim_start().starts_with("# problem:"));
    marks.map(|(i, _)| i as u32 + 1).collect()
}

fn lines(problems: &[Problem], text: &str) -> Vec<u32> {
    let index = TextIndex::new(text);
    problems.iter().map(|p| index.pos(p.span.start).line).collect()
}

#[test]
fn files_have_their_language() {
    let registry = LanguageRegistry::load(None).unwrap();
    for (name, id) in [
        ("hocon/src/main/resources/application.conf", "hocon"),
        ("hocon/src/main/resources/application-dev.conf", "hocon"),
        ("hocon/src/main/resources/parts/storage.conf", "hocon"),
        ("nginx/nginx.conf", "nginx"),
        ("nginx/conf.d/library.conf", "nginx"),
        ("nginx/snippets/proxy.conf", "nginx"),
        ("nginx/broken.conf", "nginx"),
        ("systemd/library.service", "systemd"),
        ("systemd/library-reminders.timer", "systemd"),
        ("systemd/library.service.d/10-limits.conf", "systemd"),
        ("plain/redis.conf", "ini"),
        ("plain/supervisord.conf", "ini"),
    ] {
        let path = fixture(name);
        // As it is, and as Git checks it out on Windows.
        let text = Disk.read(&path).unwrap().replace("\r\n", "\n");
        for text in [text.clone(), text.replace('\n', "\r\n")] {
            assert_eq!(registry.detect(&path, Some(&text)).as_str(), id, "{name}");
        }
    }
}

#[test]
fn problems_are_where_they_are_marked() {
    let of_hocon = |path: &Path| hocon::Layers::load(path, &Disk, &|| false).problems(path);
    let of_nginx = |path: &Path| nginx::Site::load(path, &Disk, &|| false).problems(path);
    let of_systemd = |path: &Path| systemd::Unit::load(path, &Disk).unwrap().problems();
    let resources = "hocon/src/main/resources";
    let files: [(String, Check); 12] = [
        (format!("{resources}/application.conf"), &of_hocon),
        (format!("{resources}/application.prod.conf"), &of_hocon),
        (format!("{resources}/application-dev.conf"), &of_hocon),
        (format!("{resources}/reference.conf"), &of_hocon),
        ("hocon/broken/application.conf".to_owned(), &of_hocon),
        ("nginx/nginx.conf".to_owned(), &of_nginx),
        ("nginx/conf.d/library.conf".to_owned(), &of_nginx),
        ("nginx/broken.conf".to_owned(), &of_nginx),
        ("systemd/library.service".to_owned(), &of_systemd),
        ("systemd/library-reminders.timer".to_owned(), &of_systemd),
        ("systemd/library.service.d/10-limits.conf".to_owned(), &of_systemd),
        ("systemd/broken.service".to_owned(), &of_systemd),
    ];
    for (name, problems) in files {
        let path = fixture(&name);
        let text = Disk.read(&path).unwrap();
        let found = problems(&path);
        assert_eq!(lines(&found, &text), marked(&text), "{name}: {found:#?}");
    }
    let prod = fixture("hocon/src/main/resources/application.prod.conf");
    assert!(of_hocon(&prod).iter().all(|p| p.severity == Severity::Hint));
}

#[test]
fn the_configuration_of_a_docker_project_is_a_part() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/docker-app/nginx.conf");
    let path = dunce::canonicalize(root).unwrap();
    assert_eq!(nginx::Site::load(&path, &Disk, &|| false).problems(&path), []);
}
