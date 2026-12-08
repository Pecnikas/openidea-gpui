//! Go commands of the project tree and editor menus (web: `features/run/goGenerate.ts`, `goActions.ts`):
//! `go generate` for a file, its package or one directive, and the `go mod` / `go work` commands.

use ide_run::RunConfig;
use std::path::{Path, PathBuf};

gpui_kit::actions!(
    go,
    [GoGenerateFile, GoGeneratePackage, GoModTidy, GoModDownload, GoModVendor, GoWorkSync, GoWorkUse]
);

/// A `go mod` command on a `go.mod`, or a `go work` command on a `go.work`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModOp {
    Tidy,
    Download,
    Vendor,
    Sync,
    Use,
}

impl ModOp {
    pub const MODULE: [ModOp; 3] = [ModOp::Tidy, ModOp::Download, ModOp::Vendor];
    pub const WORK: [ModOp; 2] = [ModOp::Sync, ModOp::Use];

    pub fn title(self) -> &'static str {
        match self {
            ModOp::Tidy => "Go Mod Tidy",
            ModOp::Download => "Download Go Modules",
            ModOp::Vendor => "Vendor Go Modules",
            ModOp::Sync => "Sync Go Workspace",
            ModOp::Use => "Add Directory to Go Workspace\u{2026}",
        }
    }

    fn file(self) -> &'static str {
        if Self::MODULE.contains(&self) { "go.mod" } else { "go.work" }
    }

    fn words(self) -> [&'static str; 2] {
        match self {
            ModOp::Tidy => ["mod", "tidy"],
            ModOp::Download => ["mod", "download"],
            ModOp::Vendor => ["mod", "vendor"],
            ModOp::Sync => ["work", "sync"],
            ModOp::Use => ["work", "use"],
        }
    }

    pub fn action(self) -> Box<dyn gpui_kit::Action> {
        match self {
            ModOp::Tidy => Box::new(GoModTidy),
            ModOp::Download => Box::new(GoModDownload),
            ModOp::Vendor => Box::new(GoModVendor),
            ModOp::Sync => Box::new(GoWorkSync),
            ModOp::Use => Box::new(GoWorkUse),
        }
    }

    /// The commands a file offers: `go.mod` the module ones, `go.work` the workspace ones.
    pub fn for_file(path: &Path) -> &'static [ModOp] {
        match path.file_name().and_then(|n| n.to_str()) {
            Some("go.mod") => &Self::MODULE,
            Some("go.work") => &Self::WORK,
            _ => &[],
        }
    }
}

/// The command `op` runs for the `go.mod` / `go.work` at `path`, in its folder; `Use` adds `directory`
/// (relative to `go.work` or absolute).
pub fn module_command(op: ModOp, path: &Path, directory: Option<&str>) -> Option<RunConfig> {
    if path.file_name()? != op.file() {
        return None;
    }
    let dir = path.parent()?;
    let mut args: Vec<String> = op.words().iter().map(|w| (*w).to_owned()).collect();
    let name = format!("go {}", args.join(" "));
    if op == ModOp::Use {
        let directory = directory.map(str::trim).filter(|d| !d.is_empty() && !d.contains('\0'))?;
        args.extend(["--".into(), directory.to_owned()]);
    }
    Some(config(format!("go:{}:{}", args[1], path.display()), name, args, dir))
}

/// Whether a finished run was one of these commands: the module folders and libraries may have changed.
pub fn changes_modules(config: &RunConfig) -> bool {
    config.kind == "go"
        && config.id.starts_with("go:")
        && matches!(config.args.first().map(String::as_str), Some("mod" | "work"))
}

/// `module@version` in the module cache, its capitals escaped (`!x`) as `go` writes them.
fn module_cache_dir(cache: &Path, module: &str, version: &str) -> PathBuf {
    let mut escaped = String::with_capacity(module.len());
    for c in module.chars() {
        if c.is_ascii_uppercase() {
            escaped.push('!');
            escaped.push(c.to_ascii_lowercase());
        } else {
            escaped.push(c);
        }
    }
    cache.join(format!("{escaped}@{version}"))
}

/// The module cache: `GOMODCACHE`, else `GOPATH/pkg/mod`, else `~/go/pkg/mod`.
pub fn module_cache() -> Option<PathBuf> {
    let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    var("GOMODCACHE")
        .or_else(|| var("GOPATH").map(|p| std::env::split_paths(&p).next().unwrap_or(p).join("pkg/mod")))
        .or_else(|| dirs::home_dir().map(|h| h.join("go/pkg/mod")))
}

