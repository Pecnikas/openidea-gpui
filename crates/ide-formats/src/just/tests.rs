use super::*;
use std::collections::HashMap;
use std::path::PathBuf;

/// Files of a project, the first one open.
fn project(files: &[(&str, &str)]) -> HashMap<PathBuf, String> {
    files.iter().map(|(name, text)| (Path::new("/p").join(name), (*text).to_owned())).collect()
}

fn with_disk<T>(files: &HashMap<PathBuf, String>, ask: impl FnOnce(&Disk<'_>) -> T) -> T {
    let list = |folder: &Path| {
        let inside = files.keys().filter_map(|p| p.strip_prefix(folder).ok());
        let names = inside.filter_map(|p| {
            let name = p.components().next()?.as_os_str().to_string_lossy().into_owned();
            Some(if p.components().count() > 1 { name + "/" } else { name })
        });
        names.collect::<std::collections::BTreeSet<_>>().into_iter().collect()
    };
    ask(&Disk { read: &|p| files.get(p).cloned(), list: &list })
}

fn problems_in(files: &[(&str, &str)]) -> Vec<String> {
    let all = project(files);
    let path = Path::new("/p").join(files[0].0);
    let text = files[0].1;
    let found = with_disk(&all, |disk| check(&path, text, Some(Path::new("/p")), disk));
    let line = |at: usize| text[..at].matches('\n').count() + 1;
    found.into_iter().map(|p| format!("{} `{}`: {}", line(p.span.start), &text[p.span], p.message)).collect()
}

fn problems(text: &str) -> Vec<String> {
    problems_in(&[("justfile", text)])
}

const GOOD: &str = r#"
#!/usr/bin/env just --justfile
set shell := ["bash", "-euo", "pipefail", "-c"]
set dotenv-load
set export := false

version := env('VERSION', "0.1.0")
export RUST_LOG := if os() == "linux" { "info" } else { "warn" }
out := justfile_directory() / "target" / version
_hidden := `git rev-parse HEAD`
long := '''
    several
    lines
'''

alias b := build

# Builds everything.
[group('build')]
build target='all' *flags='': (check "all" + target) lint && _done
    @echo "{{ BLUE }}building {{target}}{{ NORMAL }} {{ flags }}"
    cargo build \
        --verbose
    echo {{{{ not an interpolation }}

[private]
check what:
    #!/usr/bin/env python3
    if "{{ what }}" == "all":
        print("all")

lint:

[linux]
open: && _done
    xdg-open {{ quote(out) }}
[macos]
[windows]
open:
    open {{ quote(out) }}

@_done:
    echo done {{ RUST_LOG }} {{ _hidden }} {{ trim(long) }}
"#;

#[test]
fn a_file_just_accepts_has_no_problems() {
    assert_eq!(problems(GOOD), [""; 0]);
    assert_eq!(problems(&GOOD.replace('\n', "\r\n")), [""; 0]);
    assert_eq!(problems(""), [""; 0]);
}

#[test]
fn syntax_is_reported_once_for_each_item_and_the_next_one_is_read() {
    let text = "a = 'x'\nb := \nc := 'open\nd := 1\n";
    let found = problems(text);
    assert_eq!(found[0], "1 `=`: expected `:=` to assign a variable, but found `=`");
    assert_eq!(found[1], "2 `:=`: expected a value, but found end of line");
    assert_eq!(found[2], "3 `'`: unterminated string");
    assert_eq!(found[3], "4 `1`: unknown start of token `1`");
    assert_eq!(found.len(), 4);
    assert_eq!(problems("x := foo('a'\nbuild:\n    echo\n"), ["1 `(`: unclosed `(`"]);
    assert_eq!(problems("x := (\n  'a' +\n  'b'\n)\n"), [""; 0]);
    assert_eq!(problems("x := \"a\\qb\"\n"), ["1 `\\q`: `\\q` is not a valid escape sequence"]);
}

#[test]
fn recipe_bodies_keep_one_indentation() {
    assert_eq!(
        problems("a:\n    echo\n  echo\n"),
        ["3 `  `: recipe line has inconsistent leading whitespace, started with `␠␠␠␠` but found line with `␠␠`"]
    );
    assert_eq!(problems("a:\n  echo\n    echo\n"), ["3 `  `: recipe line has extra leading whitespace"]);
    assert_eq!(problems("a:\n  echo \\\n    more\n"), [""; 0]);
    assert_eq!(problems("a:\n  echo {{ 'x'\n  echo\nb: a\n"), ["2 `{{`: unterminated interpolation"]);
    let found = problems("a:\n\n    echo\n");
    assert!(found[0].contains("starts on the line below its header"), "{found:?}");
}

#[test]
fn names_have_to_be_defined() {
    let text = "name := 'x'\nbuild arg: lnt (tst nam)\n    echo {{ nme }} {{ arg }} {{ uper(name) }}\nlint:\ntest a:\n";
    assert_eq!(
        problems(text),
        [
            "2 `lnt`: recipe `build` has unknown dependency `lnt`, did you mean `lint`?",
            "2 `tst`: recipe `build` has unknown dependency `tst`, did you mean `test`?",
            "2 `nam`: variable `nam` not defined, did you mean `name`?",
            "3 `nme`: variable `nme` not defined, did you mean `name`?",
            "3 `uper`: call to unknown function `uper`",
        ]
    );
    assert_eq!(
        problems("alias b := bild\nbuild:\n"),
        ["1 `bild`: alias `b` has an unknown target `bild`, did you mean `build`?"]
    );
    assert_eq!(problems("set shel := ['a']\n"), ["1 `shel`: unknown setting `shel`"]);
    assert_eq!(problems("[privat]\na:\n"), ["1 `privat`: unknown attribute `privat`"]);
}

#[test]
fn arguments_are_counted() {
    assert_eq!(
        problems("a: (b 'x') (b 'x' 'y' 'z') (c 'x' 'y')\nb x y='':\nc *all:\n"),
        ["1 `b`: dependency `b` got 3 arguments but takes at most 2 arguments"]
    );
    assert_eq!(problems("a: b\nb x:\n"), ["1 `b`: dependency `b` got 0 arguments but takes 1 argument"]);
    assert_eq!(
        problems("x := replace('a')\n"),
        ["1 `replace`: function `replace` called with 1 argument but takes 3 arguments"]
    );
    assert_eq!(problems("a x='1' y:\n"), ["1 `y`: required parameter `y` follows a parameter with a default"]);
    assert_eq!(problems("a x x:\n"), ["1 `x`: recipe `a` has duplicate parameter `x`"]);
}

#[test]
fn cycles_are_found() {
    assert_eq!(problems("a: a\n"), ["1 `a`: recipe `a` depends on itself"]);
    assert_eq!(
        problems("a: b\nb: c\nc: a b\n"),
        [
            "3 `a`: recipe `c` has circular dependency `a -> b -> c -> a`",
            "3 `b`: recipe `c` has circular dependency `b -> c -> b`",
        ]
    );
    assert_eq!(problems("a: b c\nb: d\nc: d\nd:\n"), [""; 0]);
    assert_eq!(problems("a := b\nb := a + 'x'\n"), ["1 `a`: variable `a` depends on its own value: `a -> b -> a`"]);
    // Never both on one system.
    assert_eq!(problems("[linux]\na: b\n[windows]\na:\n[linux]\nb:\n[windows]\nb: a\n"), [""; 0]);
}

#[test]
fn definitions_are_unique() {
    assert_eq!(
        problems("a:\na:\n"),
        ["2 `a`: recipe `a` is already defined on line 1 (`set allow-duplicate-recipes` allows it)"]
    );
    assert_eq!(problems("set allow-duplicate-recipes\na:\na:\n"), [""; 0]);
    assert_eq!(problems("a:\nalias a := b\nb:\n"), ["2 `a`: alias `a` has the name of the recipe defined on line 1"]);
    assert_eq!(problems("[unix]\na:\n[linux]\na:\n[windows]\na:\n").len(), 1);
    assert_eq!(problems("x := '1'\nx := '2'\n").len(), 1);
    assert_eq!(problems("set quiet\nset quiet\n"), ["2 `quiet`: setting `quiet` is already set on line 1"]);
}

#[test]
fn imports_count_as_written_in_the_file() {
    let files = [
        ("justfile", "import 'just/base.just'\nimport? 'gone.just'\nall: lint\n    echo {{ root }}\n"),
        ("just/base.just", "import '../more.just'\nlint:\n    echo {{ deep }}\n"),
        ("more.just", "root := '.'\ndeep := root\n"),
    ];
    assert_eq!(problems_in(&files), [""; 0]);
    // The imported file sees what its justfile defines.
    let turned = [files[1], files[0], files[2]];
    assert_eq!(problems_in(&turned), [""; 0]);
    let wrong = [("just/base.just", "import '../more.just'\nlint: none\n"), files[0], files[2]];
    assert_eq!(problems_in(&wrong), ["2 `none`: recipe `lint` has unknown dependency `none`"]);
    // One nobody imports may be part of anything.
    assert_eq!(problems_in(&[("tools.just", "lint: none\n")]), [""; 0]);
    assert_eq!(problems("import 'gone.just'\na: b\n"), ["1 `'gone.just'`: could not find `gone.just` to import"]);
    let circle = [("justfile", "import 'a.just'\n"), ("a.just", "import 'justfile'\n")];
    assert_eq!(problems_in(&circle), ["1 `'a.just'`: import `a.just` is circular"]);
}

#[test]
fn modules_are_justfiles_of_their_own() {
    let files = [
        ("justfile", "mod ci\nmod tools 'etc/tools.just'\nall: ci::test tools::fmt ci::deep::run ci::none gone::a\n"),
        ("ci/mod.just", "mod deep\nx := 'x'\ntest:\n    echo {{ x }}\n"),
        ("ci/deep.just", "run:\n"),
        ("etc/tools.just", "fmt:\n"),
    ];
    assert_eq!(
        problems_in(&files),
        [
            "3 `none`: recipe `all` has unknown dependency `ci::none`",
            "3 `a`: recipe `all` has unknown dependency `gone::a`: there is no module `gone`",
        ]
    );
    assert_eq!(problems_in(&[files[3], files[0]]), [""; 0]);
    let module = [("ci/deep.just", "run: test\n"), files[0], files[1]];
    assert_eq!(problems_in(&module), ["1 `test`: recipe `run` has unknown dependency `test`"]);
    assert_eq!(problems("mod ci\n"), ["1 `ci`: could not find source file for module `ci`"]);
    let two = [("justfile", "mod a\n"), ("a.just", ""), ("a/justfile", "")];
    assert_eq!(problems_in(&two), ["1 `a`: found multiple source files for module `a`: `a.just`, `a/justfile`"]);
}

/// The text with the `|` taken out, and where it was.
fn marked(text: &str) -> (String, usize) {
    let at = text.find('¦').expect("a cursor");
    (text.replacen('¦', "", 1), at)
}

fn follow(files: &[(&str, &str)]) -> Vec<String> {
    let mut all = project(files);
    let path = Path::new("/p").join(files[0].0);
    let (text, at) = marked(files[0].1);
    all.insert(path.clone(), text.clone());
    let found = with_disk(&all, |disk| definitions(&path, &text, at, Some(Path::new("/p")), disk));
    let place = |d: Definition| {
        let line = d.text[..d.span.start].matches('\n').count() + 1;
        format!("{}:{line}:{}", d.path.strip_prefix("/p").unwrap().display(), &d.text[d.span])
    };
    found.map(|(_, all)| all.into_iter().map(place).collect()).unwrap_or_default()
}

#[test]
fn names_lead_to_their_definitions() {
    let one = |text: &str| follow(&[("justfile", text)]);
    assert_eq!(one("a: ¦b\nb:\n"), ["justfile:2:b"]);
    assert_eq!(one("alias x := b¦\nb:\n"), ["justfile:2:b"]);
    assert_eq!(one("v := '1'\na:\n    echo {{ ¦v }}\n"), ["justfile:1:v"]);
    assert_eq!(one("v := '1'\na v:\n    echo {{ ¦v }}\n"), ["justfile:2:v"]);
    assert_eq!(one("v := '1'\na: (b v¦)\nb x:\n"), ["justfile:1:v"]);
    assert_eq!(one("f(x) := ¦x + 'a'\n"), ["justfile:1:x"]);
    assert_eq!(one("[linux]\na:\n[windows]\na:\nb: a¦\n"), ["justfile:2:a", "justfile:4:a"]);
    assert_eq!(one("a: ¦none\n"), [""; 0]);
    let module = ("ci.just", "test:\n");
    assert_eq!(follow(&[("justfile", "mod ci\na: ci::te¦st\n"), module]), ["ci.just:1:test"]);
    assert_eq!(follow(&[("justfile", "mod ci\na: c¦i::test\n"), module]), ["ci.just:1:"]);
    assert_eq!(follow(&[("justfile", "mod c¦i\n"), module]), ["ci.just:1:"]);
    assert_eq!(follow(&[("justfile", "import 'ci¦.just'\n"), module]), ["ci.just:1:"]);
    assert_eq!(follow(&[("ci.just", "a: ¦root\n"), ("justfile", "import 'ci.just'\nroot:\n")]), ["justfile:2:root"]);
}

fn offered(files: &[(&str, &str)]) -> Vec<String> {
    let all = project(files);
    let path = Path::new("/p").join(files[0].0);
    let (text, at) = marked(files[0].1);
    let found = with_disk(&all, |disk| complete(&path, &text, at, Some(Path::new("/p")), disk));
    found.into_iter().map(|i| i.label).collect()
}

#[test]
fn completion_offers_what_fits_the_place() {
    let one = |text: &str| offered(&[("justfile", text)]);
    let rest = "\nv := '1'\nb x='1' *y:\nc:\nmod m\n";
    assert_eq!(one(&format!("a: ¦{rest}")), ["b", "c", "m"]);
    assert_eq!(one(&format!("a: b ¦{rest}")), ["b", "c", "m"]);
    assert_eq!(one(&format!("a: && (b¦ 'x'){rest}")), ["b", "c", "m"]);
    assert_eq!(one(&format!("alias x := ¦{rest}")), ["b", "c", "m"]);
    let values = one(&format!("a p: (b ¦){rest}"));
    assert_eq!(values[..2], ["p", "v"]);
    assert!(values.iter().any(|v| v == "env") && values.iter().any(|v| v == "BLUE"));
    assert_eq!(one(&format!("a p:\n    echo {{{{ ¦ }}}}{rest}"))[..2], ["p", "v"]);
    assert_eq!(one(&format!("w := ¦{rest}"))[0], "v");
    assert_eq!(one("set ¦\n").len(), builtins::SETTINGS.len());
    assert_eq!(one("set export := ¦\n"), ["true", "false"]);
    assert_eq!(one("[¦]\na:\n").len(), builtins::ATTRIBUTES.len());
    assert!(one("[arg('x', ¦)]\na x:\n").contains(&"long".to_owned()));
    assert_eq!(one("im¦\n"), ["alias", "export", "import", "mod", "set", "unexport"]);
    for nothing in ["a:\n    ec¦ho\n", "# c¦\n", "x := 'a¦'\n", "a p¦:\n"] {
        assert_eq!(one(nothing), [""; 0], "{nothing}");
    }
    let files = [("justfile", "mod ci\na: ci::¦\n"), ("ci.just", "test:\nlint:\n")];
    assert_eq!(offered(&files), ["test", "lint"]);
}

#[test]
fn the_files_of_a_pattern_are_a_part_of_the_justfile() {
    let others =
        [("just/b.just", "b:\n"), ("just/a.just", "a:\n"), ("just/c.txt", "c:\n"), ("just/deep/d.just", "d:\n")];
    let with = |first| [&[("justfile", first)], &others[..]].concat();
    assert_eq!(offered(&with("import glob 'just/*.just'\nx: ¦\n")), ["a", "b"]);
    assert_eq!(offered(&with("import glob './j*/**/[bd].just'\nx: ¦\n")), ["b", "d"]);
    assert_eq!(problems_in(&with("import glob 'just/?.just'\nx: a b\n")), [""; 0]);
    assert_eq!(problems_in(&with("import glob 'just/*.just'\nx: d\n")).len(), 1, "every file is known");
    assert_eq!(problems_in(&with("import glob 'other/*.just'\nx: d\n")), [""; 0], "the names may be in one to come");
    assert_eq!(follow(&with("import glob 'just/*.just'\nx: b¦\n")), ["just/b.just:1:b"]);
    assert_eq!(follow(&with("import glob 'just/*.ju¦st'\n")).len(), 2);
    let part = [("just/a.just", "a: b¦\n"), ("justfile", "import glob 'just/*'\n"), ("just/b.just", "b:\n")];
    assert_eq!(follow(&part), ["just/b.just:1:b"], "from one of the files to another");
}

#[test]
fn hover_shows_the_header_and_its_comment() {
    let about = |text: &str| {
        let (text, at) = marked(text);
        with_disk(&HashMap::new(), |disk| hover(Path::new("/p/justfile"), &text, at, None, disk))
            .map(|(_, about)| about)
    };
    let recipe = "```just\nbuild target='all': lint\n```\n\nBuilds it.";
    let recipe = recipe.replace(": lint", "");
    assert_eq!(about("a: buil¦d\n# Builds it.\nbuild target='all': lint\nlint:\n").as_deref(), Some(&*recipe));
    assert_eq!(about("x := '1'\ny := ¦x\n").as_deref(), Some("```just\nx := '1'\n```"));
    assert!(about("y := e¦nv('A')\n").unwrap().starts_with("```just\nenv(key, default?)\n```"));
    assert!(about("set dotenv¦-load\n").unwrap().contains(".env"));
    assert_eq!(about("a:\n    ec¦ho\n"), None);
}

#[test]
fn recipes_are_listed_with_what_they_need() {
    let found = recipes("x := '1'\n\n[private]\na b c='1' +d:\n    echo\n@_e *f:\n");
    assert_eq!(found, [(3, "a".to_owned(), vec!["b".to_owned(), "d".to_owned()]), (5, "_e".to_owned(), vec![])]);
}
