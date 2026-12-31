//! Completion, descriptions, navigation and the build context of Dockerfiles. `¦` marks the caret.

use ide_docker::dockerfile::{DiskFiles, Dockerfile, Project, Severity};
use std::path::Path;

fn caret(text: &str) -> (String, usize) {
    let at = text.find('¦').expect("a caret");
    (text.replace('¦', ""), at)
}

/// The labels offered at the caret.
fn labels(text: &str) -> Vec<String> {
    let (text, at) = caret(text);
    let found = Dockerfile::new(&text).complete(at, None).unwrap_or_default();
    found.items.into_iter().map(|i| i.label).collect()
}

/// The text after the item called `label` is chosen.
fn choose(text: &str, label: &str, project: Option<&Project>) -> String {
    let (mut text, at) = caret(text);
    let found = Dockerfile::new(&text).complete(at, project).expect("a completion");
    let item = found.items.iter().find(|i| i.label == label).unwrap_or_else(|| panic!("{label} in {:?}", found.items));
    text.replace_range(found.at, &item.insert);
    text
}

fn definition(text: &str) -> Option<String> {
    let (text, at) = caret(text);
    let (_, targets) = Dockerfile::new(&text).definition(at, None)?;
    let start = targets[0].at.start;
    Some(format!("{}:{}", text[..start].matches('\n').count() + 1, &text[targets[0].at.clone()]))
}

fn describe(text: &str) -> String {
    let (text, at) = caret(text);
    Dockerfile::new(&text).describe(at).map(|(_, text)| text).unwrap_or_default()
}

fn occurrences(text: &str) -> usize {
    let (text, at) = caret(text);
    Dockerfile::new(&text).occurrences(at).map_or(0, |(_, places)| places.len())
}

#[test]
fn instructions_complete_where_they_can_stand() {
    assert_eq!(labels("¦"), ["FROM", "ARG"]);
    assert_eq!(labels("ARG A\n¦\n"), ["FROM", "ARG"]);
    let inside = labels("FROM alpine\n¦\n");
    assert!(inside.contains(&"RUN".into()) && !inside.contains(&"MAINTAINER".into()));
    assert_eq!(choose("FROM alpine\nCO¦", "COPY", None), "FROM alpine\nCOPY ");
    assert_eq!(choose("from alpine\nco¦ a /b", "copy", None), "from alpine\ncopy a /b");
    let trigger = labels("FROM alpine\nONBUILD ¦");
    assert!(trigger.contains(&"COPY".into()));
    let trigger = labels("FROM alpine\nONBUILD CO¦");
    assert!(trigger.contains(&"COPY".into()) && !trigger.contains(&"FROM".into()));
    assert!(labels("FROM alpine\nRUN apk add \\\n  ¦").is_empty());
    assert!(labels("FROM alpine\n# note ¦").is_empty());
}

#[test]
fn directives_complete_at_the_top() {
    assert_eq!(labels("# s¦\nFROM a"), ["syntax", "escape", "check"]);
    assert_eq!(choose("# syntax=¦\nFROM a", "docker/dockerfile:1", None), "# syntax=docker/dockerfile:1\nFROM a");
    assert!(labels("FROM a\n# s¦").is_empty());
}

#[test]
fn flags_and_their_values() {
    let copy = labels("FROM a AS b\nFROM c\nCOPY --¦");
    assert_eq!(copy, ["--from", "--chown", "--chmod", "--link", "--parents", "--exclude"]);
    assert!(!labels("FROM a\nCOPY --chown=1 --¦").contains(&"--chown".into()));
    assert_eq!(
        choose("FROM a AS b\nFROM c\nCOPY --fr¦ /x /y", "--from", None),
        "FROM a AS b\nFROM c\nCOPY --from= /x /y"
    );
    assert_eq!(labels("FROM a AS b\nFROM c\nFROM d AS e\nCOPY --from=¦ /x /y"), ["1", "b"]);
    assert_eq!(
        choose("FROM a AS build\nFROM c\nCOPY --from=b¦ /x /y", "build", None),
        "FROM a AS build\nFROM c\nCOPY --from=build /x /y"
    );
    assert_eq!(labels("FROM a\nRUN --network=¦"), ["default", "none", "host"]);
    assert!(labels("FROM a\nRUN echo --¦").is_empty());
}

