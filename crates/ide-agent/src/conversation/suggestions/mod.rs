//! The next messages an agent suggests.

#[cfg(test)]
mod tests;

use serde_json::Value;

const MAX_PROMPT_SUGGESTIONS: usize = 5;

/// Extracts plain-text prompt suggestions from an ACP `prompt_suggestions_update` payload.
pub(crate) fn prompt_suggestions_of(update: &Value) -> Vec<String> {
    let Some(items) = update.get("suggestions").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let Some(blocks) = item.get("prompt").and_then(Value::as_array) else {
            continue;
        };
        let mut text = String::new();
        for block in blocks {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(s) = block.get("text").and_then(Value::as_str) {
                        text.push_str(s);
                    }
                }
                Some("resource_link") => {
                    let label = block
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| block.get("uri").and_then(Value::as_str).and_then(|u| u.rsplit('/').next()));
                    if let Some(label) = label {
                        if !text.is_empty() && !text.ends_with(char::is_whitespace) {
                            text.push(' ');
                        }
                        text.push('@');
                        text.push_str(label.trim());
                    }
                }
                _ => {}
            }
        }
        let trimmed = text.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing| existing == trimmed) {
            out.push(trimmed.to_owned());
            if out.len() >= MAX_PROMPT_SUGGESTIONS {
                break;
            }
        }
    }
    out
}
