//! Ruby programs, Rake tasks and tests.

use super::{ConfigExt, config, first_existing, read};
use crate::RunConfig;
use std::fs;
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------- ruby

/// Tasks a Rakefile defines statically: `task :name`, `task "name" => deps`,
/// `task name: [...]`, qualified by enclosing `namespace` blocks. `desc` lines are
/// skipped; a `Rake::TestTask` contributes `test`. `load`/`import`ed files are not followed.
pub(crate) fn rake_tasks(src: &str) -> Vec<String> {
    let mut tasks = Vec::new();
    let mut namespaces: Vec<String> = Vec::new();
    let mut depth: Vec<bool> = Vec::new(); // per open block: whether it is a namespace
    let name_of = |rest: &str| -> Option<String> {
        let rest = rest.trim_start();
        let (name, _) = if let Some(r) = rest.strip_prefix(':') {
            r.split(|c: char| !(c.is_alphanumeric() || c == '_')).next().map(|n| (n.to_owned(), ()))?
        } else if let Some(r) = rest.strip_prefix(['"', '\'']) {
            r.split(['"', '\'']).next().map(|n| (n.to_owned(), ()))?
        } else {
            let n: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            (!n.is_empty() && rest[n.len()..].starts_with(':')).then_some((n, ()))?
        };
        (!name.is_empty()).then_some(name)
    };
    for raw in src.lines() {
        let line = raw.trim();
        if line.starts_with('#') {
            continue;
        }
        let opens = line.ends_with(" do") || line.contains(" do |") || line.contains(" do ") && !line.contains(" end");
        if let Some(rest) = line.strip_prefix("namespace ")
            && let Some(ns) = name_of(rest)
        {
            namespaces.push(ns);
            depth.push(true);
            continue;
        }
        if let Some(rest) = line.strip_prefix("task ").or_else(|| line.strip_prefix("task("))
            && let Some(name) = name_of(rest)
        {
            let full = namespaces.iter().chain([&name]).cloned().collect::<Vec<_>>().join(":");
            if !tasks.contains(&full) {
                tasks.push(full);
            }
        }
        if line.contains("Rake::TestTask.new") || line.contains("RSpec::Core::RakeTask.new") {
            let name = name_of(line.split_once(".new").map(|(_, r)| r.trim_start_matches(['(', ' '])).unwrap_or(""))
                .unwrap_or_else(|| if line.contains("RSpec") { "spec".into() } else { "test".into() });
            let full = namespaces.iter().chain([&name]).cloned().collect::<Vec<_>>().join(":");
            if !tasks.contains(&full) {
                tasks.push(full);
            }
        }
        if opens && !line.starts_with("namespace ") {
            depth.push(false);
        }
        if (line == "end" || line.starts_with("end ") || line.starts_with("end#")) && depth.pop() == Some(true) {
            namespaces.pop();
        }
    }
    tasks
}

