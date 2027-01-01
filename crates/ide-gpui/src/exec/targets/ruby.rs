//! Ruby: RSpec groups and examples, Minitest tests, Rake tasks and scripts.

use super::*;

/// The value of a Ruby string literal or the name of a constant, the way RSpec turns a `describe` argument into a
/// description; `None` for anything else (a hash, a variable, an interpolation).
fn rspec_arg(arg: &str) -> Option<String> {
    let arg = arg.trim();
    if let Some(q) = arg.chars().next().filter(|c| *c == '"' || *c == '\'') {
        let body = arg[1..].strip_suffix(q)?;
        if q == '"' && body.contains("#{") {
            return None;
        }
        let mut out = String::new();
        let mut chars = body.chars();
        while let Some(c) = chars.next() {
            match (c, q) {
                ('\\', _) => out.extend(chars.next()),
                _ => out.push(c),
            }
        }
        return Some(out);
    }
    let constant = arg.starts_with(|c: char| c.is_ascii_uppercase())
        && arg.chars().all(|c| c.is_alphanumeric() || c == '_' || c == ':');
    constant.then(|| arg.to_owned())
}

/// The arguments of a call up to its block (`do` or `{`), split at the commas outside strings and brackets.
fn call_args(rest: &str) -> Vec<String> {
    let (mut args, mut current, mut depth, mut quote) = (Vec::new(), String::new(), 0i32, None::<char>);
    let mut chars = rest.trim_start().strip_prefix('(').map_or(rest.trim_start(), |r| r).chars().peekable();
    let mut escaped = false;
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            current.push(c);
            match (escaped, c) {
                (true, _) => escaped = false,
                (false, '\\') => escaped = true,
                (false, c) if c == q => quote = None,
                _ => {}
            }
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = Some(c);
                current.push(c);
            }
            '(' | '[' => {
                depth += 1;
                current.push(c);
            }
            ')' | ']' if depth == 0 => break,
            ')' | ']' => {
                depth -= 1;
                current.push(c);
            }
            '{' if depth == 0 => break,
            ',' if depth == 0 => args.push(std::mem::take(&mut current)),
            '#' if depth == 0 => break,
            c => current.push(c),
        }
        if depth == 0
            && (current.ends_with(" do") || current == "do")
            && chars.peek().is_none_or(|c| c.is_whitespace() || *c == '|')
        {
            current.truncate(current.len() - 2);
            break;
        }
    }
    args.push(current);
    args.into_iter().map(|a| a.trim().to_owned()).filter(|a| !a.is_empty()).collect()
}

/// RSpec example groups (`describe`, `context`, `feature`) and examples (`it`, `specify`, `example`, `scenario`, and
/// their `x`/`f` forms), named as RSpec names them in its results.
pub(super) fn rspec(text: &str) -> Vec<Target> {
    const GROUPS: [&str; 10] = [
        "describe",
        "context",
        "feature",
        "example_group",
        "xdescribe",
        "xcontext",
        "xfeature",
        "fdescribe",
        "fcontext",
        "ffeature",
    ];
    const EXAMPLES: [&str; 11] = [
        "it",
        "specify",
        "example",
        "scenario",
        "xit",
        "xspecify",
        "xexample",
        "xscenario",
        "fit",
        "fspecify",
        "fexample",
    ];
    let mut groups: Vec<(usize, String)> = Vec::new();
    let mut out = Vec::new();
    for (row, line) in text.lines().enumerate() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let indent = indent_of(line);
        while groups.last().is_some_and(|g| g.0 >= indent) {
            groups.pop();
        }
        let t = t.strip_prefix("RSpec.").or_else(|| t.strip_prefix("::RSpec.")).unwrap_or(t);
        let word: String = t.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        let rest = &t[word.len()..];
        if !(rest.is_empty() || rest.starts_with([' ', '(', '{'])) {
            continue;
        }
        let block = rest.contains(" do") || rest.trim_end().ends_with("do") || rest.contains('{');
        if GROUPS.contains(&word.as_str()) && block {
            let parts: Vec<String> = call_args(rest).iter().map_while(|a| rspec_arg(a)).collect();
            if groups.is_empty() && parts.is_empty() {
                continue;
            }
            groups.push((indent, parts.join(" ")));
            let path: Vec<String> = groups.iter().map(|g| g.1.clone()).collect();
            out.push(Target {
                row: row as u32,
                kind: Kind::Suite,
                name: crate::testing::testtree::rspec_description(&path),
                path,
            });
        } else if EXAMPLES.contains(&word.as_str()) && block && !groups.is_empty() {
            let description = call_args(rest).first().and_then(|a| rspec_arg(a));
            let mut path: Vec<String> = groups.iter().map(|g| g.1.clone()).collect();
            // An example without a description is named by RSpec after it has run: the line identifies it.
            path.push(description.unwrap_or_else(|| format!("example at line {}", row + 1)));
            out.push(Target {
                row: row as u32,
                kind: Kind::Test,
                name: crate::testing::testtree::rspec_description(&path),
                path,
            });
        }
    }
    out
}