#[test]
fn mounts() {
    assert_eq!(labels("FROM a\nRUN --mount=type=¦"), ["bind", "cache", "secret", "ssh", "tmpfs"]);
    let keys = labels("FROM a\nRUN --mount=type=cache,target=/x,¦ true");
    assert!(keys.contains(&"sharing".into()) && !keys.contains(&"target".into()) && !keys.contains(&"env".into()));
    assert_eq!(
        choose("FROM a\nRUN --mount=type=cache,ta¦ true", "target", None),
        "FROM a\nRUN --mount=type=cache,target= true"
    );
    assert_eq!(labels("FROM a\nRUN --mount=type=cache,sharing=¦,target=/x true"), ["shared", "private", "locked"]);
    assert_eq!(labels("FROM a AS b\nFROM c\nRUN --mount=from=¦"), ["b"]);
}

#[test]
fn variables_complete_by_scope() {
    let text = "ARG G=1\nFROM a AS base\nENV E=2\nFROM base AS next\nARG A=3\nRUN echo $¦\nENV LATER=1";
    assert_eq!(labels(text), ["A", "E"]);
    assert!(labels("ARG G=1\nFROM a:$¦").starts_with(&["G".into(), "BUILDPLATFORM".into()]));
    assert_eq!(choose("ARG TAG=1\nFROM a:${T¦", "TAG", None), "ARG TAG=1\nFROM a:${TAG}");
    assert_eq!(choose("ARG TAG=1\nFROM a:${T¦}", "TAG", None), "ARG TAG=1\nFROM a:${TAG}");
    let args = labels("ARG G=1\nFROM a\nARG ¦");
    assert!(args.starts_with(&["G".into()]) && args.contains(&"TARGETARCH".into()));
    assert_eq!(labels("FROM a\nARG X=1\nRUN <<EOF\necho $¦\nEOF\n"), ["X"]);
}

#[test]
fn other_arguments() {
    assert_eq!(labels("FROM a AS b\nFROM ¦"), ["b", "scratch"]);
    assert_eq!(labels("FROM a ¦"), ["AS"]);
    assert_eq!(labels("FROM a\nHEALTHCHECK --retries=3 ¦"), ["CMD", "NONE"]);
    assert_eq!(labels("FROM a\nEXPOSE 80/¦"), ["tcp", "udp", "sctp"]);
}

#[test]
fn definitions() {
    let stages = |line: &str| format!("FROM a AS Build\nFROM b\n{line}\n");
    assert_eq!(definition(&stages("COPY --from=bu¦ild /a /b")).as_deref(), Some("1:Build"));
    assert_eq!(definition(&stages("COPY --from=¦0 /a /b")).as_deref(), Some("1:Build"));
    assert_eq!(definition(&stages("RUN --mount=type=bind,from=build¦,target=/x true")).as_deref(), Some("1:Build"));
    assert_eq!(definition("FROM a AS b\nFROM ¦b").as_deref(), Some("1:b"));
    assert_eq!(definition(&stages("COPY --from=ngi¦nx /a /b")), None);
    let text = "ARG V=1\nFROM a:$V\nARG V\nENV W=$V\nRUN echo ${¦W} $V";
    assert_eq!(definition(text).as_deref(), Some("4:W"));
    assert_eq!(definition("ARG V=1\nFROM a:$¦V").as_deref(), Some("1:V"));
    assert_eq!(definition("ARG V=1\nFROM a\nARG ¦V").as_deref(), Some("1:V"));
    assert_eq!(definition("FROM a AS b\nENV X=1\nFROM b\nRUN \\\n  # note\n  echo $X¦").as_deref(), Some("2:X"));
    assert_eq!(definition("FROM a AS b\nENV X=1\nFROM c\nRUN echo $X¦"), None);
    assert_eq!(definition("FROM a\nENV X=1\nRUN <<EOF\necho $X¦\nEOF").as_deref(), Some("2:X"));
}

