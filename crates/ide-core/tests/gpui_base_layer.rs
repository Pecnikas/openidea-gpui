//! The base of `ide-gpui` (`backend.rs`, `ui/`, `app/`) is what every feature area uses, so it must not use them
//! back: a reference from it to an area ties the whole crate into one knot. This reads the sources, without building
//! the app, and fails on a reference that is not in [`ALLOWED`], and on an entry of [`ALLOWED`] that is no longer
//! needed, so the list only gets shorter. Code under `#[cfg(test)]` and comments do not count.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The references that are left, as (file under `crates/ide-gpui/src`, `area::module` it names, why it is there).
/// Do not add to it: move the name down into the base, or pass it in from the area.
const ALLOWED: &[(&str, &str, &str)] = &[
    ("app/session.rs", "exec::runany", "owner_only, the permissions of a file only its owner may read"),
    ("backend.rs", "edit::recorder", "loads the macros when the first window starts: a hook main.rs could register"),
    ("backend.rs", "infra::remote", "asks whether a remote location is trusted: the same kind of hook"),
    ("backend.rs", "lang::jvm", "stops the Gradle daemons this app started when it quits"),
    ("backend.rs", "lang::mobile", "closes the Android attach sessions when it quits"),
    ("backend.rs", "plugins::start_host", "starts the plugin host every window shares"),
    ("ui/chooser.rs", "navigate::quick", "the list's own actions (up, down, close, tick) are declared by quick open"),
    ("ui/ctxpop.rs", "shell::ctxmenu", "key_names and keystroke_label, how a shortcut is spelled on this system"),
    ("ui/dialog.rs", "shell::workspace", "the CloseTab action closes a dialog as Escape does"),
    ("ui/gfx.rs", "shell::workspace", "the quiet-window timers are methods over Context<Workspace>"),
    ("ui/prompt.rs", "config::settings", "buttons_top, where the Settings window has its buttons"),
    ("ui/theme.rs", "shell::ctxmenu", "key_names for the shortcut in a tooltip"),
    ("ui/theme.rs", "shell::viewopts", "code_size, the code font size with the editor zoom"),
    ("ui/theme.rs", "shell::workspace", "the id of the notice that a setting could not be saved"),
];

/// The parts of `src` that form the base: a file, or a folder with the module file beside it.
const BASE: [&str; 3] = ["backend", "ui", "app"];

fn src() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../ide-gpui/src")
}

/// The feature areas: every module of the crate root that is not the base.
fn areas() -> BTreeSet<String> {
    let mut areas = BTreeSet::new();
    for entry in std::fs::read_dir(src()).expect("crates/ide-gpui/src") {
        let name = entry.expect("an entry of src").file_name().to_string_lossy().into_owned();
        let module = name.strip_suffix(".rs").unwrap_or(&name);
        if !matches!(module, "lib" | "main") && !BASE.contains(&module) {
            areas.insert(module.to_owned());
        }
    }
    areas
}

fn rust_files(folder: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    for entry in entries {
        let path = entry.expect("an entry of a source folder").path();
        if path.is_dir() {
            rust_files(&path, files);
        } else if path.extension().is_some_and(|e| e == "rs") {
            files.push(path);
        }
    }
}

/// `source` without its comments and without the items under `#[cfg(test)]`.
fn code(source: &str) -> String {
    let mut out = String::new();
    let mut lines = source.lines();
    while let Some(line) = lines.next() {
        if line.trim() != "#[cfg(test)]" {
            out.push_str(line.split("//").next().unwrap_or(line));
            out.push('\n');
            continue;
        }
        // The item that follows: up to the brace that closes its first one, or a `;` before any brace.
        let mut depth = 0usize;
        let mut opened = false;
        for line in lines.by_ref() {
            let line = line.split("//").next().unwrap_or(line);
            depth += line.matches('{').count();
            opened |= depth > 0;
            depth = depth.saturating_sub(line.matches('}').count());
            if (opened && depth == 0) || (!opened && line.trim_end().ends_with(';')) {
                break;
            }
        }
    }
    out
}

