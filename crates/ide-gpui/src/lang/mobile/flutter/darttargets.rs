//! Dart's tests and programs for the gutter's run icons, and the configurations they start: `dart test`, `flutter test`,
//! integration tests on a device, and Patrol.

use crate::exec::targets::{Kind, Target, indent_of};
use ide_run::RunConfig;
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// The configurations of this module.
pub const KIND: &str = "dart-test";

/// What runs a test file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Runner {
    Dart,
    Flutter,
    /// `integration_test/`: on a device, built like the app.
    Integration,
    Patrol,
}

/// The string literal at the start of `text`, adjacent ones joined, as a name: its parts known only at run time are
/// `None`.
fn title(text: &str) -> Option<Vec<Option<String>>> {
    let mut parts: Vec<Option<String>> = Vec::new();
    let mut rest = text.trim_start();
    loop {
        let raw = rest.starts_with("r'") || rest.starts_with("r\"");
        let own = if raw { &rest[1..] } else { rest };
        let Some(quote) = own.chars().next().filter(|c| matches!(c, '\'' | '"')) else { break };
        let triple = quote.to_string().repeat(3);
        let (open, close) = if own.starts_with(&triple) { (3, triple) } else { (1, quote.to_string()) };
        let body = &own[open..];
        let (mut text, mut at) = (String::new(), 0);
        loop {
            let tail = &body[at..];
            if tail.starts_with(&close) {
                break;
            }
            let c = tail.chars().next().filter(|c| *c != '\n' || open == 3)?;
            at += c.len_utf8();
            match c {
                '\\' if !raw => {
                    let next = body[at..].chars().next()?;
                    at += next.len_utf8();
                    text.push(match next {
                        'n' => '\n',
                        't' => '\t',
                        'r' => '\r',
                        c => c,
                    });
                }
                '$' if !raw => {
                    parts.push(Some(std::mem::take(&mut text)));
                    parts.push(None);
                    let tail = &body[at..];
                    at += if tail.starts_with('{') {
                        let mut depth = 0;
                        tail.char_indices()
                            .find(|(_, c)| {
                                depth += i32::from(*c == '{') - i32::from(*c == '}');
                                depth == 0
                            })?
                            .0
                            + 1
                    } else {
                        tail.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(tail.len())
                    };
                }
                c => text.push(c),
            }
        }
        parts.push(Some(text));
        rest = body[at + close.len()..].trim_start();
    }
    parts.retain(|p| p.as_ref().is_none_or(|t| !t.is_empty()));
    (!parts.is_empty()).then_some(parts)
}

/// How a name is shown, and how it is kept in [`Target::path`]: NUL stands for a part known only at run time.
fn shown(path: &[String]) -> String {
    path.join(" > ").replace('\0', "…")
}