#[test]
fn all_places_of_a_name() {
    assert_eq!(occurrences("FROM a AS b¦\nFROM b\nCOPY --from=b /x /x\nCOPY --from=0 /x /x"), 3);
    let text = "ARG V=1\nFROM a:$V\nARG V\nENV V=${V}\nRUN echo $¦V\nFROM b\nARG V=2\nRUN echo $V";
    // One `--build-arg V` sets the `ARG`s of both stages.
    assert_eq!(occurrences(text), 8);
    assert_eq!(occurrences("FROM a\nRUN echo $HO¦ME"), 0);
}

#[test]
fn descriptions() {
    assert!(describe("FROM a\nCO¦PY a b").contains("build context"));
    assert!(describe("FROM a\nCOPY --li¦nk a b").starts_with("**--link**"));
    assert!(describe("FROM a\nRUN --mount=type=ca¦che,target=/x true").contains("kept between builds"));
    assert_eq!(
        describe("# Version to build\nARG V=1\nARG IMAGE=node:$V\nFROM $IM¦AGE"),
        "```dockerfile\nARG IMAGE=node:$V\n```\n\nValue: `node:1`"
    );
    assert!(describe("# The version\nARG V=1\nFROM a:$¦V").ends_with("The version"));
    assert!(describe("# Compiles it\nFROM a AS b\nFROM ¦b").contains("FROM a AS b\n```\n\nCompiles it"));
    assert!(describe("FROM --platform=$BUILD¦PLATFORM a").contains("machine that builds"));
}

fn write(root: &Path, files: &[(&str, &str)]) {
    for (name, text) in files {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

fn problems(root: &Path, path: &str, contexts: &[String]) -> Vec<String> {
    let files = DiskFiles { root: root.to_owned() };
    let text = std::fs::read_to_string(root.join(path)).unwrap();
    let found = Dockerfile::new(&text).problems(Some(&Project { files: &files, path, contexts }));
    let line = |at: usize| text[..at].matches('\n').count() + 1;
    found.iter().filter(|p| p.severity > Severity::Weak).map(|p| format!("{} {}", line(p.at.start), p.code)).collect()
}

#[test]
fn sources_are_looked_up_in_the_context() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        &[
            ("src/main.rs", ""),
            ("a.txt", ""),
            (".gitignore", "/target\n"),
            (
                "Dockerfile",
                "FROM alpine\nCOPY . .\nCOPY src/ a.txt /x/\nCOPY nope /x\nCOPY *.txt src/*.rs /x/\nCOPY target/app /x\n\
             COPY ../a.txt /x\nCOPY --from=0 /etc/passwd /x\nADD https://example.com/x /x\nARG F=q\nCOPY $F /x\n\
             COPY <<EOF /x\nnope\nEOF\nCOPY [\"a.txt\", \"gone.txt\", \"/x/\"]\nCOPY /src/main.rs /x\n",
            ),
        ],
    );
    assert_eq!(
        problems(root, "Dockerfile", &[]),
        ["4 missing-source", "7 outside-context", "8 later-stage", "15 missing-source"]
    );
}

#[test]
fn the_context_can_be_a_folder_above() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let text = "FROM alpine\nCOPY app/main.py app/gone.py /x/\nCOPY run.sh /x\n";
    write(root, &[("app/main.py", ""), ("docker/run.sh", ""), ("docker/Dockerfile", text)]);
    // `run.sh` is in another folder the build may run in, so nothing certain can be said about it.
    assert_eq!(problems(root, "docker/Dockerfile", &[]), ["2 missing-source"]);
    assert_eq!(problems(root, "docker/Dockerfile", &[".".into()]), ["2 missing-source", "3 missing-source"]);
    assert_eq!(problems(root, "docker/Dockerfile", &["docker".into()]), ["2 missing-source", "2 missing-source"]);
}

#[test]
fn ignored_sources_name_the_rule() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let text = "FROM alpine\nCOPY . /x\nCOPY dist /x\nCOPY docs/a.md /x\nCOPY docs/b.md /x\nCOPY *.log /x\n";
    write(
        root,
        &[
            ("dist/a", ""),
            ("docs/a.md", ""),
            ("docs/b.md", ""),
            ("x.log", ""),
            ("Dockerfile", text),
            (".dockerignore", "dist\n**/*.md\n!docs/b.md\n*.log\n"),
        ],
    );
    assert_eq!(problems(root, "Dockerfile", &[]), ["3 ignored-source", "4 ignored-source", "6 ignored-source"]);

    let files = DiskFiles { root: root.to_owned() };
    let project = Project { files: &files, path: "Dockerfile", contexts: &[] };
    let found = Dockerfile::new(text).problems(Some(&project));
    assert_eq!(found[1].message, "`docs/a.md` is kept out of the build by `**/*.md` in `.dockerignore`");
    assert_eq!(found[1].cause, Some((".dockerignore".into(), 5..12)));

    // The file named after the Dockerfile replaces the common one.
    write(root, &[("Dockerfile.dockerignore", "x.log\n")]);
    assert_eq!(problems(root, "Dockerfile", &[]), ["6 ignored-source"]);
}

