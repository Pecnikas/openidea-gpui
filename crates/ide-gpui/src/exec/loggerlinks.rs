//! Classes a JVM logger printed in the Run and Debug consoles, `com.acme.OrderService` or shortened as Logback and Log4j
//! do, `c.a.OrderService`. They become links only once the pointer is on their line and the project turned out to have
//! them: looking names up while output streams in would slow a busy console down. A class opens at the line the layout
//! printed, else at the statement that logged the line.

use crate::backend::Backend;
use crate::exec::links::Link;
use crate::shell::workspace::Workspace;
use gpui_kit::{AnyWindowHandle, App, Task, WeakEntity};
use ide_core::{IdeResult, Pos, RequestId};
use ide_host::{Host, ops};
use ide_lsp::types::WorkspaceSymbol;
use parking_lot::Mutex;
use regex::Regex;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

/// A lower-case package, in full or shortened, and a class.
static CLASS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[^\p{L}\p{M}\p{N}_$./\\-])((?:[\p{Ll}_][\p{L}\p{M}\p{N}_$]*\.)+\p{Lu}[\p{L}\p{M}\p{N}_$]*)")
        .expect("a valid pattern")
});
pub(crate) static LEVEL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(?:TRACE|DEBUG|INFO|WARN|WARNING|ERROR|FATAL)\b").expect("a valid pattern"));
static FRAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*at\s").expect("a valid pattern"));
static PACKAGE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^\s*package\s+([\w.`]+)").expect("a valid pattern"));
static COMMENTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)/\*.*?\*/|//[^\n]*").expect("a valid pattern"));

/// The classes a log line names where `links`, its other links, leave room; not looked up yet.
pub fn find(text: &str, links: &[Link]) -> Vec<Link> {
    // A stack frame links its file already.
    if text.len() > crate::exec::links::MAX_LINE || !LEVEL.is_match(text) || FRAME.is_match(text) {
        return Vec::new();
    }
    let chars = |to: usize| text[..to].chars().count();
    let mut found = Vec::new();
    // The character before a name may end the name before it, so a match does not consume what follows.
    let mut from = 0;
    while let Some(m) = CLASS.captures_at(text, from).and_then(|c| c.get(1)) {
        from = m.end();
        let (start, end) = (chars(m.start()), chars(m.end()));
        if links.iter().all(|l| end <= l.range().0 || l.range().1 <= start) {
            found.push(Link::Class { start, end, name: m.as_str().to_owned(), logged: text[m.end()..].to_owned() });
        }
    }
    found
}

/// The files that can declare the class `name`. Each segment of its package is a prefix, but a package written in full
/// is only itself.
async fn files(host: &Host, window: &str, name: &str) -> IdeResult<Vec<(PathBuf, String)>> {
    let outer = name.split('$').next().unwrap_or(name);
    let Some((package, class)) = outer.rsplit_once('.') else { return Ok(Vec::new()) };
    let (mut exact, mut shortened) = (Vec::new(), Vec::new());
    for ext in ["java", "kt", "scala", "groovy"] {
        for path in ops::nav::find_files_named(host, window, format!("{class}.{ext}")).await? {
            let Ok(text) = ops::fs::fs_read_text(host, window, path.0.clone()).await else { continue };
            let declared = declared_package(&text);
            if declared == package {
                exact.push((path.0, text));
            } else if shortens(package, &declared) {
                shortened.push((path.0, text));
            }
        }
    }
    Ok(if exact.is_empty() { shortened } else { exact })
}

fn declared_package(text: &str) -> String {
    // Comments first: a commented-out `package` line is not the file's package.
    let head = &text[..text.floor_char_boundary(20_000)];
    let code = COMMENTS.replace_all(head, "");
    PACKAGE.captures(&code).map(|m| m[1].replace('`', "")).unwrap_or_default()
}

fn shortens(short: &str, full: &str) -> bool {
    short.split('.').count() == full.split('.').count()
        && short.split('.').zip(full.split('.')).all(|(s, f)| f.starts_with(s))
}

/// The line that declares the class, the innermost named one of `Outer$Inner`; the first line when it isn't found.
fn class_line(text: &str, name: &str) -> u32 {
    let class = name.rsplit('.').next().unwrap_or(name);
    let declared =
        class.split('$').rev().filter(|n| n.starts_with(|c: char| c.is_alphabetic() || c == '_')).find_map(|name| {
            let name = regex::escape(name);
            let declaration = format!(
                r"(?m)^[^/*\n]*\b(?:class|interface|object|enum|record|trait)\s+{name}(?:[^\p{{L}}\p{{N}}_]|$)"
            );
            Some(Regex::new(&declaration).ok()?.find(text)?.start())
        });
    declared.map_or(0, |at| text[..at].matches('\n').count() as u32)
}

/// How long an answer of the language server is good: a log names the same few classes on every line, and hovering must
/// not ask each time.
const LIBRARY_CLASS_TTL: Duration = Duration::from_secs(60);
/// By window, as the folders of two machines may have one path, then by the project's folder and the class.
type LibraryClasses = HashMap<(String, PathBuf, String), (Instant, Vec<WorkspaceSymbol>)>;
static LIBRARY_CLASSES: LazyLock<Mutex<LibraryClasses>> = LazyLock::new(Default::default);

/// The library classes `name` can be, by the rule of [`files`].
async fn library_classes(host: &Host, window: &str, name: &str) -> IdeResult<Vec<WorkspaceSymbol>> {
    let outer = name.split('$').next().unwrap_or(name);
    let Some((package, class)) = outer.rsplit_once('.') else { return Ok(Vec::new()) };
    host.require_trust(window)?;
    let key = (window.to_owned(), host.project_root(window)?, outer.to_owned());
    {
        let mut cache = LIBRARY_CLASSES.lock();
        cache.retain(|_, (asked, _)| asked.elapsed() < LIBRARY_CLASS_TTL);
        if let Some((_, found)) = cache.get(&key) {
            return Ok(found.clone());
        }
    }
    let symbols = ops::lsp::lsp_workspace_symbols(host, window, RequestId::next(), class.to_owned()).await?;
    let found = declared_in(symbols, package, class);
    LIBRARY_CLASSES.lock().insert(key, (Instant::now(), found.clone()));
    Ok(found)
}

fn declared_in(symbols: Vec<WorkspaceSymbol>, package: &str, class: &str) -> Vec<WorkspaceSymbol> {
    use ide_core::SymbolKind::{Class, Enum, Interface, Struct};
    let types = symbols.into_iter().filter(|s| s.name == class && matches!(s.kind, Class | Enum | Interface | Struct));
    let (exact, others): (Vec<_>, Vec<_>) = types.partition(|s| s.container.as_deref().unwrap_or_default() == package);
    if !exact.is_empty() {
        return exact;
    }
    others.into_iter().filter(|s| s.container.as_deref().is_some_and(|c| shortens(package, c))).collect()
}

/// A place a logger's class leads to; `label` is the statement when it is one.
struct Place {
    path: PathBuf,
    line: u32,
    label: Option<String>,
}

/// The printed line, else the statements that can have logged the line, else the class.
fn places_in(path: PathBuf, text: &str, name: &str, logged: &str) -> Vec<Place> {
    if let Some(line) = printed_line(logged) {
        return vec![Place { path, line, label: None }];
    }
    let calls = crate::exec::logcalls::lines(text, logged);
    if calls.is_empty() {
        return vec![Place { path, line: class_line(text, name), label: None }];
    }
    let lines: Vec<&str> = text.lines().collect();
    let statement = |line: u32| lines.get(line as usize).map(|l| l.trim().to_owned()).unwrap_or_default();
    calls.into_iter().map(|line| Place { path: path.clone(), line, label: Some(statement(line)) }).collect()
}

/// The 0-based line a layout prints after the class: `Foo:42`, `Foo.save:42`, `Foo.save - [save,42]`.
fn printed_line(logged: &str) -> Option<u32> {
    static LINE: LazyLock<fancy_regex::Regex> = LazyLock::new(|| {
        const NAME: &str = r"[\p{L}_$<][\p{L}\p{M}\p{N}_$>]*";
        fancy_regex::Regex::new(&format!(r"^(?:\.{NAME})?(?::(\d+)(?![\d:.])|\s*(?:-\s*)?\[{NAME}[,:]\s?(\d+)\])"))
            .expect("a valid pattern")
    });
    let found = LINE.captures(logged).ok()??;
    let line: u32 = found.get(1).or(found.get(2))?.as_str().parse().ok()?;
    Some(line.saturating_sub(1))
}

/// Those of `classes` that the project or its libraries have.
pub fn known(classes: Vec<Link>, backend: &Backend, cx: &App) -> Task<Vec<Link>> {
    let found = backend.call(cx, move |host, w| async move {
        // The answer holds as long as the pointer stays on the line: one of a half-built index would miss classes.
        while ops::nav::index_status(&host, &w)?.indexing {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let mut known = Vec::new();
        for link in classes {
            if let Link::Class { name, .. } = &link
                && (!files(&host, &w, name).await?.is_empty()
                    || library_classes(&host, &w, name).await.is_ok_and(|found| !found.is_empty()))
            {
                known.push(link);
            }
        }
        Ok(known)
    });
    cx.background_executor().spawn(async move { found.await.unwrap_or_default() })
}

/// Goes to where the class `name` logged the line, or to the class; asks which when there are several. `logged` is what
/// the line prints after the class.
pub fn open(
    (name, logged): (String, String),
    focus: bool,
    workspace: &WeakEntity<Workspace>,
    window: Option<AnyWindowHandle>,
    backend: &Backend,
    cx: &mut App,
) {
    let found = backend.call(cx, move |host, w| async move {
        let files = files(&host, &w, &name).await?;
        let mut places: Vec<_> =
            files.into_iter().flat_map(|(path, text)| places_in(path, &text, &name, &logged)).collect();
        // Of several classes a shortened name can mean, one that logs this line is the one.
        if places.iter().any(|p| p.label.is_some()) {
            places.retain(|p| p.label.is_some());
        }
        if places.is_empty() {
            let line = printed_line(&logged);
            let place = |s: WorkspaceSymbol| Place {
                line: line.unwrap_or(s.location.range.start.line),
                path: s.location.path.0,
                label: None,
            };
            places.extend(library_classes(&host, &w, &name).await?.into_iter().map(place));
        }
        Ok(places)
    });
    let workspace = workspace.clone();
    cx.spawn(async move |cx| {
        let Ok(mut places) = found.await else { return };
        cx.update(|cx| {
            if places.len() == 1 {
                let Place { path, line, .. } = places.remove(0);
                return crate::exec::run::show(workspace, window, path, Some(Pos::new(line, 0)), focus, cx);
            }
            let Some(workspace) = workspace.upgrade().filter(|_| !places.is_empty()) else { return };
            let root = workspace.read(cx).project().map(|p| p.root.clone());
            let item = |Place { path, line, label }: Place| {
                let shown = root.as_ref().and_then(|r| path.strip_prefix(r).ok()).unwrap_or(&path);
                let detail = match label {
                    Some(_) => format!("{}:{}", shown.display(), line + 1),
                    None => shown.parent().unwrap_or(shown).display().to_string(),
                };
                let file = || path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                crate::navigate::quick::Item {
                    label: label.unwrap_or_else(file),
                    detail,
                    pos: Some(Pos::new(line, 0)),
                    path,
                    find: None,
                    run: None,
                    pinned: false,
                }
            };
            let items = places.into_iter().map(item).collect();
            let intel = workspace.read(cx).intel().clone();
            intel.update(cx, |i, cx| i.pick_items("Choose Target File", items, cx));
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(text: &str) -> Vec<String> {
        let links = crate::exec::links::find_links(text);
        let chars: Vec<char> = text.chars().collect();
        let found = find(text, &links).into_iter().map(|l| (l.range(), l));
        found
            .map(|((s, e), l)| {
                let Link::Class { name, .. } = l else { panic!("{l:?}") };
                assert_eq!(chars[s..e].iter().collect::<String>(), name, "the range is the name");
                name
            })
            .collect()
    }

    #[test]
    fn a_log_line_names_its_loggers_class() {
        assert_eq!(names("12:00:01.123 [main] INFO  c.a.o.OrderService - saved"), ["c.a.o.OrderService"]);
        assert_eq!(names("10:00 \u{416} WARN com.acme.Outer$Inner: slow"), ["com.acme.Outer$Inner"]);
        assert_eq!(names("ERROR a.One b.Two"), ["a.One", "b.Two"]);
        assert!(names("c.a.o.OrderService - saved").is_empty(), "no level, no log line");
        assert!(names("INFO OrderService saved").is_empty(), "no package");
        assert!(names("INFO /srv/com.acme.OrderService started").is_empty(), "part of a path");
        assert!(names("\tat com.acme.Error.info(Error.java:4)").is_empty(), "a frame links its file");
    }

    #[test]
    fn a_layout_prints_the_line_after_the_class() {
        for (text, line) in [
            ("INFO com.acme.OrderService:42 - saved", Some(41)),
            ("10:00:00 INFO c.a.OrderService.save:42 - saved", Some(41)),
            ("10:00:00.123 [main] DEBUG c.a.M.selectOrders - [debug,143] - ==> Preparing", Some(142)),
            ("INFO com.acme.OrderService [save:7] saved", Some(6)),
            ("INFO com.acme.Shop:42 - saved", Some(41)),
            ("INFO com.acme.OrderService : took 42 ms", None),
            ("INFO com.acme.OrderService - [main] 42", None),
            ("INFO com.acme.OrderService:10:42:07 started", None),
        ] {
            let found = find(text, &crate::exec::links::find_links(text));
            let [Link::Class { logged, .. }] = found.as_slice() else { panic!("{text}: {found:?}") };
            assert_eq!(printed_line(logged), line, "{text}");
        }
    }

    #[test]
    fn the_statement_that_logged_the_line_comes_before_the_class() {
        let text = "package a;\nclass Shop {\n  void f() {\n    log.info(\"Saved {}\", 1);\n    log.info(\"Done\");\n    log.warn(\"Done\");\n  }\n}\n";
        let places = |logged: &str| {
            let found = places_in("/p/Shop.java".into(), text, "a.Shop", logged);
            found.into_iter().map(|p| (p.line, p.label)).collect::<Vec<_>>()
        };
        assert_eq!(places(" - Saved 7"), [(3, Some("log.info(\"Saved {}\", 1);".to_owned()))]);
        assert_eq!(places(" - Done").iter().map(|p| p.0).collect::<Vec<_>>(), [4, 5]);
        assert_eq!(places(" - elsewhere"), [(1, None)]);
        assert_eq!(places(":5 - Saved 7"), [(4, None)]);
    }

    #[test]
    fn a_library_class_is_in_the_package_the_logger_printed() {
        let symbol = |container: &str, kind| WorkspaceSymbol {
            name: "Converter".into(),
            kind,
            container: Some(container.into()),
            location: ide_core::Location {
                path: PathBuf::from("jdt://contents/x.jar/Converter.class").into(),
                range: Default::default(),
                uri: None,
            },
        };
        use ide_core::SymbolKind::{Class, Method};
        let symbols =
            [symbol("com.ulises.jasypt", Class), symbol("org.other", Class), symbol("com.ulises.json", Method)];
        let found = |package: &str| {
            declared_in(symbols.to_vec(), package, "Converter")
                .into_iter()
                .map(|s| s.container.unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(found("c.u.j"), ["com.ulises.jasypt"]);
        assert_eq!(found("org.other"), ["org.other"]);
        assert!(found("a.b").is_empty());
    }

    #[test]
    fn a_package_is_shortened_segment_by_segment() {
        assert!(shortens("c.a.orders", "com.acme.orders"));
        assert!(!shortens("c.a", "com.acme.orders"));
        assert!(!shortens("o.a.orders", "com.acme.orders"));
        assert_eq!(declared_package("// package a.b\n/* package c; */\npackage com.`in`.x;\n"), "com.in.x");
    }

    #[test]
    fn the_innermost_named_class_is_shown() {
        let text =
            "package a;\n// class Inner\nclass Outer {\n  static final class Inner {}\n  class InnerMost {}\n}\n";
        assert_eq!(class_line(text, "a.Outer"), 2);
        assert_eq!(class_line(text, "a.Outer$Inner"), 3);
        assert_eq!(class_line(text, "a.Outer$1"), 2, "an anonymous class is in the class around it");
        assert_eq!(class_line(text, "a.Missing"), 0);
    }
}