fn identifier(text: &str) -> &str {
    let end = text.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(text.len());
    &text[..end]
}

/// `area::module` for a path that begins in `path`: `shell::workspace::CloseTab` gives `shell::workspace`.
fn target(path: &str, areas: &BTreeSet<String>) -> Option<String> {
    let area = identifier(path);
    if !areas.contains(area) {
        return None;
    }
    let module = path[area.len()..].strip_prefix("::").map(identifier).unwrap_or_default();
    let is_module = module.chars().next().is_some_and(char::is_lowercase);
    Some(if is_module { format!("{area}::{module}") } else { area.to_owned() })
}

/// The areas `code` names through the crate root: `crate::area::…` and the members of `crate::{area::…, …}`.
fn references(code: &str, areas: &BTreeSet<String>) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for (at, _) in code.match_indices("crate::") {
        if code[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_') {
            continue;
        }
        let rest = &code[at + "crate::".len()..];
        let Some(group) = rest.strip_prefix('{') else {
            found.extend(target(rest, areas));
            continue;
        };
        let mut depth = 1usize;
        let mut member = 0;
        for (i, c) in group.char_indices() {
            match c {
                '{' => depth += 1,
                '}' if depth == 1 => {
                    found.extend(target(group[member..i].trim_start(), areas));
                    break;
                }
                '}' => depth -= 1,
                ',' if depth == 1 => {
                    found.extend(target(group[member..i].trim_start(), areas));
                    member = i + 1;
                }
                _ => {}
            }
        }
    }
    found
}

#[test]
fn the_base_of_the_app_refers_to_no_feature_area_but_the_listed_ones() {
    let areas = areas();
    assert!(areas.contains("shell") && areas.contains("edit"), "the areas of ide-gpui/src were not found: {areas:?}");
    let mut files = Vec::new();
    for part in BASE {
        files.push(src().join(format!("{part}.rs")));
        rust_files(&src().join(part), &mut files);
    }
    let mut found = BTreeSet::new();
    for file in files {
        let source = std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        let name = file.strip_prefix(src()).expect("a file of src").to_string_lossy().replace('\\', "/");
        for target in references(&code(&source), &areas) {
            found.insert((name.clone(), target));
        }
    }
    let allowed: BTreeSet<(String, String)> =
        ALLOWED.iter().map(|(f, t, _)| ((*f).to_owned(), (*t).to_owned())).collect();
    assert_eq!(allowed.len(), ALLOWED.len(), "an entry of ALLOWED stands twice");
    let new: Vec<_> = found.difference(&allowed).map(|(f, t)| format!("{f} -> crate::{t}")).collect();
    let gone: Vec<_> = allowed.difference(&found).map(|(f, t)| format!("{f} -> crate::{t}")).collect();
    assert!(
        new.is_empty(),
        "the base of ide-gpui (backend, ui, app) refers to a feature area; move the name into the base or pass it in:\n{}",
        new.join("\n")
    );
    assert!(gone.is_empty(), "no longer referred to, delete from ALLOWED:\n{}", gone.join("\n"));
}

#[test]
fn comments_and_test_code_are_not_read_and_groups_are() {
    let areas: BTreeSet<String> = ["edit", "shell"].map(str::to_owned).into();
    let source = "use crate::{app::locale, shell::{menus, keymap}, edit::editor::DocView};\n\
                  // crate::shell::titlebar in a comment\n\
                  fn f() { crate::shell::workspace::CloseTab; mycrate::edit::x(); crate::edit::Thing; }\n\
                  #[cfg(test)]\nmod tests {\n    fn g() { crate::shell::toolbar::WIDGETS; }\n}\n\
                  #[cfg(test)]\nuse crate::shell::statusbar;\n\
                  fn h() { crate::shell::viewopts::code_size(); }\n";
    let found: Vec<String> = references(&code(source), &areas).into_iter().collect();
    assert_eq!(found, ["edit", "edit::editor", "shell", "shell::viewopts", "shell::workspace"]);
}