#[test]
fn paths_complete_from_the_context() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, &[("src/main.rs", ""), ("package.json", ""), ("dist/a", ""), (".dockerignore", "dist"), ("a b", "")]);
    let files = DiskFiles { root: root.to_owned() };
    let project = Project { files: &files, path: "Dockerfile", contexts: &[] };
    let labels = |text: &str| -> Vec<String> {
        let (text, at) = caret(text);
        let found = Dockerfile::new(&text).complete(at, Some(&project)).unwrap_or_default();
        found.items.into_iter().map(|i| i.label).collect()
    };
    assert_eq!(labels("FROM a\nCOPY ¦"), ["src", ".dockerignore", "package.json", "dist"]);
    assert_eq!(labels("FROM a\nCOPY package.json src/¦ /x"), ["main.rs"]);
    assert_eq!(labels("FROM a\nCOPY --from=x ¦"), Vec::<String>::new());
    assert!(labels("FROM a\nCOPY [\"¦\"]").contains(&"a b".into()));
    assert_eq!(choose("FROM a\nCOPY pa¦ /x", "package.json", Some(&project)), "FROM a\nCOPY package.json /x");
    assert_eq!(choose("FROM a\nCOPY s¦/main.rs /x", "src", Some(&project)), "FROM a\nCOPY src/main.rs /x");
    assert_eq!(
        choose("FROM a\nRUN --mount=type=bind,source=s¦,target=/x a", "src", Some(&project)),
        "FROM a\nRUN --mount=type=bind,source=src/,target=/x a"
    );

    let (text, at) = caret("FROM a\nCOPY src/ma¦in.rs /x");
    let (_, targets) = Dockerfile::new(&text).definition(at, Some(&project)).unwrap();
    assert_eq!(targets[0].path.as_deref(), Some("src/main.rs"));
}

/// Any prefix of a file and any caret are safe.
#[test]
fn unfinished_text_does_not_panic() {
    let text = "# escape=\\\nARG A=é\nFROM --platform=$B a:${A} AS b\nRUN --mount=type=cache,target=/x <<EOF \\\n # c\n\n é\n\
                $A\nEOF\nCOPY --from=b [\"é\", \"b\"] /x\nENV A=\"é $A\" B='x\nONBUILD COPY a b\nHEALTHCHECK --interval=1s CMD x";
    for end in (0..=text.len()).filter(|i| text.is_char_boundary(*i)) {
        let file = Dockerfile::new(&text[..end]);
        file.problems(None);
        for at in (0..=end).filter(|i| text.is_char_boundary(*i)).skip(end.saturating_sub(12)) {
            file.complete(at, None);
            file.describe(at);
            file.definition(at, None);
            file.occurrences(at);
        }
    }
    let file = Dockerfile::new(text);
    for at in (0..=text.len()).filter(|i| text.is_char_boundary(*i)) {
        file.complete(at, None);
        file.describe(at);
        file.occurrences(at);
    }
}

/// No step takes the square of the file's size, and nesting does not run out of stack.
#[test]
fn big_files_stay_fast() {
    let started = std::time::Instant::now();
    let nested = format!("FROM a\nENV A={}", "${A:-".repeat(20_000));
    let same = format!("FROM a\n{}", "ENV A=$A\nRUN echo $A\n".repeat(3_000));
    let long = format!("ARG A\nFROM a\nRUN x{}", " \\\n  y $A".repeat(10_000));
    for text in [nested, same, long] {
        let file = Dockerfile::new(&text);
        file.problems(None);
        file.names();
        file.occurrences(text.len() - 1);
    }
    assert!(started.elapsed().as_secs() < 10, "{:?}", started.elapsed());
}