/// `dir/to` with its `.` and `..` resolved by name (a replace target need not exist yet).
fn local(dir: &Path, to: &str) -> PathBuf {
    let mut out = PathBuf::new();
    for c in dir.join(to).components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            c => out.push(c),
        }
    }
    out
}

fn is_local(path: &str) -> bool {
    path.starts_with("./") || path.starts_with("../") || Path::new(path).is_absolute()
}

/// The folder a Cmd+click at byte `col` of line `row` in the `go.mod` at `path` opens: a `replace` target on disk,
/// or the module cache folder of a required or replaced module (a module replaced by a folder opens that folder).
pub fn go_mod_target(text: &str, row: usize, col: usize, path: &Path, cache: &Path) -> Option<PathBuf> {
    let dir = path.parent()?;
    // Directive of each line: its first word, or that of the block it is in.
    let mut block: Option<&str> = None;
    let mut entries: Vec<(&str, &str, usize)> = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let line = raw.split("//").next().unwrap_or("").trim();
        if block.is_some() && line == ")" {
            block = None;
            continue;
        }
        let (directive, rest) = match block {
            Some(d) => (d, line),
            None => {
                let (d, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
                if rest.trim() == "(" {
                    block = Some(d);
                    continue;
                }
                (d, rest.trim())
            }
        };
        entries.push((directive, rest, i));
    }
    let replaces: Vec<(&str, &str)> = entries
        .iter()
        .filter(|(d, ..)| *d == "replace")
        .filter_map(|(_, rest, _)| {
            let (left, right) = rest.split_once("=>")?;
            Some((left.split_whitespace().next()?, right.trim()))
        })
        .collect();
    let target = |module: &str, version: Option<&str>| -> Option<PathBuf> {
        let replaced = replaces.iter().find(|(m, _)| *m == module).map(|(_, r)| *r);
        let mut words = replaced.map(|r| r.split_whitespace());
        match words.as_mut().and_then(|w| w.next()) {
            Some(to) if is_local(to) => Some(local(dir, to)),
            Some(to) => Some(module_cache_dir(cache, to, words.as_mut().and_then(|w| w.next())?)),
            None => Some(module_cache_dir(cache, module, version?)),
        }
    };
    let (directive, rest, _) = *entries.iter().find(|(.., i)| *i == row)?;
    let line = text.lines().nth(row)?;
    // The word under the caret, as the text of the line has it.
    let start = line[..col.min(line.len())]
        .rfind(char::is_whitespace)
        .map_or(0, |i| i + line[i..].chars().next().map_or(1, char::len_utf8));
    let end = line[start..].find(char::is_whitespace).map_or(line.len(), |i| start + i);
    let word = &line[start..end];
    match directive {
        "require" => {
            let mut words = rest.split_whitespace();
            let module = words.next()?;
            (word == module || words.next() == Some(word)).then_some(())?;
            target(module, rest.split_whitespace().nth(1))
        }
        "replace" => {
            let (left, right) = rest.split_once("=>")?;
            let mut right_words = right.split_whitespace();
            let to = right_words.next()?;
            if word == to || right_words.next() == Some(word) {
                return if is_local(to) {
                    Some(local(dir, to))
                } else {
                    Some(module_cache_dir(cache, to, right.split_whitespace().nth(1)?))
                };
            }
            let mut left_words = left.split_whitespace();
            let module = left_words.next()?;
            (word == module).then_some(())?;
            target(module, left_words.next())
        }
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    File,
    Package,
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if ".*+?^${}()|[]\\".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn config(id: String, name: String, args: Vec<String>, dir: &Path) -> RunConfig {
    RunConfig {
        id,
        name,
        kind: "go".into(),
        command: "go".into(),
        args,
        cwd: Some(dir.to_path_buf().into()),
        env: Default::default(),
        detected: true,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}

/// `go generate` of the file at `path` or its package, in its own directory; `directive` (the full
/// `//go:generate …` line) narrows it to that line with `-run`, which matches the directive's source text.
pub fn generate(path: &Path, scope: Scope, directive: Option<&str>) -> Option<RunConfig> {
    if path.extension().is_none_or(|e| e != "go") {
        return None;
    }
    let dir = path.parent()?;
    let file = path.file_name()?.to_string_lossy().into_owned();
    let pattern = directive.map(|d| format!("^{}$", escape(d.trim_end())));
    let target = match scope {
        Scope::Package => ".".to_owned(),
        Scope::File if file.starts_with('-') => format!("./{file}"),
        Scope::File => file,
    };
    let mut args = vec!["generate".to_owned()];
    if let Some(p) = &pattern {
        args.extend(["-run".into(), p.clone()]);
    }
    args.push(target.clone());
    let scope = if scope == Scope::File { "file" } else { "package" };
    let id = format!("go:generate:{scope}:{}:{}", path.display(), pattern.unwrap_or_default());
    Some(config(id, format!("go generate {target}"), args, dir))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_commands_run_beside_their_file() {
        let m = Path::new("/w/app/go.mod");
        let tidy = module_command(ModOp::Tidy, m, None).unwrap();
        assert_eq!((tidy.name.as_str(), tidy.args.as_slice()), ("go mod tidy", &["mod".to_owned(), "tidy".to_owned()][..]));
        assert_eq!(tidy.cwd.as_ref().unwrap().0, Path::new("/w/app"));
        assert!(changes_modules(&tidy));
        assert_eq!(module_command(ModOp::Vendor, m, None).unwrap().args, ["mod", "vendor"]);
        assert!(module_command(ModOp::Sync, m, None).is_none(), "go work sync is offered on go.work");
        let w = Path::new("/w/go.work");
        assert_eq!(module_command(ModOp::Use, w, Some(" ./lib ")).unwrap().args, ["work", "use", "--", "./lib"]);
        assert!(module_command(ModOp::Use, w, Some("  ")).is_none());
        assert_eq!(ModOp::for_file(w), &ModOp::WORK);
        assert!(ModOp::for_file(Path::new("/w/main.go")).is_empty());
        assert!(!changes_modules(&generate(Path::new("/w/a.go"), Scope::File, None).unwrap()));
    }

    #[test]
    fn go_mod_paths_open_their_module_folder() {
        let text = "module demo\n\ngo 1.21\n\nrequire (\n\tgolang.org/x/text v0.3.0 // indirect\n\texample.com/lib v1.0.0\n\tgithub.com/BurntSushi/toml v1.2.0\n)\n\nrequire example.com/fork v0.1.0\n\nreplace example.com/lib => ../lib\n\nreplace (\n\texample.com/fork v0.1.0 => example.com/other v0.2.0\n)\n";
        let (gomod, cache) = (Path::new("/w/app/go.mod"), Path::new("/c"));
        let at = |row: usize, word: &str| {
            let col = text.lines().nth(row).unwrap().find(word).unwrap() + 1;
            go_mod_target(text, row, col, gomod, cache)
        };
        assert_eq!(at(5, "golang.org"), Some(PathBuf::from("/c/golang.org/x/text@v0.3.0")));
        assert_eq!(at(5, "v0.3.0"), Some(PathBuf::from("/c/golang.org/x/text@v0.3.0")));
        assert_eq!(at(5, "indirect"), None);
        assert_eq!(at(6, "example.com"), Some(PathBuf::from("/w/lib")), "replaced by a folder");
        assert_eq!(at(7, "github.com"), Some(PathBuf::from("/c/github.com/!burnt!sushi/toml@v1.2.0")));
        assert_eq!(at(10, "example.com"), Some(PathBuf::from("/c/example.com/other@v0.2.0")));
        assert_eq!(at(12, "../lib"), Some(PathBuf::from("/w/lib")));
        assert_eq!(at(12, "example.com"), Some(PathBuf::from("/w/lib")));
        assert_eq!(at(15, "example.com/other"), Some(PathBuf::from("/c/example.com/other@v0.2.0")));
        assert_eq!(at(0, "demo"), None);
    }

    #[test]
    fn go_mod_lookup_survives_multibyte_whitespace() {
        let text = "module demo\n\nrequire example.com/lib v1.0.0 // owner:\u{a0}Alice\n";
        let col = text.lines().nth(2).unwrap().find("Alice").unwrap() + 1;
        assert_eq!(go_mod_target(text, 2, col, Path::new("/w/go.mod"), Path::new("/c")), None);
    }

    #[test]
    fn generate_runs_in_the_files_directory_without_a_shell() {
        let path = Path::new("/work/app/tools/generate.go");
        let file = generate(path, Scope::File, None).unwrap();
        assert_eq!((file.command.as_str(), file.args.as_slice()), ("go", &["generate".into(), "generate.go".into()][..]));
        assert_eq!(file.cwd.unwrap().0, Path::new("/work/app/tools"));
        assert!(!file.is_test && file.debug_adapter.is_none());
        assert_eq!(generate(path, Scope::Package, None).unwrap().args, ["generate", "."]);
        assert_eq!(generate(Path::new("/w/-name.go"), Scope::File, None).unwrap().args, ["generate", "./-name.go"]);
        assert!(generate(Path::new("/w/go.mod"), Scope::File, None).is_none());
        let one = generate(path, Scope::File, Some("//go:generate go run gen.go -out=$GOFILE  ")).unwrap();
        assert_eq!(one.args, ["generate", "-run", r"^//go:generate go run gen\.go -out=\$GOFILE$", "generate.go"]);
    }
}