/// The `.rake` files Rake loads besides the Rakefile: `rakelib/*.rake` (Rake's default) and
/// `lib/tasks/**/*.rake` (a Rails application's), in name order.
pub(super) fn rake_files(root: &Path) -> Vec<PathBuf> {
    fn under(dir: &Path, deep: bool, out: &mut Vec<PathBuf>) {
        if !fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
            return;
        }
        let mut entries: Vec<_> = fs::read_dir(dir).into_iter().flatten().flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let Ok(kind) = entry.file_type() else { continue };
            let path = entry.path();
            if kind.is_dir() {
                if deep {
                    under(&path, deep, out);
                }
            } else if kind.is_file() && path.extension().is_some_and(|x| x == "rake") {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    under(&root.join("rakelib"), false, &mut out);
    if fs::symlink_metadata(root.join("lib")).is_ok_and(|m| m.is_dir()) {
        under(&root.join("lib/tasks"), true, &mut out);
    }
    out
}

/// `bundle exec <tool>` when the project has a Gemfile, else the bare tool.
fn ruby_tool(root: &Path, tool: &str) -> (String, Vec<String>) {
    if root.join("Gemfile").is_file() {
        ("bundle".into(), vec!["exec".into(), tool.into()])
    } else {
        (tool.into(), Vec::new())
    }
}

fn ruby_config(
    id: String,
    name: String,
    kind: &str,
    (command, mut args): (String, Vec<String>),
    extra: &[&str],
) -> RunConfig {
    args.extend(extra.iter().map(|a| (*a).to_owned()));
    let mut c = config(id, name, kind, &command, &[]);
    c.args = args;
    c
}

/// Loads the test files of the directories (or files) named in `ARGV`, default `test`, the way `rake test`
/// does; options such as `-v` stay in `ARGV` for Minitest.
const MINITEST_RUNNER: &str = r#"paths, opts = ARGV.partition { |a| !a.start_with?("-") }; ARGV.replace(opts); (paths.empty? ? ["test"] : paths).flat_map { |d| File.file?(d) ? [d] : Dir[File.join(d, "**", "{*_test,test_*}.rb")] }.sort.each { |f| require File.expand_path(f) }"#;

/// Whether the Ruby project at `root` tests with RSpec (a `spec` folder, `.rspec` or the Gemfile).
pub fn uses_rspec(root: &Path) -> bool {
    root.join("spec").is_dir()
        || root.join(".rspec").is_file()
        || read(&root.join("Gemfile")).is_some_and(|g| g.contains("rspec"))
}

pub(super) fn ruby_project(root: &Path) -> bool {
    let markers = ["Gemfile", "Rakefile", "rakefile", "Rakefile.rb", ".ruby-version", "config.ru"];
    let gemspec = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| e.path().extension().is_some_and(|x| x == "gemspec"));
    gemspec || markers.iter().any(|m| root.join(m).is_file())
}

pub(super) fn detect_ruby(root: &Path, out: &mut Vec<RunConfig>) {
    if !ruby_project(root) {
        return;
    }
    if root.join("bin/rails").is_file() {
        let mut c = ruby_config(
            "rails:server".into(),
            "rails server".into(),
            "ruby",
            ("ruby".into(), Vec::new()),
            &["bin/rails", "server"],
        );
        c = c.debug("rdbg");
        c.extras.folder = Some("Rails".into());
        out.push(c);
    }
    if let Some(rakefile) = first_existing(root, &["Rakefile", "rakefile", "Rakefile.rb"])
        && fs::symlink_metadata(&rakefile).is_ok_and(|m| m.is_file())
        && let Some(src) = read(&rakefile)
    {
        let mut tasks = rake_tasks(&src);
        for file in rake_files(root) {
            for task in read(&file).map(|s| rake_tasks(&s)).unwrap_or_default() {
                if !tasks.contains(&task) {
                    tasks.push(task);
                }
            }
        }
        for task in tasks {
            let mut c =
                ruby_config(format!("rake:{task}"), format!("rake {task}"), "rake", ruby_tool(root, "rake"), &[&task]);
            if task == "test" || task == "spec" || task.ends_with(":test") || task.ends_with(":spec") {
                c = c.test();
            }
            c = c.debug("rdbg");
            c.extras.folder = Some("Rake".into());
            out.push(c);
        }
    }
    if uses_rspec(root) {
        out.push(
            ruby_config("rspec".into(), "rspec".into(), "rspec", ruby_tool(root, "rspec"), &[]).test().debug("rdbg"),
        );
    } else if root.join("test").is_dir() && !out.iter().any(|c| c.id == "rake:test") {
        // Minitest / Test::Unit without a `test` Rake task: load every test file under `test/`.
        let mut args = Vec::new();
        for dir in ["lib", "test"] {
            if root.join(dir).is_dir() {
                args.push(format!("-I{dir}"));
            }
        }
        args.extend(["-e".to_owned(), MINITEST_RUNNER.to_owned(), "test".to_owned()]);
        let extra: Vec<&str> = args.iter().map(String::as_str).collect();
        out.push(
            ruby_config("minitest".into(), "minitest".into(), "ruby", ruby_tool(root, "ruby"), &extra)
                .test()
                .debug("rdbg"),
        );
    }
}
