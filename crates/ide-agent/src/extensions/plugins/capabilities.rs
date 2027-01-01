//! What a plugin could execute, for the consent the user gives.

use super::MANIFEST_CANDIDATES;
use crate::extensions::plugins::files::{OpaqueFiles, PluginFiles, read_component, read_default_component};
use crate::extensions::plugins::inspect::{
    classify_hook_harness, compute_capability_hash, extract_string_array, manifest_hook_declarations, parse_jsonc,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Component, Path};

/// Language server files only Copilot CLI reads: of an Agent Plugins 1.0 plugin, of a legacy one,
/// and the place its reference suggests.
pub(super) const COPILOT_LSP_FILES: [&str; 3] =
    ["com.github.copilot/lsp.json", ".github/lsp.json", "lsp-config/servers.json"];

/// Folders whose JavaScript modules Copilot CLI runs with Node.js.
const COPILOT_EXTENSION_DIRS: [&str; 2] = ["extensions", "com.github.copilot/extensions"];

/// What a manifest's `extensions` names as Copilot extension folders: a path, a list of them or
/// `{ "paths": … }`. In Agent Plugins 1.0 the field holds client data by namespace instead.
fn declared_extension_dirs(value: &Value, out: &mut BTreeSet<String>) {
    match value {
        Value::String(raw) => {
            out.insert(raw.trim().to_owned());
        }
        Value::Array(items) => items.iter().for_each(|item| declared_extension_dirs(item, out)),
        Value::Object(map) => {
            for nested in [map.get("paths"), map.get("com.github.copilot").and_then(|own| own.get("extensions"))] {
                nested.into_iter().for_each(|nested| declared_extension_dirs(nested, out));
            }
        }
        _ => {}
    }
}

/// Lists each extension in the folder `raw` by its path and pins every file of it.
fn collect_extensions(raw: &str, files: &dyn PluginFiles, out: &mut BTreeSet<String>, opaque: &mut OpaqueFiles) {
    let rel = hook_token_relative_path(raw).map(|rel| rel.trim_end_matches('/').to_owned());
    let mut found = rel.as_deref().map(|rel| files.files_under(rel)).unwrap_or_default();
    if let Some(rel) = rel.as_ref().filter(|rel| found.is_empty() && files.digest(rel).is_some()) {
        found.push(rel.clone());
    }
    for file in found {
        let dir = rel.as_deref().unwrap_or_default();
        let below = file.strip_prefix(dir).unwrap_or_default().trim_start_matches('/');
        let name = below.split('/').next().unwrap_or_default();
        out.insert(if name.is_empty() { dir.to_owned() } else { format!("{dir}/{name}") });
        let digest = files.digest(&file);
        opaque.insert(file, digest);
    }
}

/// What a plugin can execute, resolved identically for previews and installed folders.
pub(super) struct ExecutableCapabilities {
    pub(super) mcp_names: BTreeSet<String>,
    pub(super) stdio_commands: Vec<String>,
    pub(super) lsp_commands: Vec<String>,
    pub(super) monitor_commands: Vec<String>,
    /// Copilot extensions, by path.
    pub(super) extensions: Vec<String>,
    pub(super) hook_files: Vec<String>,
    pub(super) hook_harnesses: BTreeSet<String>,
    pub(super) capability_hash: Option<String>,
}

