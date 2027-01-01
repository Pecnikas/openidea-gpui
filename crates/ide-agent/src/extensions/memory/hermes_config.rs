//! Hermes' own memory setting.

use ide_core::settings::AutoMemoryMode;
use std::path::Path;

pub(super) fn read_hermes_config_memory_mode(profile_home: &Path) -> Option<AutoMemoryMode> {
    let text = std::fs::read_to_string(profile_home.join("config.yaml")).ok()?;
    let mut in_memory = false;
    let mut mem_enabled: Option<bool> = None;
    let mut prof_enabled: Option<bool> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if !line.starts_with([' ', '\t']) {
            in_memory = trimmed == "memory:";
            continue;
        }
        if !in_memory {
            continue;
        }
        if let Some(v) = trimmed.strip_prefix("memory_enabled:") {
            mem_enabled = parse_yaml_bool(v);
        } else if let Some(v) = trimmed.strip_prefix("user_profile_enabled:") {
            prof_enabled = parse_yaml_bool(v);
        }
    }
    match (mem_enabled, prof_enabled) {
        (Some(false), Some(false)) | (Some(false), None) => Some(AutoMemoryMode::Off),
        (Some(true), _) | (_, Some(true)) => Some(AutoMemoryMode::ReadWrite),
        _ => None,
    }
}

pub(super) fn write_hermes_config_memory_mode(profile_home: &Path, mode: AutoMemoryMode) -> Result<(), String> {
    let enabled = match mode {
        AutoMemoryMode::Inherit => return Ok(()),
        AutoMemoryMode::ReadWrite | AutoMemoryMode::ReadOnly => true,
        AutoMemoryMode::Off => false,
    };
    std::fs::create_dir_all(profile_home).map_err(|e| e.to_string())?;
    let cfg_path = profile_home.join("config.yaml");
    let existing = match std::fs::read_to_string(&cfg_path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        read => read.map_err(|e| e.to_string())?,
    };
    let updated = upsert_hermes_memory_block(&existing, enabled);
    ide_vfs::save_file(&cfg_path, updated.as_bytes()).map_err(|e| e.message)?;
    Ok(())
}

fn upsert_hermes_memory_block(existing: &str, enabled: bool) -> String {
    let mut out = Vec::new();
    let mut in_memory = false;
    let mut saw_memory_section = false;
    let mut wrote_mem = false;
    let mut wrote_prof = false;

    for line in existing.lines() {
        let trimmed = line.trim();
        if !line.starts_with([' ', '\t']) && !trimmed.is_empty() && !trimmed.starts_with('#') {
            if in_memory {
                if !wrote_mem {
                    out.push(format!("  memory_enabled: {enabled}"));
                }
                if !wrote_prof {
                    out.push(format!("  user_profile_enabled: {enabled}"));
                }
            }
            in_memory = trimmed == "memory:";
            if in_memory {
                saw_memory_section = true;
            }
            out.push(line.to_owned());
            continue;
        }
        if in_memory {
            if trimmed.starts_with("memory_enabled:") {
                out.push(format!("  memory_enabled: {enabled}"));
                wrote_mem = true;
                continue;
            }
            if trimmed.starts_with("user_profile_enabled:") {
                out.push(format!("  user_profile_enabled: {enabled}"));
                wrote_prof = true;
                continue;
            }
        }
        out.push(line.to_owned());
    }

    if in_memory {
        if !wrote_mem {
            out.push(format!("  memory_enabled: {enabled}"));
        }
        if !wrote_prof {
            out.push(format!("  user_profile_enabled: {enabled}"));
        }
    } else if !saw_memory_section {
        if !out.is_empty() && !out.last().is_some_and(|l| l.is_empty()) {
            out.push(String::new());
        }
        out.push("memory:".into());
        out.push(format!("  memory_enabled: {enabled}"));
        out.push(format!("  user_profile_enabled: {enabled}"));
    }

    let mut joined = out.join("\n");
    joined.push('\n');
    joined
}

fn parse_yaml_bool(raw: &str) -> Option<bool> {
    let v = raw.split('#').next()?.trim().trim_matches(['"', '\'']);
    if v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes") {
        Some(true)
    } else if v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("no") {
        Some(false)
    } else {
        None
    }
}
