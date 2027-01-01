//! Make targets and Just recipes.

use super::{ConfigExt, config, first_existing, read};
use crate::RunConfig;
use std::path::Path;

pub(super) const MAKEFILES: &[&str] = &["Makefile", "makefile", "GNUmakefile"];

// ---------------------------------------------------------------- make / just

pub(crate) fn make_targets(src: &str) -> Vec<String> {
    let mut targets = Vec::new();
    let mut in_define = false;
    for line in src.lines() {
        let trimmed = line.trim();
        if in_define {
            if trimmed.starts_with("endef") {
                in_define = false;
            }
            continue;
        }
        if trimmed.starts_with("define ") || trimmed == "define" {
            in_define = true;
            continue;
        }
        if line.starts_with('\t') || line.starts_with(' ') || trimmed.starts_with('#') {
            continue;
        }
        let Some(colon) = line.find(':') else { continue };
        let head = &line[..colon];
        let after = &line[colon + 1..];
        // Variable assignments: `A := b`, `A ::= b`, `A = b:c`, `A ?= b`.
        if after.starts_with('=') || after.starts_with(":=") || head.contains('=') {
            continue;
        }
        if head.starts_with("export ") || head.starts_with("override ") || head.starts_with("include ") {
            continue;
        }
        for target in head.split_whitespace() {
            let special = target.starts_with('.') || target.contains(['%', '$', '/', '\\', '(', ')']);
            if !special && !targets.iter().any(|t| t == target) {
                targets.push(target.to_owned());
            }
        }
    }
    targets
}

pub(super) fn detect_make(root: &Path, out: &mut Vec<RunConfig>) {
    let Some(path) = first_existing(root, &["GNUmakefile", "Makefile", "makefile"]) else { return };
    let Some(src) = read(&path) else { return };
    for target in make_targets(&src) {
        let mut c = config(format!("make:{target}"), format!("make {target}"), "make", "make", &[&target]);
        if matches!(target.as_str(), "test" | "check") {
            c = c.test();
        }
        out.push(c);
    }
}

pub(crate) fn just_recipes(src: &str) -> Vec<String> {
    let mut recipes = Vec::new();
    let mut private_attr = false;
    for line in src.lines() {
        if line.starts_with([' ', '\t']) {
            continue;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') {
            private_attr |= trimmed.contains("private");
            continue;
        }
        let is_private = std::mem::take(&mut private_attr);
        let keyword = trimmed.split_whitespace().next().unwrap_or_default();
        if matches!(keyword, "set" | "alias" | "export" | "import" | "mod" | "import?" | "mod?") {
            continue;
        }
        let body = trimmed.trim_start_matches('@');
        let name_len = body.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')).unwrap_or(body.len());
        let name = &body[..name_len];
        if name.is_empty() || !name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
            continue;
        }
        let rest = &body[name_len..];
        let Some(colon) = rest.find(':') else { continue };
        if rest[colon + 1..].starts_with('=')
            || rest[..colon].contains(":=")
            || rest[..colon].trim_start().starts_with('=')
        {
            continue;
        }
        if !is_private && !name.starts_with('_') && !recipes.iter().any(|r| r == name) {
            recipes.push(name.to_owned());
        }
    }
    recipes
}