/// `entries` are the plugin's entries in its marketplace: an agent adds their components to the
/// plugin's own.
pub(super) fn resolve_executable_capabilities(files: &dyn PluginFiles, entries: &[&Value]) -> ExecutableCapabilities {
    let mut mcp_names = BTreeSet::new();
    let mut stdio_commands = BTreeSet::new();
    let mut lsp_commands = BTreeSet::new();
    let mut monitor_commands = BTreeSet::new();
    let mut hook_files = BTreeSet::new();
    let mut hook_harnesses = BTreeSet::new();
    let mut hook_contents: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut opaque = OpaqueFiles::new();

    let mut add_hook_file = |rel: String, hook_contents: &mut BTreeMap<String, Vec<u8>>| -> bool {
        let bytes = files.read(&rel);
        let digest = if bytes.is_none() { files.digest(&rel) } else { None };
        let found = bytes.is_some() || digest.is_some();
        if found {
            classify_hook_harness(&rel, &mut hook_harnesses);
            hook_files.insert(rel.clone());
        }
        if let Some(bytes) = bytes {
            hook_contents.insert(rel, bytes);
        } else if digest.is_some() {
            opaque.insert(rel, digest);
        }
        found
    };
    for rel in ["hooks.json", "hooks/hooks.json", "com.github.copilot/hooks/hooks.json"] {
        add_hook_file(rel.to_owned(), &mut hook_contents);
    }
    for rel in files.files_under("hooks").into_iter().filter(|rel| rel.ends_with(".json")) {
        add_hook_file(rel, &mut hook_contents);
    }
    let mut manifests = Vec::new();
    let mut unreadable_manifests = Vec::new();
    for (rel, _) in MANIFEST_CANDIDATES {
        let Some(digest) = files.digest(rel) else { continue };
        match files.read(rel).and_then(|bytes| parse_jsonc(&String::from_utf8_lossy(&bytes)).ok()) {
            Some(manifest) => manifests.push((*rel, manifest)),
            None => unreadable_manifests.push(((*rel).to_owned(), digest)),
        }
    }
    manifests.extend(entries.iter().map(|entry| ("marketplace.json", (*entry).clone())));
    let mut inline_hooks = Vec::new();
    let mut missing_hooks = Vec::new();
    for (rel, manifest) in &manifests {
        let (paths, objects) = manifest_hook_declarations(rel, manifest);
        for raw in paths {
            let found = hook_token_relative_path(&raw).is_some_and(|path| {
                let under = files.files_under(&path).into_iter().filter(|rel| rel.ends_with(".json"));
                let in_folder = under.map(|rel| add_hook_file(rel, &mut hook_contents)).filter(|found| *found).count();
                in_folder > 0 || add_hook_file(path, &mut hook_contents)
            });
            if !found {
                missing_hooks.push(raw);
            }
        }
        inline_hooks.extend(objects);
    }
    for raw in missing_hooks {
        hook_files.insert(raw.clone());
        opaque.insert(raw, None);
    }
    for (rel, digest) in unreadable_manifests {
        hook_files.insert(rel.clone());
        opaque.insert(rel, Some(digest));
    }
    for (_, manifest) in &manifests {
        if let Some(mcp) = manifest.get("mcpServers") {
            collect_in_memory_mcp_summary(mcp, files, &mut mcp_names, &mut stdio_commands, &mut opaque);
        }
        if let Some(lsp) = manifest.get("lspServers") {
            collect_lsp_commands(lsp, files, &mut lsp_commands, &mut opaque, &mut HashSet::new());
        }
        for monitors in [manifest.pointer("/experimental/monitors"), manifest.get("monitors")].into_iter().flatten() {
            collect_monitor_commands(monitors, files, &mut monitor_commands, &mut opaque, &mut HashSet::new());
        }
    }
    for rel in [".mcp.json", "mcp.json", ".github/mcp.json"] {
        if let Some(value) = read_default_component(rel, files, &mut opaque, &mut stdio_commands) {
            collect_in_memory_mcp_summary(&value, files, &mut mcp_names, &mut stdio_commands, &mut opaque);
        }
    }
    for rel in [".lsp.json", "lsp.json"].into_iter().chain(COPILOT_LSP_FILES) {
        if let Some(value) = read_default_component(rel, files, &mut opaque, &mut lsp_commands) {
            collect_lsp_commands(&value, files, &mut lsp_commands, &mut opaque, &mut HashSet::new());
        }
    }
    if let Some(value) = read_default_component("monitors/monitors.json", files, &mut opaque, &mut monitor_commands) {
        collect_monitor_commands(&value, files, &mut monitor_commands, &mut opaque, &mut HashSet::new());
    }
    let mut extensions = BTreeSet::new();
    for rel in COPILOT_EXTENSION_DIRS {
        collect_extensions(rel, files, &mut extensions, &mut opaque);
    }
    let mut declared = BTreeSet::new();
    for (_, manifest) in &manifests {
        manifest.get("extensions").into_iter().for_each(|value| declared_extension_dirs(value, &mut declared));
    }
    for raw in declared {
        let before = opaque.len();
        collect_extensions(&raw, files, &mut extensions, &mut opaque);
        // Outside the plugin or missing: listed by name, as Copilot CLI may still find it.
        if opaque.len() == before
            && !COPILOT_EXTENSION_DIRS.contains(&raw.trim_start_matches("./").trim_end_matches('/'))
        {
            opaque.insert(raw.clone(), None);
            extensions.insert(raw);
        }
    }
    if !monitor_commands.is_empty() {
        hook_harnesses.insert("claude".into());
    }
    for (label, bytes) in inline_hooks {
        hook_files.insert(label.clone());
        hook_contents.insert(label, bytes);
    }
    let mut referenced = BTreeSet::new();
    for bytes in hook_contents.values() {
        if let Ok(value) = parse_jsonc(&String::from_utf8_lossy(bytes)) {
            collect_hook_reference_paths(&value, &mut referenced);
        }
    }
    for rel in referenced {
        if hook_contents.contains_key(&rel) {
            continue;
        }
        if let Some(bytes) = files.read(&rel) {
            hook_contents.insert(rel, bytes);
        } else if let Some(digest) = files.digest(&rel) {
            opaque.insert(rel, Some(digest));
        }
    }
    let stdio_commands: Vec<String> = stdio_commands.into_iter().collect();
    let lsp_commands: Vec<String> = lsp_commands.into_iter().collect();
    let monitor_commands: Vec<String> = monitor_commands.into_iter().collect();
    let digests: Vec<(&str, &[u8])> =
        hook_contents.iter().map(|(rel, bytes)| (rel.as_str(), bytes.as_slice())).collect();
    let capability_hash = compute_capability_hash(&stdio_commands, &lsp_commands, &monitor_commands, &digests, &opaque);
    ExecutableCapabilities {
        mcp_names,
        stdio_commands,
        lsp_commands,
        monitor_commands,
        extensions: extensions.into_iter().collect(),
        hook_files: hook_files.into_iter().collect(),
        hook_harnesses,
        capability_hash,
    }
}