/// A Rakefile or `.rake` file.
pub(super) fn is_rake_file(rel: &str) -> bool {
    let name = Path::new(rel).file_name().and_then(|n| n.to_str()).unwrap_or("");
    matches!(name, "Rakefile" | "rakefile" | "Rakefile.rb") || name.ends_with(".rake")
}

/// The tasks a Rakefile or `.rake` file declares, qualified by their `namespace` blocks (as `ide-run`'s
/// detection names them): `task :name`, `task name: deps`, `task "name"`, and the tasks of `Rake::TestTask`
/// and `RSpec::Core::RakeTask`. The path is `["rake", task]`.
pub(super) fn rake(text: &str) -> Vec<Target> {
    fn name_of(rest: &str) -> Option<String> {
        let rest = rest.trim_start().trim_start_matches('(').trim_start();
        let name: String = if let Some(r) = rest.strip_prefix(':') {
            r.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect()
        } else if let Some(r) = rest.strip_prefix(['"', '\'']) {
            r.split(['"', '\'']).next()?.to_owned()
        } else {
            let n: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            if !rest[n.len()..].starts_with(':') {
                return None;
            }
            n
        };
        (!name.is_empty()).then_some(name)
    }
    let mut namespaces: Vec<(usize, String)> = Vec::new();
    let mut out: Vec<Target> = Vec::new();
    for (row, line) in text.lines().enumerate() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let indent = indent_of(line);
        while namespaces.last().is_some_and(|(i, _)| *i >= indent) {
            namespaces.pop();
        }
        if let Some(ns) = t.strip_prefix("namespace").and_then(name_of) {
            namespaces.push((indent, ns));
            continue;
        }
        let task = if let Some(rest) = t.strip_prefix("task ").or_else(|| t.strip_prefix("task(")) {
            name_of(rest)
        } else if let Some((_, rest)) =
            t.split_once("Rake::TestTask.new").or_else(|| t.split_once("RSpec::Core::RakeTask.new"))
        {
            Some(name_of(rest).unwrap_or_else(|| if t.contains("RSpec") { "spec".into() } else { "test".into() }))
        } else {
            None
        };
        let Some(task) = task else { continue };
        let full = namespaces.iter().map(|(_, n)| n.as_str()).chain([task.as_str()]).collect::<Vec<_>>().join(":");
        if !out.iter().any(|t| t.name == full) {
            out.push(Target { row: row as u32, kind: Kind::Main, name: full.clone(), path: vec!["rake".into(), full] });
        }
    }
    out
}

pub(super) fn is_rake_target(t: &Target) -> bool {
    t.kind == Kind::Main && t.path.first().is_some_and(|p| p == "rake")
}

/// `#!/usr/bin/env ruby`, `#!/usr/bin/ruby -w` on the first line.
pub(super) fn ruby_shebang(text: &str) -> bool {
    text.lines().next().is_some_and(|l| {
        l.starts_with("#!")
            && l.split(|c: char| c.is_whitespace() || c == '/').any(|w| w == "ruby" || w.starts_with("ruby3"))
    })
}