/// `group` and `test` of `package:test`, `testWidgets` of Flutter, `patrolTest`, and what the packages around them add:
/// `blocTest`, `testGoldens`, `goldenTest`, `testWithGame`. `main` stands for the whole file.
pub fn targets(text: &str, rel: &str) -> Vec<Target> {
    static CALL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?m)^([^\S\n]*)(?:await\s+)?(group|test|testWidgets|patrolTest|patrolWidgetTest|patrolSetUp|blocTest|testBloc|testGoldens|goldenTest|testWithGame|testWithFlameGame|testRandom)\b(?:<[^()\n]*>)?\(",
        )
        .expect("a valid pattern")
    });
    static MAIN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?m)^(?:(?:Future<void>|FutureOr<void>|void|Future|dynamic)\s+)?main\s*\(")
            .expect("a valid pattern")
    });
    let test_file = is_test_file(rel);
    let row_of = |at: usize| text[..at].matches('\n').count() as u32;
    let mut out = Vec::new();
    if let Some(main) = MAIN.find(text) {
        let name = rel.rsplit('/').next().unwrap_or(rel).to_owned();
        let kind = if test_file { Kind::Suite } else { Kind::Main };
        if test_file || is_program(rel) {
            out.push(Target { row: row_of(main.start()), kind, name, path: Vec::new() });
        }
    }
    if !test_file {
        return out;
    }
    // The groups around a call: how deep each is, its name, and where the text after its first line starts.
    let mut open: Vec<(usize, String, usize)> = Vec::new();
    for call in CALL.captures_iter(text) {
        let whole = call.get(0).map_or(0..0, |m| m.range());
        let indent = indent_of(&call[1]);
        // A line that is no deeper and begins with a bracket ends a group, also before a loop with tests of its own.
        let ended = |group: usize, from: usize| {
            text.get(from..whole.start).unwrap_or_default().lines().any(|line| {
                let code = line.trim_start();
                code.starts_with(['}', ')']) && indent_of(&line[..line.len() - code.len()]) <= group
            })
        };
        while open.last().is_some_and(|(at, _, from)| *at >= indent || ended(*at, *from)) {
            open.pop();
        }
        let after = skip_comments(&text[whole.end..]);
        // `goldenTest` may name its test by an argument.
        let Some(parts) = title(after.strip_prefix("description:").unwrap_or(after)) else { continue };
        let name: String = parts.into_iter().map(|p| p.unwrap_or_else(|| "\0".into())).collect();
        let path: Vec<String> = open.iter().map(|(_, n, _)| n.clone()).chain([name.clone()]).collect();
        let suite = &call[2] == "group";
        let kind = if suite { Kind::Suite } else { Kind::Test };
        let start = whole.start + text[whole.clone()].len() - text[whole.clone()].trim_start().len();
        out.push(Target { row: row_of(start), kind, name: shown(&path), path });
        if suite {
            open.push((indent, name, text[whole.end..].find('\n').map_or(text.len(), |i| whole.end + i + 1)));
        }
    }
    out
}

fn skip_comments(mut text: &str) -> &str {
    loop {
        text = text.trim_start();
        let Some(comment) = text.strip_prefix("//") else { return text };
        text = comment.split_once('\n').map_or("", |(_, rest)| rest);
    }
}

pub fn is_test_file(rel: &str) -> bool {
    rel.ends_with("_test.dart")
}

/// `lib/main.dart` and its flavours, and the programs of a package.
fn is_program(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    let folder = rel.rsplit('/').nth(1);
    matches!(folder, Some("bin" | "tool" | "example")) || folder == Some("lib") && name.starts_with("main")
}

/// The package of the file, and its `pubspec.yaml`.
fn package(file: &Path) -> Option<(PathBuf, String)> {
    file.ancestors().skip(1).find_map(|dir| {
        let text = std::fs::read_to_string(dir.join("pubspec.yaml")).ok()?;
        Some((dir.to_path_buf(), text))
    })
}

/// The folder of Patrol's tests: `patrol: test_directory:` of `pubspec.yaml`, else `patrol_test`.
fn patrol_folder(pubspec: &str) -> &str {
    let own =
        pubspec.lines().skip_while(|l| !l.starts_with("patrol:")).skip(1).take_while(|l| l.starts_with([' ', '#']));
    let set = own.into_iter().find_map(|l| l.trim().strip_prefix("test_directory:"));
    set.map_or("patrol_test", |v| v.split(" #").next().unwrap_or(v).trim().trim_matches(['\'', '"', '/']))
}

pub fn runner(inside: &str, pubspec: &str, text: &str) -> Runner {
    let uses_patrol = text.contains("patrolTest(") || text.contains("patrolTest<");
    if inside.starts_with(&format!("{}/", patrol_folder(pubspec)))
        || inside.starts_with("integration_test/") && uses_patrol
    {
        Runner::Patrol
    } else if inside.starts_with("integration_test/") {
        Runner::Integration
    } else if crate::lang::mobile::flutter::is_pubspec(Path::new("pubspec.yaml"), pubspec) {
        Runner::Flutter
    } else {
        Runner::Dart
    }
}

/// The `--name` pattern of a test or a group: the names of its groups and its own, joined by spaces.
pub fn name_pattern(target: &Target) -> String {
    let name = target.path.join(" ");
    let name = crate::testing::testtree::escape_regex(&name).replace('\0', ".*");
    if target.kind == Kind::Suite { format!("^{name} ") } else { format!("^{name}$") }
}

