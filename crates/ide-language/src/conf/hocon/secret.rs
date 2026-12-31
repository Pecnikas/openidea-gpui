//! Which values are shown outside the editor. Passwords and tokens are not.

use super::parse::{Part, Value};

/// The most characters of a value shown in a hint.
const MAX_SHOWN: usize = 80;

/// Whether a key or an environment variable of this name holds a secret.
pub fn is_secret(name: &str) -> bool {
    let plain: String = name.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    let holds = [
        "password",
        "passwd",
        "passphrase",
        "secret",
        "token",
        "credential",
        "apikey",
        "accesskey",
        "privatekey",
        "encryptionkey",
        "signingkey",
        "signature",
    ];
    holds.iter().any(|w| plain.contains(w)) || plain.ends_with("pwd") || plain.ends_with("pass")
}

/// A URL with a password, or a connection string that names one.
fn carries_secret(text: &str) -> bool {
    let user_info = text
        .split_once("://")
        .is_some_and(|(_, rest)| rest.split(['/', '?']).next().is_some_and(|authority| authority.contains('@')));
    user_info || text.split(['?', '&', ';', ' ']).any(|p| p.split_once('=').is_some_and(|(k, _)| is_secret(k)))
}

/// The value of the key `path` on one line, for a hint; `None` when it is an object or list, or must not be shown.
pub(crate) fn shown<S: AsRef<str>>(path: &[S], value: &Value, text: &str) -> Option<String> {
    if path.iter().any(|s| is_secret(s.as_ref())) {
        return None;
    }
    if value.parts.iter().any(|p| matches!(p, Part::Object(_) | Part::Array(_))) {
        return None;
    }
    let raw = value.span.of(text);
    if carries_secret(raw) {
        return None;
    }
    let line = raw.lines().next().unwrap_or_default().trim_end();
    let cut = line.char_indices().nth(MAX_SHOWN).map(|(i, _)| i);
    match cut {
        Some(cut) => Some(format!("{}…", &line[..cut])),
        None if line.len() < raw.len() => Some(format!("{line}…")),
        None => Some(line.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_secrets() {
        for name in ["password", "db-password", "DB_PASS", "apiKey", "api-key", "jwt.secret", "ACCESS_TOKEN", "pwd"] {
            assert!(is_secret(name), "{name}");
        }
        for name in ["user", "key", "compass-heading", "port", "passive-mode", "key-store"] {
            assert!(!is_secret(name), "{name}");
        }
    }

    #[test]
    fn connection_strings_with_a_password_are_secret() {
        assert!(carries_secret("jdbc:postgresql://localhost/shop?user=a&password=b"));
        assert!(carries_secret("amqp://guest:guest@localhost:5672"));
        assert!(carries_secret("Server=db;User=a;Password=b"));
        assert!(!carries_secret("jdbc:postgresql://localhost:5432/shop"));
        assert!(!carries_secret("mailto:a@b.example"));
    }
}