/// How a Ruby target runs (web `targetConfig` with the detected `rake test` or Minitest configuration): through the
/// project's `rake test` when its Rakefile has a test task, else `ruby -Ilib -Itest`, both through Bundler with a
/// Gemfile. Minitest's `--name=` names one test exactly, a class or a module by a pattern.
pub(super) fn ruby_config(
    target: &Target,
    file: &Path,
    rel: &str,
) -> Option<(&'static str, String, Vec<String>, bool, PathBuf)> {
    // The nearest folder with a Gemfile, Rakefile or `.ruby-version` (a Rails app inside a monorepo), within the
    // project for a project file; else the project root, or the file's folder.
    let marked = |d: &&Path| ["Gemfile", "Rakefile", "gems.rb", ".ruby-version"].iter().any(|m| d.join(m).is_file());
    let root = if ide_core::host_path::is_absolute(rel, file) {
        file.parent()?.ancestors().find(marked).or(file.parent())?
    } else {
        let project = file.ancestors().nth(Path::new(rel).components().count())?;
        file.parent()?.ancestors().take_while(|d| d.starts_with(project)).find(marked).unwrap_or(project)
    };
    let rel = file.strip_prefix(root).ok()?.to_string_lossy().into_owned();
    let bundle = root.join("Gemfile").is_file() || root.join("gems.rb").is_file();
    let tool = |name: &str, args: Vec<String>| -> (String, Vec<String>) {
        if bundle {
            ("bundle".into(), ["exec".to_owned(), name.to_owned()].into_iter().chain(args).collect())
        } else {
            (name.into(), args)
        }
    };
    if is_rake_target(target) {
        let task = target.path.get(1)?.clone();
        let test = ["test", "spec"].iter().any(|t| task == *t || task.ends_with(&format!(":{t}")));
        let (command, args) = tool("rake", vec![task]);
        return Some(("rake", command, args, test, root.to_path_buf()));
    }
    if target.kind == Kind::Main {
        let (command, args) = tool("ruby", vec![rel]);
        return Some(("ruby", command, args, false, root.to_path_buf()));
    }
    if rel.ends_with("_spec.rb") {
        let (command, args) = tool("rspec", vec![format!("{rel}:{}", target.row + 1)]);
        return Some(("rspec", command, args, true, root.to_path_buf()));
    }
    let full = target.path.first()?;
    // A class's tests and those of the classes inside it (`Shelf::BookTest#test_x`, `Shelf::BookTest::Edge#test_y`);
    // a module's classes, declared inside it or as `class Shelf::BookTest`.
    let pattern = match target.kind {
        _ if crate::lang::ruby::minitest::pattern(&target.path).is_some() => full.clone(),
        Kind::Test => format!("{full}#{}", target.path.get(1)?),
        _ => format!("/^{}(#|::)/", crate::testing::testtree::escape_regex(full)),
    };
    let rake_test = ["Rakefile", "rakefile", "Rakefile.rb"].iter().map(|r| root.join(r)).any(|r| {
        std::fs::symlink_metadata(&r).is_ok_and(|m| m.is_file())
            && std::fs::read_to_string(r).is_ok_and(|t| t.lines().any(declares_rake_test))
    });
    let under_test = rel.starts_with("test/") || rel.starts_with("test\\");
    // TestTask expands TEST as a glob, then embeds it in a double-quoted shell command.
    // Use Ruby's literal argv for paths either layer could reinterpret.
    let literal =
        rel.bytes().all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b) || (cfg!(windows) && b == b'\\'));
    let (kind, (command, args)) = if rake_test && under_test && literal {
        // Rake's TestTask runs the tests through a shell, which would read the pattern's `(`, `|` and `#`.
        let opts = crate::testing::testtree::rake_word(&format!("--name={pattern}"));
        ("rake", tool("rake", vec!["test".into(), format!("TEST={rel}"), format!("TESTOPTS={opts}")]))
    } else {
        let mut args: Vec<String> =
            ["lib", "test"].iter().filter(|d| root.join(d).is_dir()).map(|d| format!("-I{d}")).collect();
        args.extend([rel, format!("--name={pattern}")]);
        ("ruby", tool("ruby", args))
    };
    Some((kind, command, args, true, root.to_path_buf()))
}

/// A Rakefile line declaring the `test` task: `Rake::TestTask.new`, `Rake::TestTask.new do |t|`,
/// `Rake::TestTask.new(:test)`, `Rake::TestTask.new(:test => :prepare)`, `Rake::TestTask.new(name: :test)`.
pub(super) fn declares_rake_test(line: &str) -> bool {
    let Some(rest) = line.trim().strip_prefix("Rake::TestTask.new") else { return false };
    let rest = rest.trim_start();
    let args = match rest.strip_prefix('(') {
        Some(r) => r.split(')').next().unwrap_or(r).trim().to_owned(),
        // `Rake::TestTask.new :test do |t|` passes the name without parentheses.
        None => {
            let head = rest.split('{').next().unwrap_or(rest);
            head.split_whitespace().take_while(|w| *w != "do").collect::<Vec<_>>().join(" ")
        }
    };
    let args = args.as_str();
    if args.is_empty() {
        return true;
    }
    let name = args.strip_prefix("name:").map(str::trim_start).unwrap_or(args);
    let name = name.split([',', ' ', '=']).next().unwrap_or("").trim_matches(|c| c == ':' || c == '"' || c == '\'');
    name == "test"
}