pub fn config(target: &Target, file: &Path, rel: &str, text: Option<&str>) -> Option<RunConfig> {
    let (dir, pubspec) = package(file)?;
    let inside = file.strip_prefix(&dir).ok()?.to_string_lossy().replace('\\', "/");
    let read;
    let text = match text {
        Some(text) => text,
        None => {
            read = std::fs::read_to_string(file).unwrap_or_default();
            &read
        }
    };
    let flutter = crate::lang::mobile::flutter::is_pubspec(Path::new("pubspec.yaml"), &pubspec);
    let words = |words: &[&str]| words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
    if target.kind == Kind::Main {
        let app = flutter && inside.starts_with("lib/");
        let (kind, command, args) = if app {
            ("flutter", "flutter", words(&["run", "-t", &inside]))
        } else {
            ("dart", "dart", words(&["run", &inside]))
        };
        return Some(made(target, rel, &dir, (kind, command, args), target.name.clone(), false));
    }
    let runner = runner(&inside, &pubspec, text);
    let (command, mut args) = match runner {
        Runner::Dart => ("dart", words(&["test", &inside])),
        Runner::Flutter | Runner::Integration => ("flutter", words(&["test", &inside])),
        Runner::Patrol => ("patrol", words(&["test", "--target", &inside])),
    };
    // Patrol builds the tests of a file into the app and runs them all: it takes no name.
    let whole = target.path.is_empty() || runner == Runner::Patrol;
    if !whole {
        args.extend(["--name".into(), name_pattern(target)]);
    }
    let name = if whole { inside.rsplit('/').next().unwrap_or(&inside).to_owned() } else { target.name.clone() };
    Some(made(target, rel, &dir, (KIND, command, args), format!("Test {name}"), true))
}

