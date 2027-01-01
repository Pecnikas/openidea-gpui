//! A message as ACP content blocks, with its files and editor context.

use crate::conversation::images;
use crate::model::{AgentPrompt, EditorContext};
use crate::task::Task;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;

/// Small UTF-8 referenced files up to this size are embedded in the prompt when the agent
/// requests `embeddedContext`. Larger files (CSVs, Markdown, logs, large sources) are sent as
/// `resource_link` references with `mimeType` and `size` so coding agents inspect them on demand.
const MAX_EMBED: u64 = 32 * 1024;

/// Maximum audio file size inlined as an ACP `audio` block when `promptCapabilities.audio` is advertised.
const MAX_AUDIO_INLINE_BYTES: u64 = 10 * 1024 * 1024;

/// Maximum PDF size inlined as an ACP `resource` blob when native document support is advertised;
/// larger PDFs stay `resource_link` so agent tools can paginate them on disk.
const MAX_DOCUMENT_INLINE_BYTES: u64 = 10 * 1024 * 1024;

impl Task {
    pub(super) async fn editor_note(&self, prompt: &AgentPrompt) -> Option<String> {
        let editor = prompt_editor(prompt)?;
        // Tasks saved before per-task roots have none: they ran in the backend's project.
        let (cwd, root) = {
            let s = self.state.lock();
            if s.active_scheduled_turn.is_some() || s.task.automation.is_some() {
                return None;
            }
            (
                s.task.cwd.0.clone(),
                s.task
                    .project_root
                    .as_ref()
                    .map(|r| r.0.clone())
                    .unwrap_or_else(|| self.shared.paths.project_root.clone()),
            )
        };
        // Looking up attached projects and checking a worktree can both touch the filesystem.
        let roots = self.shared.workspace_roots.read().clone();
        tokio::task::spawn_blocking(move || {
            let path = &editor.path.0;
            let known = path.starts_with(&cwd)
                || path.starts_with(&root)
                || roots.is_some_and(|hook| hook().iter().any(|r| path.starts_with(r)));
            known.then(|| editor_context_text(&editor, &cwd, Some(&root)))
        })
        .await
        .ok()
        .flatten()
    }
}

/// The prompt trimmed, or `None` when there is nothing to send.
pub(crate) fn clean(mut prompt: AgentPrompt) -> Option<AgentPrompt> {
    prompt.text = prompt.text.trim().to_owned();
    (!prompt.text.is_empty() || !prompt.images.is_empty() || !prompt.files.is_empty()).then_some(prompt)
}

/// Capability flags that govern inline file encoding for a connected agent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PrepareOptions {
    pub(crate) embedded: bool,
    pub(crate) audio: bool,
    pub(crate) documents: bool,
}

/// Inline representation prepared for a referenced file when the agent supports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PreparedInline {
    Text(String),
    Audio { mime_type: &'static str, data: String },
    Blob { mime_type: &'static str, data: String },
}

/// On-disk metadata and optional inline payload gathered for a referenced file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PreparedFile {
    pub(crate) inline: Option<PreparedInline>,
    pub(crate) mime_type: Option<&'static str>,
    pub(crate) size: Option<u64>,
}

