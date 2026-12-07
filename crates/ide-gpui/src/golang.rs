//! Go commands of the project tree and editor menus (web: `features/run/goGenerate.ts`, `goActions.ts`):
//! `go generate` for a file, its package or one directive, and the `go mod` / `go work` commands.

use ide_run::RunConfig;
use std::path::Path;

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
