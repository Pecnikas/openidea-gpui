//! What the fuzz targets in `fuzz/` run, one function for each; the test replays their saved inputs.

/// Comments go, and what is left of a text without any is what it was.
pub fn jsonc(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    let stripped = crate::jsonc::strip(&text);
    let blanked = crate::jsonc::blank_comments(&text);
    assert_eq!(blanked.len(), text.len());
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
        assert_eq!(serde_json::from_str::<serde_json::Value>(&stripped).unwrap(), value);
        assert_eq!(blanked, text);
    }
}

/// A password of any text leaves nothing in the log: in the debug output of arguments, and in a line of YAML.
pub fn log_text(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    crate::redact::log_text(&text);
    let secret = format!("ZZ{text}ZZ");
    for line in [
        format!("run {:?} next", format!("password={secret}")),
        format!("run {:?} next", ["--password", secret.as_str()]),
        format!("Login {{ password: {secret:?}, next: 1 }}"),
        format!("password: {}", secret.replace(['\n', '\r'], " ")),
    ] {
        let logged = crate::redact::log_text(&line);
        assert!(!logged.contains("ZZ"), "{line:?} became {logged:?}");
    }
}

#[cfg(test)]
#[path = "../../../fuzz/replay.rs"]
mod replay;

#[test]
fn saved_inputs_are_read() {
    replay::replay(&[("jsonc", jsonc), ("log_text", log_text)]);
}
