//! Compose files: what `docker compose config` refuses, what else goes wrong at the start, and where the names lead.
//! `|` stands for the caret.

use ide_formats::{Context, DiskFiles, File, Format, Project, Severity};
use std::path::Path;

const DOCKERFILE: &str = "ARG BASE=1\nFROM a:$BASE AS deps\nARG VERSION\nFROM deps AS build\nCOPY src /src\n";

/// The files around every example.
fn project() -> (tempfile::TempDir, DiskFiles) {
    let dir = tempfile::tempdir().unwrap();
    let files = [
        ("web/Dockerfile", DOCKERFILE),
        ("web/src/a", ""),
        ("web/dev.Dockerfile", "FROM a:1\n"),
        ("nginx.conf", ""),
        ("shared.yaml", "services:\n  base:\n    image: a\n"),
        ("more.yaml", "services:\n  cache:\n    image: a\nvolumes:\n  shared: {}\n"),
        (".env", "TAG=1\nexport PORT=80\n"),
        (".gitignore", "secrets.env\n"),
        ("extra.env", ""),
    ];
    for (name, text) in files {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let files = DiskFiles { root: dir.path().to_owned() };
    (dir, files)
}

fn with<T>(text: &str, run: impl FnOnce(File<'_>, &Context<'_>) -> T) -> T {
    let (_dir, files) = project();
    let project = Project { files: &files, path: "compose.yaml", contexts: &[] };
    let file = File { format: Format::Yaml, path: Path::new("compose.yaml"), text };
    run(file, &Context { project: Some(project), ..Context::NONE })
}

fn problems(text: &str) -> Vec<(Severity, String, String)> {
    with(text, |file, context| {
        let found = ide_formats::check(file, context).into_iter();
        found.map(|p| (p.severity, text[p.span].to_owned(), p.message)).collect()
    })
}

/// `name`, the services, and whether `docker compose config` refuses the file.
fn cases() -> Vec<(String, String, bool)> {
    let text = include_str!("compose/cases.txt");
    let cases = text.split("=== ").skip(1).map(|c| c.split_once('\n').unwrap());
    cases.map(|(name, text)| (name.to_owned(), text.to_owned(), name.starts_with("refused:"))).collect()
}

#[test]
fn errors_are_what_compose_refuses() {
    let mut wrong = String::new();
    for (name, text, refused) in cases() {
        let found = problems(&text);
        let errors = found.iter().any(|(s, ..)| *s == Severity::Error);
        // Compose itself does not look into the Dockerfile or for the files: the build and the start do.
        let later = name.starts_with("fails later:");
        if errors != (refused || later) || (name.starts_with("ok:") && !found.is_empty()) {
            wrong += &format!("{name}: {found:#?}\n");
        }
    }
    assert_eq!(wrong, "");
}

/// `cargo test -p ide-formats --test compose -- --ignored`
#[test]
#[ignore = "needs the docker CLI with Compose; no daemon"]
fn compose_agrees_on_what_it_refuses() {
    let (dir, _) = project();
    let mut wrong = String::new();
    for (name, text, refused) in cases() {
        std::fs::write(dir.path().join("compose.yaml"), text).unwrap();
        let mut command = std::process::Command::new("docker");
        command.args(["compose", "--profile", "*", "config", "--quiet"]).current_dir(dir.path());
        let output = command.output().unwrap();
        if output.status.success() == refused {
            wrong += &format!("{name}: {}\n", String::from_utf8_lossy(&output.stderr));
        }
    }
    assert_eq!(wrong, "");
}

#[test]
fn weaker_problems() {
    let messages = |text: &str| problems(text).into_iter().map(|(_, at, m)| format!("{at}: {m}")).collect::<Vec<_>>();
    let ports = "services:\n  a:\n    image: x\n    ports: [\"80:80\", \"127.0.0.1:81:81\"]\n  b:\n    image: x\n    ports:\n      - 80:8080\n      - \"127.0.0.2:81:81\"\n      - \"80:80/udp\"\n";
    assert_eq!(messages(ports), ["80:8080: Port 80 of the host is already taken by `a`"]);
    let profiles = "services:\n  a:\n    image: x\n    profiles: [one]\n    ports: [\"80:80\"]\n  b:\n    image: x\n    profiles: [two]\n    ports: [\"80:80\"]\n";
    assert_eq!(messages(profiles), Vec::<String>::new());
    let volumes =
        "services:\n  a:\n    image: x\n    volumes: [./nginx.conf:/a, ./ngnx.conf:/b, ./data:/c, /etc:/d, ~/x:/e]\n";
    assert_eq!(
        messages(volumes),
        [
            "./ngnx.conf: There is no `./ngnx.conf`: Docker makes an empty folder with this name",
            "./data: There is no `./data` yet: Docker makes an empty folder",
        ]
    );
    let args = "services:\n  a:\n    build:\n      context: web\n      args:\n        VERSON: 1\n        BASE: 2\n        HTTP_PROXY: x\n";
    assert_eq!(messages(args), ["VERSON: `web/Dockerfile` has no `ARG VERSON`. Did you mean `VERSION`?"]);
    let vars = "services:\n  a:\n    image: x:${TAG}\n    command: echo $NOPE ${NO:-x} $$HOME\n";
    assert_eq!(messages(vars), ["NOPE: `.env` does not set `NOPE`: without it in the shell the value is empty"]);
}

fn definition(marked: &str) -> String {
    let (at, text) = (marked.find('|').unwrap(), marked.replace('|', ""));
    with(&text, |file, context| {
        let Some(target) = ide_formats::definition(file, at, context).into_iter().next() else { return String::new() };
        let (path, there) = target.file.unwrap();
        let line = there[..target.span.start].matches('\n').count() + 1;
        format!("{}:{line}:{}", path.display(), &there[target.span])
    })
}

#[test]
fn names_lead_to_other_files() {
    let web = |inside: &str| format!("services:\n  a:\n    build:\n      context: ./web\n{inside}");
    assert_eq!(definition(&web("      target: bui|ld\n")), "web/Dockerfile:4:build");
    assert_eq!(definition(&web("      args:\n        VERS|ION: 1\n")), "web/Dockerfile:3:VERSION");
    assert_eq!(definition(&web("      args: [\"BA|SE=2\"]\n")), "web/Dockerfile:1:BASE");
    assert_eq!(definition(&web("      dockerfile: dev.D|ockerfile\n")), "web/dev.Dockerfile:1:");
    assert_eq!(definition("services:\n  a:\n    build: w|eb\n"), "web/Dockerfile:1:");
    assert_eq!(definition("services:\n  a:\n    image: \"x:${TA|G}\"\n"), ".env:1:TAG");
    assert_eq!(definition("services:\n  a:\n    image: x\n    env_file: [extra|.env]\n"), "extra.env:1:");
    assert_eq!(definition("services:\n  a:\n    image: x\n    volumes: [\"./ngi|nx.conf:/x\"]\n"), "nginx.conf:1:");
    let extends = "services:\n  a:\n    extends:\n      file: shared.yaml\n      service: ba|se\n";
    assert_eq!(definition(extends), "shared.yaml:2:base");
    assert_eq!(definition("include: [mo|re.yaml]\nservices: {}\n"), "more.yaml:1:");
}

fn labels(marked: &str) -> Vec<String> {
    let (at, text) = (marked.find('|').unwrap(), marked.replace('|', ""));
    with(&text, |file, context| ide_formats::complete(file, at, context).into_iter().map(|i| i.label).collect())
}

#[test]
fn completion() {
    let web = |inside: &str| format!("services:\n  a:\n    build:\n      context: web\n{inside}");
    assert_eq!(labels(&web("      target: b|\n")), ["deps", "build"]);
    assert_eq!(labels(&web("      dockerfile: d|\n")), ["src", "Dockerfile", "dev.Dockerfile"]);
    assert_eq!(labels(&web("      args:\n        - B|\n")), ["BASE", "VERSION"]);
    assert_eq!(labels("services:\n  a:\n    image: x:${|\n"), ["TAG", "PORT"]);
    assert_eq!(labels("services:\n  a:\n    build: ./we|\n")[0], "web");
    let extends = "services:\n  a:\n    extends:\n      file: shared.yaml\n      service: b|\n";
    assert_eq!(labels(extends), ["base"]);
}

#[test]
fn a_variable_shows_its_value() {
    let text = "services:\n  a:\n    image: x:$PORT\n";
    let shown = with(text, |file, context| ide_formats::hover(file, text.find("PORT").unwrap(), context)).unwrap().1;
    assert_eq!(shown, "```dotenv\nPORT=80\n```\n\n`.env`");
}

#[test]
fn a_dockerfile_learns_its_context() {
    let text =
        "services:\n  a:\n    build:\n      context: .\n      dockerfile: web/Dockerfile\n  b:\n    build: web\n";
    assert_eq!(ide_formats::compose::contexts(text, "compose.yaml", "web/Dockerfile"), [".", "web"]);
}

#[test]
fn a_file_merged_with_another_leaves_names_to_it() {
    let (dir, files) = project();
    std::fs::write(dir.path().join("compose.yaml"), "services:\n  db:\n    image: a\n").unwrap();
    let text = "services:\n  web:\n    depends_on: [db]\n";
    let project = Project { files: &files, path: "compose.override.yaml", contexts: &[] };
    let file = File { format: Format::Yaml, path: Path::new("compose.override.yaml"), text };
    let found = ide_formats::check(file, &Context { project: Some(project), ..Context::NONE });
    assert_eq!(found, []);
}

#[test]
fn unfinished_text_does_not_panic() {
    let text = "include: [é, {path: [a]}]\nservices:\n  é: &x\n    build: {context: web, target: \"$é\", args: [\"A=é\", B]}\n    \
                volumes: [\"é:/a\", C:\\x:/y, {type: bind, source: ./é}]\n    ports: [\"1:2\", 3, {published: 1}]\n    \
                command: echo ${é $1 $( ${A\n    depends_on: [é, b]\n  b:\n    <<: *x\n    links: [é:a]\n    extends: b\n";
    for end in (0..=text.len()).filter(|i| text.is_char_boundary(*i)) {
        with(&text[..end], |file, context| {
            for p in ide_formats::check(file, context) {
                assert!(text.get(p.span.clone()).is_some(), "{p:?}");
            }
            ide_formats::complete(file, end, context);
            ide_formats::hover(file, end, context);
            ide_formats::definition(file, end / 2, context);
        });
    }
}

/// Of two stages with one name Compose builds the last; a `build` that services share is changed once.
#[test]
fn only_the_stage_that_compose_builds_takes_its_targets_along() {
    let (dir, files) = project();
    let compose = "services:\n  a:\n    build: &b\n      context: .\n      target: Build\n  b:\n    build: *b\n";
    std::fs::write(dir.path().join("compose.yaml"), compose).unwrap();
    let text = "FROM a:1 AS build\nFROM b:1 AS build\n";
    let path = dir.path().join("Dockerfile");
    let found = || vec![dir.path().join("compose.yaml")];
    let project = Project { files: &files, path: "Dockerfile", contexts: &[] };
    let context = Context { project: Some(project), files: &|_| found(), ..Context::NONE };
    let file = File { format: Format::Dockerfile, path: &path, text };
    let renamed = |offset: usize, name: &str| {
        let changes = ide_formats::renamed(file, offset, name, &context).into_iter();
        changes.map(|c| (c.target.file.is_some(), c.target.span)).collect::<Vec<_>>()
    };
    let target = compose.find("Build").unwrap();
    assert_eq!(renamed(13, "first"), [(false, 12..17)]);
    assert_eq!(renamed(31, "last"), [(false, 30..35), (true, target..target + 5)]);
    assert_eq!(renamed(31, "not one"), []);
}