fn made(
    target: &Target,
    rel: &str,
    dir: &Path,
    (kind, command, args): (&str, &str, Vec<String>),
    name: String,
    is_test: bool,
) -> RunConfig {
    // Patrol drives the app from the outside: there is no program of its own to debug.
    let debug = command != "patrol" && kind != "dart";
    RunConfig {
        id: format!("gutter:{rel}:{}", target.name),
        name,
        kind: kind.into(),
        command: command.into(),
        args,
        cwd: Some(dir.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        is_test,
        debug_adapter: (debug || kind == "dart").then(|| "dart".into()),
        allow_parallel: false,
        extras: Default::default(),
    }
}

/// Whether the run needs a device: the tests of `integration_test/`, and Patrol's.
pub fn on_device(config: &RunConfig) -> bool {
    config.kind == KIND && (config.command == "patrol" || config.args.iter().any(|a| a.starts_with("integration_test")))
}

/// The run on the device chosen in the toolbar, unless it names one.
pub fn prepare(config: &mut RunConfig, device: Option<&str>) {
    let named = config.args.iter().any(|a| {
        matches!(a.as_str(), "-d" | "--device" | "--device-id")
            || a.starts_with("--device=")
            || a.starts_with("--device-id=")
    });
    if let Some(device) = device.filter(|_| on_device(config) && !named) {
        config.args.extend(["-d".to_owned(), device.to_owned()]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TESTS: &str = r#"import 'package:flutter_test/flutter_test.dart';

Future<void> main() async {
  group('cart', () {
    test('adds', () {});
    group("coupons", () {
      testWidgets(
        // why
        'fails on \'request\' '
        'twice',
        (tester) async {},
      );
    });
    for (final n in [1, 2]) {
      test('takes $n of ${items[n].name}!', () {});
    }
  });
  blocTest<CartBloc, CartState>('emits', build: () => CartBloc());
  final test = make('no test');
}
"#;

    fn picks(text: &str, rel: &str) -> Vec<(u32, Kind, String)> {
        targets(text, rel).into_iter().map(|t| (t.row, t.kind, t.name)).collect()
    }

    #[test]
    fn groups_and_tests_are_found_with_their_names() {
        let found = picks(TESTS, "test/cart_test.dart");
        let found: Vec<_> = found.iter().map(|(row, kind, name)| (*row, *kind, name.as_str())).collect();
        assert_eq!(
            found,
            [
                (2, Kind::Suite, "cart_test.dart"),
                (3, Kind::Suite, "cart"),
                (4, Kind::Test, "cart > adds"),
                (5, Kind::Suite, "cart > coupons"),
                (6, Kind::Test, "cart > coupons > fails on 'request' twice"),
                (14, Kind::Test, "cart > takes … of …!"),
                (17, Kind::Test, "emits"),
            ]
        );
    }

    #[test]
    fn programs_have_an_icon_and_other_files_none() {
        assert_eq!(picks("void main() {}\n", "lib/main_dev.dart"), [(0, Kind::Main, "main_dev.dart".into())]);
        assert_eq!(picks("main(List<String> a) {}\n", "bin/tool.dart"), [(0, Kind::Main, "tool.dart".into())]);
        assert!(picks("void main() {}\ntest('a', () {});\n", "lib/src/cart.dart").is_empty());
    }

    fn in_package(pubspec: &str, file: &str, text: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("pubspec.yaml"), pubspec).unwrap();
        let file = dir.path().join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, text).unwrap();
        (dir, file)
    }

    const FLUTTER: &str = "name: shop\ndependencies:\n  flutter:\n    sdk: flutter\n";

    fn run(pubspec: &str, file: &str, text: &str, at: usize) -> (String, Vec<String>) {
        let (_dir, path) = in_package(pubspec, file, text);
        let config = config(&targets(text, file)[at], &path, file, None).unwrap();
        (config.command, config.args)
    }

    #[test]
    fn each_kind_of_test_has_its_command() {
        let pattern = "^cart takes .* of .*!$";
        let (command, args) = run(FLUTTER, "test/cart_test.dart", TESTS, 5);
        assert_eq!(
            (command.as_str(), args),
            ("flutter", vec!["test".into(), "test/cart_test.dart".into(), "--name".into(), pattern.into()])
        );
        let (command, args) = run("name: calc\n", "test/cart_test.dart", TESTS, 3);
        assert_eq!((command.as_str(), args[3].as_str()), ("dart", "^cart coupons "));
        let (command, args) = run(FLUTTER, "test/cart_test.dart", TESTS, 0);
        assert_eq!((command.as_str(), args.len()), ("flutter", 2), "the whole file");

        let patrol = "void main() {\n  patrolTest('signs in', ($) async {});\n}\n";
        let (command, args) = run(FLUTTER, "patrol_test/app_test.dart", patrol, 1);
        assert_eq!(
            (command.as_str(), args),
            ("patrol", vec!["test".into(), "--target".into(), "patrol_test/app_test.dart".into()])
        );
        assert_eq!(run(FLUTTER, "integration_test/app_test.dart", patrol, 1).0, "patrol");
        let own = format!("{FLUTTER}patrol:\n  app_name: Shop\n  test_directory: e2e\n");
        assert_eq!(run(&own, "e2e/app_test.dart", TESTS, 1).0, "patrol");
        assert_eq!(run(FLUTTER, "lib/main.dart", "void main() {}\n", 0).1, ["run", "-t", "lib/main.dart"]);
        assert_eq!(run("name: calc\n", "bin/calc.dart", "void main() {}\n", 0).1, ["run", "bin/calc.dart"]);
    }

    #[test]
    fn only_tests_on_a_device_take_the_chosen_one() {
        let chosen = |file: &str| {
            let (_dir, path) = in_package(FLUTTER, file, TESTS);
            let mut config = config(&targets(TESTS, file)[0], &path, file, None).unwrap();
            prepare(&mut config, Some("emulator-5554"));
            prepare(&mut config, Some("other"));
            config.args
        };
        assert_eq!(chosen("integration_test/a_test.dart")[2..], ["-d", "emulator-5554"]);
        assert_eq!(chosen("test/a_test.dart").len(), 2);
    }
}