/// ACP content blocks, with text and inline images in prompt order. File references and
/// attachments without an inline label follow the prompt.
pub(crate) fn blocks(prompt: &AgentPrompt, prepared: &[PreparedFile], editor: Option<String>) -> Vec<Value> {
    let mut out = Vec::new();
    let mut inline: HashMap<_, _> =
        prompt.images.iter().filter_map(|image| Some((image.inline_number?, image))).collect();
    let mut start = 0;
    const LABEL: &str = "[Image #";
    if !inline.is_empty() {
        for (at, _) in prompt.text.match_indices(LABEL) {
            let digits_start = at + LABEL.len();
            let tail = &prompt.text[digits_start..];
            let count = tail.bytes().take(10).take_while(u8::is_ascii_digit).count();
            if tail.starts_with('0') || tail.as_bytes().get(count) != Some(&b']') {
                continue;
            }
            let Ok(number) = tail[..count].parse::<u32>() else { continue };
            let Some(image) = inline.remove(&number) else { continue };
            if at > start {
                out.push(json!({ "type": "text", "text": &prompt.text[start..at] }));
            }
            let mut block = images::content(image);
            block["_meta"] = json!({ "openideaImageNumber": number });
            out.push(block);
            start = digits_start + count + 1;
        }
    }
    if start < prompt.text.len() {
        out.push(json!({ "type": "text", "text": &prompt.text[start..] }));
    }
    // After the message, so the agent reads the question first and the hint as its setting.
    if let Some(text) = editor {
        out.push(json!({
            "type": "text",
            "text": format!("<ide-context>\n{text}\n</ide-context>"),
            "_meta": { "openidea": { "editorContext": true } },
        }));
    }
    for (i, f) in prompt.files.iter().enumerate() {
        let uri = file_uri(&f.0);
        let file = prepared.get(i);
        let mime_type = match file {
            Some(p) => p.mime_type,
            None => mime_type_for_path(&f.0),
        };
        out.push(match file.and_then(|p| p.inline.as_ref()) {
            Some(PreparedInline::Text(text)) => {
                let mut resource = json!({ "uri": uri, "text": text });
                if let Some(mime) = mime_type {
                    resource["mimeType"] = json!(mime);
                }
                json!({ "type": "resource", "resource": resource })
            }
            Some(PreparedInline::Audio { mime_type, data }) => {
                json!({ "type": "audio", "mimeType": mime_type, "data": data })
            }
            Some(PreparedInline::Blob { mime_type, data }) => {
                json!({ "type": "resource", "resource": { "uri": uri, "mimeType": mime_type, "blob": data } })
            }
            None => {
                let mut link = json!({ "type": "resource_link", "uri": uri, "name": file_name(&f.0) });
                if let Some(mime) = mime_type {
                    link["mimeType"] = json!(mime);
                }
                if let Some(size) = file.and_then(|p| p.size) {
                    link["size"] = json!(size);
                }
                link
            }
        });
    }
    out.extend(prompt.images.iter().filter(|i| i.inline_number.is_none()).map(images::content));
    out
}

/// Leave slash commands alone. A path such as `/tmp/x.rs` is not a command.
pub(crate) fn prompt_editor(prompt: &AgentPrompt) -> Option<EditorContext> {
    let editor = prompt.editor.as_ref()?;
    if editor.path.0.components().any(|c| c == std::path::Component::ParentDir) {
        return None;
    }
    let first = prompt.text.split_whitespace().next().unwrap_or_default();
    let command = first.strip_prefix('/').is_some_and(|word| {
        word.starts_with(|c: char| c.is_ascii_alphabetic())
            && word.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '.' | '-'))
    });
    (!command).then(|| editor.clone())
}

/// What the `<ide-context>` block says about the open file. The path is the one the agent
/// can use from its working folder: a task in a worktree works on a copy of the project, so
/// the file is named by its place in that copy, and when the copy lacks it the project's
/// file is named with a note, so the agent doesn't look for it in the worktree.
pub(crate) fn editor_context_text(editor: &EditorContext, cwd: &Path, project_root: Option<&Path>) -> String {
    let shown = |p: &Path| ide_core::ipc_path::to_ipc(p);
    let path = &editor.path.0;
    let place = if let Ok(rel) = path.strip_prefix(cwd) {
        shown(rel)
    } else if let Some(rel) = project_root.and_then(|root| path.strip_prefix(root).ok()) {
        if cwd.join(rel).is_file() { shown(rel) } else { format!("{} (in the main checkout)", shown(rel)) }
    } else {
        shown(path)
    };
    // The path is text a repository's author chose: it must not end the block or start a line.
    let place: String = place
        .chars()
        .flat_map(|c| match c {
            '<' => "&lt;".chars().collect::<Vec<_>>(),
            '>' => "&gt;".chars().collect(),
            '&' => "&amp;".chars().collect(),
            c if c.is_control() => vec!['\u{FFFD}'],
            c => vec![c],
        })
        .collect();
    let dirty = if editor.dirty { " (unsaved changes)" } else { "" };
    if editor.visible {
        format!("The user has {place} open in the editor{dirty}.")
    } else {
        format!("The user last had {place} open in the editor{dirty}; another tab is shown now.")
    }
}