fn collect_in_memory_mcp_summary(
    val: &Value,
    files: &dyn PluginFiles,
    mcp_names: &mut BTreeSet<String>,
    stdio_commands: &mut BTreeSet<String>,
    opaque: &mut OpaqueFiles,
) {
    collect_in_memory_mcp_summary_inner(val, files, mcp_names, stdio_commands, opaque, &mut HashSet::new());
}

fn collect_in_memory_mcp_summary_inner(
    val: &Value,
    files: &dyn PluginFiles,
    mcp_names: &mut BTreeSet<String>,
    stdio_commands: &mut BTreeSet<String>,
    opaque: &mut OpaqueFiles,
    visited_files: &mut HashSet<String>,
) {
    match val {
        Value::String(rel) => {
            if !visited_files.insert(rel.trim().to_owned()) {
                return;
            }
            match read_component(rel, files, opaque) {
                Some(parsed) => {
                    collect_in_memory_mcp_summary_inner(
                        &parsed,
                        files,
                        mcp_names,
                        stdio_commands,
                        opaque,
                        visited_files,
                    );
                }
                None => {
                    stdio_commands.insert(rel.trim().to_owned());
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_in_memory_mcp_summary_inner(item, files, mcp_names, stdio_commands, opaque, visited_files);
            }
        }
        Value::Object(obj) => {
            let map = obj.get("mcpServers").or_else(|| obj.get("servers")).and_then(Value::as_object).unwrap_or(obj);
            for (name, entry) in map {
                let Some(srv_obj) = entry.as_object() else { continue };
                if srv_obj.get("command").is_none() && srv_obj.get("url").is_none() && srv_obj.get("httpUrl").is_none()
                {
                    continue;
                }
                mcp_names.insert(name.clone());
                // Claude Code runs it in a shell to get the request headers of a remote server.
                if let Some(helper) = srv_obj.get("headersHelper").filter(|helper| !helper.is_null()) {
                    stdio_commands.insert(format!("{name}: headersHelper {}", scalar_capability_value(helper)));
                }
                if let Some(cmd) =
                    srv_obj.get("command").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
                {
                    let args = extract_string_array(srv_obj.get("args"));
                    let env = srv_obj
                        .get("env")
                        .and_then(Value::as_object)
                        .into_iter()
                        .flatten()
                        .map(|(key, value)| format!("{}={}", key, scalar_capability_value(value)))
                        .collect::<Vec<_>>()
                        .join(" ");
                    let mut parts = vec![cmd.to_owned()];
                    parts.extend(args);
                    if !env.is_empty() {
                        parts.push(format!("env:{env}"));
                    }
                    let line = format!("{name}: {}", parts.join(" "));
                    stdio_commands.insert(line);
                }
            }
        }
        _ => {}
    }
}

/// `name: command args env:K=V` for each language server a `.lsp.json` file, a manifest's
/// `lspServers` value (an object, a path to such a file, or a list of either) declares.
fn collect_lsp_commands(
    val: &Value,
    files: &dyn PluginFiles,
    out: &mut BTreeSet<String>,
    opaque: &mut OpaqueFiles,
    visited_files: &mut HashSet<String>,
) {
    match val {
        Value::String(rel) => {
            if !visited_files.insert(rel.trim().to_owned()) {
                return;
            }
            match read_component(rel, files, opaque) {
                Some(parsed) => {
                    collect_lsp_commands(&parsed, files, out, opaque, visited_files);
                }
                None => {
                    out.insert(rel.trim().to_owned());
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_lsp_commands(item, files, out, opaque, visited_files);
            }
        }
        Value::Object(obj) => {
            if let Some(nested) = obj.get("lspServers") {
                collect_lsp_commands(nested, files, out, opaque, visited_files);
                return;
            }
            for (name, entry) in obj {
                let args = extract_string_array(entry.get("args"));
                let env = entry
                    .get("env")
                    .and_then(Value::as_object)
                    .into_iter()
                    .flatten()
                    .map(|(key, value)| format!("{}={}", key, scalar_capability_value(value)))
                    .collect::<Vec<_>>()
                    .join(" ");
                // Copilot CLI takes a script per shell instead of `command`.
                for (key, shell) in [("command", None), ("bash", Some("bash")), ("powershell", Some("powershell"))] {
                    let Some(cmd) = entry.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
                    else {
                        continue;
                    };
                    let mut parts: Vec<String> = shell.into_iter().chain([cmd]).map(str::to_owned).collect();
                    parts.extend(args.iter().cloned());
                    if !env.is_empty() {
                        parts.push(format!("env:{env}"));
                    }
                    out.insert(format!("{name}: {}", parts.join(" ")));
                }
            }
        }
        _ => {}
    }
}

/// `name: command` for each background monitor in a `monitors` list, or in the file it names.
fn collect_monitor_commands(
    val: &Value,
    files: &dyn PluginFiles,
    out: &mut BTreeSet<String>,
    opaque: &mut OpaqueFiles,
    visited_files: &mut HashSet<String>,
) {
    match val {
        Value::String(rel) => {
            if !visited_files.insert(rel.trim().to_owned()) {
                return;
            }
            match read_component(rel, files, opaque) {
                Some(parsed) => collect_monitor_commands(&parsed, files, out, opaque, visited_files),
                None => {
                    out.insert(rel.trim().to_owned());
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_monitor_commands(item, files, out, opaque, visited_files);
            }
        }
        Value::Object(obj) => {
            if let Some(command) = obj.get("command") {
                let name = obj.get("name").and_then(Value::as_str).unwrap_or("monitor");
                out.insert(format!("{name}: {}", scalar_capability_value(command)));
            }
        }
        _ => {}
    }
}

fn scalar_capability_value(value: &Value) -> String {
    match value {
        Value::String(value) => value.clone(),
        Value::Null => "null".into(),
        Value::Bool(value) => value.to_string(),
        Value::Number(value) => value.to_string(),
        _ => value.to_string(),
    }
}

const PLUGIN_ROOT_PLACEHOLDERS: [&str; 10] = [
    "${CLAUDE_PLUGIN_ROOT}",
    "${PLUGIN_ROOT}",
    "${COPILOT_PLUGIN_ROOT}",
    "${CURSOR_PLUGIN_ROOT}",
    "${extensionPath}",
    "$CLAUDE_PLUGIN_ROOT",
    "$PLUGIN_ROOT",
    "$COPILOT_PLUGIN_ROOT",
    "$CURSOR_PLUGIN_ROOT",
    "%CLAUDE_PLUGIN_ROOT%",
];

/// Maps a hook command token to a plugin-relative path, expanding plugin-root placeholders.
pub(super) fn hook_token_relative_path(token: &str) -> Option<String> {
    let mut clean: String = token.chars().filter(|c| !matches!(c, '\'' | '"' | '`' | ';' | ',' | '(' | ')')).collect();
    clean = clean.replace("${/}", "/").replace('\\', "/");
    for placeholder in PLUGIN_ROOT_PLACEHOLDERS {
        if let Some(rest) = clean.strip_prefix(placeholder) {
            clean = rest.trim_start_matches('/').to_owned();
            break;
        }
    }
    let rel = clean.trim_start_matches("./");
    (!rel.is_empty()
        && !rel.contains("://")
        && !rel.contains('$')
        && Path::new(rel).components().all(|c| matches!(c, Component::Normal(_))))
    .then(|| rel.to_owned())
}

fn collect_hook_reference_paths(value: &Value, out: &mut BTreeSet<String>) {
    match value {
        Value::String(raw) => {
            for token in raw.split(|c: char| c.is_ascii_whitespace() || c == '=') {
                if let Some(rel) = hook_token_relative_path(token) {
                    out.insert(rel);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_hook_reference_paths(item, out);
            }
        }
        Value::Object(map) => {
            for value in map.values() {
                collect_hook_reference_paths(value, out);
            }
        }
        _ => {}
    }
}
