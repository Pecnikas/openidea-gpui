//! Go commands of the project tree and editor menus (web: `features/run/goGenerate.ts`, `goActions.ts`):
//! `go generate` for a file, its package or one directive.

use ide_run::RunConfig;
use std::path::Path;

gpui_kit::actions!(go, [GoGenerateFile, GoGeneratePackage]);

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
