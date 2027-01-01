//! The arguments, settings and messages handed to the process.

use super::history;
use crate::native::claude::cli::Start;
use serde_json::{Value, json};
use std::path::Path;

/// The CLI's user message for ACP content blocks, as the Agent SDK sends a prompt.
pub(super) fn user_message(prompt: &Value, uuid: &str, steer: bool) -> Value {
    let mut content = Vec::new();
    let mut context = Vec::new();
    for block in prompt.as_array().into_iter().flatten() {
        let s = |k: &str| block.get(k).and_then(Value::as_str).unwrap_or_default();
        match s("type") {
            "text" => content.push(json!({ "type": "text", "text": s("text") })),
            "resource_link" => content.push(json!({ "type": "text", "text": link(s("uri")) })),
            "resource" => {
                let r = block.get("resource").cloned().unwrap_or_default();
                let uri = r.get("uri").and_then(Value::as_str).unwrap_or_default();
                if let Some(blob) = r.get("blob").and_then(Value::as_str).filter(|b| !b.is_empty())
                    && r.get("mimeType").and_then(Value::as_str) == Some("application/pdf")
                {
                    let mut doc = json!({
                        "type": "document",
                        "source": { "type": "base64", "media_type": "application/pdf", "data": blob },
                    });
                    let decoded = crate::conversation::images::uri_path(uri);
                    if let Some(title) =
                        Path::new(&decoded).file_name().and_then(|n| n.to_str()).filter(|t| !t.is_empty())
                    {
                        doc["title"] = json!(title);
                    }
                    content.push(doc);
                } else if let Some(text) = r.get("text").and_then(Value::as_str) {
                    content.push(json!({ "type": "text", "text": link(uri) }));
                    context.push(
                        json!({ "type": "text", "text": format!("\n<context ref=\"{uri}\">\n{text}\n</context>") }),
                    );
                } else if !uri.is_empty() {
                    content.push(json!({ "type": "text", "text": link(uri) }));
                }
            }
            "image" if !s("data").is_empty() => content.push(json!({
                "type": "image", "source": { "type": "base64", "data": s("data"), "media_type": s("mimeType") },
            })),
            "image" if s("uri").starts_with("http") => {
                content.push(json!({ "type": "image", "source": { "type": "url", "url": s("uri") } }))
            }
            _ => {}
        }
    }
    content.extend(context);
    let _ = steer;
    json!({
        "type": "user",
        "uuid": uuid,
        "session_id": "",
        "parent_tool_use_id": Value::Null,
        "origin": { "kind": "human" },
        "message": { "role": "user", "content": content },
    })
}

/// A file reference as Claude Code's `@` mention.
fn link(uri: &str) -> String {
    match uri.strip_prefix("file://") {
        Some(path) => format!("[@{}]({uri})", path.rsplit('/').next().unwrap_or(path)),
        None => uri.to_owned(),
    }
}

/// A fresh message or session uuid; steers end with [`history::STEER_MARK`], others never.
pub(super) fn new_uuid(steer: bool) -> String {
    loop {
        let mut id = uuid::Uuid::new_v4().to_string();
        if steer {
            id.replace_range(id.len() - history::STEER_MARK.len().., history::STEER_MARK);
            return id;
        }
        if !id.ends_with(history::STEER_MARK) {
            return id;
        }
    }
}

pub(super) fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array).into_iter().flatten().filter_map(|s| s.as_str().map(str::to_owned)).collect()
}

pub(super) fn start_json(start: &Start) -> Value {
    match start {
        Start::New { id } => json!({ "new": id }),
        Start::Resume { id, at } => json!({ "resume": id, "at": at }),
        Start::Fork { from, id, at } => json!({ "fork": from, "id": id, "at": at }),
    }
}

pub(super) fn start_from_json(v: &Value) -> Option<Start> {
    let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
    if let Some(id) = s("new") {
        return Some(Start::New { id });
    }
    if let Some(id) = s("resume") {
        return Some(Start::Resume { id, at: s("at") });
    }
    Some(Start::Fork { from: s("fork")?, id: s("id")?, at: s("at") })
}

