//! Go steps.

use super::{has, rel_str};
use crate::compile::output::parse::Format;
use crate::compile::{BuildKind, BuildPlan, BuildStep, BuildSystem};
use ide_core::{CancellationToken, IdeError, IdeResult};
use std::path::Path;

/// Project build for a folder of independent Go modules, after the root's own
/// build and any Java Project Structure have both been ruled out.
pub fn go_modules_plan(
    root: &Path,
    kind: BuildKind,
    skip_dir: &dyn Fn(&Path) -> bool,
    cancel: &CancellationToken,
) -> IdeResult<Option<BuildPlan>> {
    // Never recover a broken workspace by building unlisted modules.
    if has(root, &["go.mod", "go.work"]) {
        return Ok(None);
    }
    let modules = ide_core::go::discover_modules(root, skip_dir, cancel);
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    if modules.is_empty() {
        return Ok(None);
    }
    let steps = modules.iter().flat_map(|dir| go_module_steps(dir, kind)).collect();
    let title = root.file_name().map_or_else(|| "project".to_owned(), |n| n.to_string_lossy().into_owned());
    Ok(Some(BuildPlan { system: BuildSystem::Go, title, steps }))
}

pub(super) fn go_steps(dir: &Path, kind: BuildKind) -> IdeResult<Vec<BuildStep>> {
    if dir.join("go.work").is_file() {
        let work_file = dunce::canonicalize(dir.join("go.work"))?;
        let modules = ide_core::go::work_modules(&std::fs::read_to_string(dir.join("go.work"))?);
        if modules.is_empty() {
            return Err(IdeError::invalid("The Go workspace contains no modules"));
        }
        let mut steps = Vec::new();
        for module in modules {
            let module = dir.join(module);
            if !module.join("go.mod").is_file() {
                return Err(IdeError::not_found(format!("Go workspace module has no go.mod: {}", module.display())));
            }
            // Go compares workspace membership against cwd paths lexically.
            let module = dunce::canonicalize(module)?;
            let mut module_steps = go_module_steps(&module, kind);
            for step in &mut module_steps {
                step.env.insert("GOWORK".into(), work_file.to_string_lossy().into_owned());
            }
            steps.extend(module_steps);
        }
        return Ok(steps);
    }
    Ok(go_module_steps(dir, kind))
}

fn go_module_steps(dir: &Path, kind: BuildKind) -> Vec<BuildStep> {
    let module_root = dir.ancestors().find(|d| d.join("go.mod").is_file()).unwrap_or(dir);
    let target = if module_root == dir { "./...".to_owned() } else { format!("./{}/...", rel_str(module_root, dir)) };
    let mut args = vec!["build"];
    if kind == BuildKind::Rebuild {
        args.push("-a");
    }
    let mut s = BuildStep::new("go", &args, module_root, Format::Go);
    s.args.push(target);
    vec![s]
}

pub(super) fn has_build_script(dir: &Path) -> bool {
    std::fs::read(dir.join("package.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .is_some_and(|v| v.pointer("/scripts/build").is_some_and(serde_json::Value::is_string))
}