/// MIME type inferred from a path's extension for ACP `resource_link` / `resource` metadata.
pub(crate) fn mime_type_for_path(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        // Documents
        "pdf" => "application/pdf",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "odt" => "application/vnd.oasis.opendocument.text",
        "rtf" => "application/rtf",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        // Structured & plain text
        "md" | "markdown" | "mdx" => "text/markdown",
        "csv" => "text/csv",
        "tsv" => "text/tab-separated-values",
        "txt" | "log" => "text/plain",
        "json" | "jsonc" | "jsonl" => "application/json",
        "xml" => "application/xml",
        "yaml" | "yml" => "application/yaml",
        "toml" => "application/toml",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "sql" => "application/sql",
        // Source code
        "rs" => "text/x-rust",
        "ts" | "tsx" => "text/typescript",
        "js" | "jsx" | "mjs" | "cjs" => "text/javascript",
        "py" => "text/x-python",
        "java" => "text/x-java-source",
        "kt" | "kts" => "text/x-kotlin",
        "go" => "text/x-go",
        "c" | "h" => "text/x-c",
        "cpp" | "cc" | "cxx" | "hpp" => "text/x-c++",
        "cs" => "text/x-csharp",
        "rb" => "text/x-ruby",
        "php" => "text/x-php",
        "swift" => "text/x-swift",
        "sh" | "bash" | "zsh" => "text/x-shellscript",
        // Images
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "avif" => "image/avif",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "tif" | "tiff" => "image/tiff",
        "ico" => "image/x-icon",
        // Audio
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "ogg" | "oga" => "audio/ogg",
        "opus" => "audio/opus",
        "flac" => "audio/flac",
        "weba" => "audio/webm",
        // Video
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "avi" => "video/x-msvideo",
        // Archives
        "zip" => "application/zip",
        "gz" => "application/gzip",
        "tar" => "application/x-tar",
        "7z" => "application/x-7z-compressed",
        _ => return None,
    })
}

fn is_non_text_mime(mime: &str) -> bool {
    mime == "application/pdf"
        || mime == "application/msword"
        || mime == "application/rtf"
        || mime == "application/zip"
        || mime == "application/gzip"
        || mime == "application/x-tar"
        || mime == "application/x-7z-compressed"
        || mime.starts_with("application/vnd.")
        || (mime.starts_with("image/") && mime != "image/svg+xml")
        || mime.starts_with("audio/")
        || mime.starts_with("video/")
}

/// Metadata (MIME type, size) and capability-gated inline representation for a referenced file.
pub(crate) fn prepare_file(path: &Path, options: PrepareOptions) -> PreparedFile {
    let mime_type = mime_type_for_path(path);
    let Ok(meta) = std::fs::metadata(path) else {
        return PreparedFile { inline: None, mime_type, size: None };
    };
    if !meta.is_file() {
        return PreparedFile { inline: None, mime_type: None, size: None };
    }
    let size = Some(meta.len());
    let inline = if options.audio
        && let Some(mime) = mime_type.filter(|m| m.starts_with("audio/"))
        && meta.len() <= MAX_AUDIO_INLINE_BYTES
    {
        std::fs::read(path).ok().filter(|b| !b.is_empty()).map(|bytes| PreparedInline::Audio {
            mime_type: mime,
            data: base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bytes),
        })
    } else if options.documents && mime_type == Some("application/pdf") && meta.len() <= MAX_DOCUMENT_INLINE_BYTES {
        std::fs::read(path).ok().filter(|b| !b.is_empty()).map(|bytes| PreparedInline::Blob {
            mime_type: "application/pdf",
            data: base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bytes),
        })
    } else if options.embedded && meta.len() <= MAX_EMBED && !mime_type.is_some_and(is_non_text_mime) {
        std::fs::read(path).ok().and_then(|bytes| String::from_utf8(bytes).ok()).map(PreparedInline::Text)
    } else {
        None
    };
    PreparedFile { inline, mime_type, size }
}

pub(in crate::task) fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned())
}

/// `file://` URI of an absolute path, percent-encoded.
pub(crate) fn file_uri(path: &Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    let mut out = String::from(if s.starts_with('/') { "file://" } else { "file:///" });
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~:".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