/// Writes `json` to a new file only this user can read (removed when the path is dropped).
pub(super) fn write_mcp_config(json: &str) -> std::io::Result<tempfile::TempPath> {
    let mut file = tempfile::Builder::new().prefix("openidea-mcp-").suffix(".json").tempfile()?;
    std::io::Write::write_all(&mut file, json.as_bytes())?;
    Ok(file.into_temp_path())
}

/// The servers switched off for the session (`_meta.openidea.mcpServersOff`) as Claude Code
/// permission rules that deny all of a server's tools (`mcp__<server>`), so a server of
/// Claude Code's own configuration stays off too.
/// Combines `skillOverrides` from `_meta.openidea.skills.claudeSettings` with memory
/// settings (`autoMemoryEnabled`, `claudeMdExcludes`, `instructionFiles`) into one `--settings` JSON.
pub(super) fn build_cli_settings(skills: Option<&Value>, memory: Option<&Value>) -> Option<String> {
    let mut root = skills
        .and_then(|s| s.get("claudeSettings"))
        .and_then(Value::as_str)
        .and_then(|raw| serde_json::from_str::<serde_json::Map<String, Value>>(raw).ok())
        .unwrap_or_default();

    if let Some(mem) = memory {
        if let Some(auto) = mem.get("claudeAutoMemory").and_then(Value::as_bool) {
            root.insert("autoMemoryEnabled".into(), json!(auto));
        }
        if let Some(excludes) = mem.get("claudeMdExcludes").and_then(Value::as_array) {
            let clean: Vec<Value> =
                excludes.iter().filter_map(Value::as_str).filter(|s| !s.is_empty()).map(|s| json!(s)).collect();
            if !clean.is_empty() {
                root.insert("claudeMdExcludes".into(), Value::Array(clean));
            }
        }
        if let Some(inst) = mem.get("claudeInstructionFiles").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            root.insert(
                "pluginConfigs".into(),
                json!({
                    "cc-plugin-agents-md@builtin": {
                        "options": { "instructionFiles": inst }
                    }
                }),
            );
        }
    }

    (!root.is_empty()).then(|| serde_json::to_string(&Value::Object(root)).expect("settings serialize"))
}

/// The session's `additionalDirectories`: the workspace's other roots.
pub(super) fn additional_dirs(params: &Value) -> Vec<String> {
    let dirs = params.get("additionalDirectories").and_then(Value::as_array);
    dirs.into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}

pub(super) fn mcp_off(params: &Value) -> Vec<String> {
    params
        .pointer("/_meta/openidea/mcpServersOff")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|name| {
            let name: String =
                name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
            format!("mcp__{name}")
        })
        .collect()
}

/// ACP `mcpServers` as Claude Code's `--mcp-config` JSON (`None` when there are none).
pub(super) fn mcp_config(params: &Value) -> Option<String> {
    let servers = params.get("mcpServers")?.as_array()?;
    let pairs = |v: Option<&Value>| -> serde_json::Map<String, Value> {
        v.and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|p| Some((p.get("name")?.as_str()?.to_owned(), p.get("value")?.clone())))
            .collect()
    };
    let mut out = serde_json::Map::new();
    for server in servers {
        let Some(name) = server.get("name").and_then(Value::as_str) else { continue };
        let entry = match server.get("type").and_then(Value::as_str) {
            Some(kind @ ("http" | "sse")) => {
                json!({ "type": kind, "url": server.get("url"), "headers": pairs(server.get("headers")) })
            }
            _ => json!({
                "command": server.get("command"),
                "args": server.get("args").cloned().unwrap_or_else(|| json!([])),
                "env": pairs(server.get("env")),
            }),
        };
        out.insert(name.to_owned(), entry);
    }
    (!out.is_empty()).then(|| json!({ "mcpServers": out }).to_string())
}

pub(super) fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}
