//! Takes secrets out of text that leaves the machine: reports to plugin authors, the log file.

use std::ops::Range;

/// The target of log records that carry the text of another program or its arguments, which may hold anything: source
/// code, prompts, passwords. The app's log file leaves them out unless `RUST_LOG` asks for them.
pub const PROGRAM_OUTPUT: &str = "program_output";

/// Warns that something failed, and says with the target [`PROGRAM_OUTPUT`] what the other program said about it: the
/// log file has the first and not the second. `warn_with_output!(what it said, "git status of {}", root.display())`
#[macro_export]
macro_rules! warn_with_output {
    ($said:expr, $($what:tt)+) => {{
        tracing::warn!($($what)+);
        tracing::warn!(target: $crate::redact::PROGRAM_OUTPUT, "{}: {}", format_args!($($what)+), $said);
    }};
}

/// Names whose value (`name=value`, `name: value`, `--name value`) is secret, in lower case; a part of a longer name counts.
const SECRET_NAMES: [&str; 13] = [
    "password",
    "passwd",
    "passphrase",
    "_pass",
    "secret",
    "token",
    "api_key",
    "apikey",
    "private_key",
    "privatekey",
    "access_key",
    "accesskey",
    "signature",
];

/// Files that errors and backtraces name with a position: `secrets.rs:317:9` is no secret.
const SOURCE_EXTENSIONS: [&str; 8] = ["rs", "json", "toml", "yaml", "yml", "java", "kt", "ts"];

/// What stands before the value of the file in serde's errors: `invalid type: string "…", expected …`.
const QUOTING_ERRORS: [&str; 2] = ["invalid type: string \"", "invalid value: string \""];

/// `text` as the app's log file holds it, which people paste into public issues: without [`secrets`], the values of
/// passwords and tokens, and what parsers quote from a file.
pub fn log_text(text: &str) -> String {
    let text = secrets(&crate::output_encoding::strip_ansi(text));
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        if !quotes_source(line) {
            out.push_str(&named_secrets(&quoted_value(line)));
        }
    }
    out
}

/// The excerpt in an error of the `toml` crate: `  |`, `3 | password = "…"`, `  |     ^`.
fn quotes_source(line: &str) -> bool {
    let rest = line.trim_start_matches(|c: char| c == ' ' || c.is_ascii_digit());
    line.starts_with(|c: char| c == ' ' || c.is_ascii_digit()) && rest.starts_with('|')
}

fn quoted_value(line: &str) -> String {
    let first = QUOTING_ERRORS.iter().filter_map(|error| Some((line.find(error)? + error.len(), *error))).min();
    let Some((at, _)) = first else { return line.to_owned() };
    let after = line[at..].rfind("\", expected").map_or("\"\n", |end| &line[at + end..]);
    format!("{}<REDACTED>{after}", &line[..at])
}

/// A quotation mark, and how many backslashes stand before it: two levels of debug output make `"` into `\\\"`.
#[derive(Clone, Copy)]
struct Quote {
    mark: char,
    escapes: usize,
}

impl Quote {
    /// The mark at the start of `text`.
    fn opening(text: &str) -> Option<Self> {
        let marked = text.trim_start_matches('\\');
        let mark = marked.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        Some(Self { mark, escapes: text.len() - marked.len() })
    }

    /// The mark `text` ends with.
    fn before(text: &str) -> Option<Self> {
        let mark = text.chars().next_back().filter(|c| matches!(c, '"' | '\''))?;
        Some(Self { mark, escapes: backslashes_before(text, text.len() - 1) })
    }

    fn len(self) -> usize {
        self.escapes + 1
    }

    /// Where in `text`, which follows the mark, the one that closes it is, with its backslashes.
    fn closing(self, text: &str) -> Option<Range<usize>> {
        text.match_indices(self.mark).find_map(|(at, _)| {
            let escapes = backslashes_before(text, at);
            let closes = if self.escapes == 0 { escapes.is_multiple_of(2) } else { escapes <= self.escapes };
            closes.then(|| at - escapes.min(self.escapes)..at + 1)
        })
    }
}

fn backslashes_before(text: &str, at: usize) -> usize {
    text.as_bytes()[..at].iter().rev().take_while(|b| **b == b'\\').count()
}

/// The values of secret names: `password=x`, `password: x`, `--password x`, `"--password", "x"`.
fn named_secrets(line: &str) -> String {
    let is_name = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.');
    let mut out = String::with_capacity(line.len());
    let (mut done, mut at) = (0, 0);
    while let Some(start) = line[at..].find(is_name).map(|found| at + found) {
        at = line[start..].find(|c| !is_name(c)).map_or(line.len(), |length| start + length);
        let name = line[start..at].to_ascii_lowercase().replace('-', "_");
        if !SECRET_NAMES.iter().any(|secret| name.contains(secret)) {
            continue;
        }
        if has_position(&name, &line[at..]) || counts_tokens(&name, &line[at..]) {
            continue;
        }
        let Some(value) = value_after(line, start, at) else { continue };
        out.push_str(&line[done..value.start]);
        out.push_str("<REDACTED>");
        (done, at) = (value.end, value.end);
    }
    out.push_str(&line[done..]);
    out
}

/// A source file with its line and column after it. Both are required: `password: 123456` has one number.
fn has_position(name: &str, after: &str) -> bool {
    let number = |text: &str| text.bytes().take_while(u8::is_ascii_digit).count();
    let extension = name.rsplit_once('.').map(|(_, extension)| extension);
    let Some(line) = after.strip_prefix(':') else { return false };
    let digits = number(line);
    extension.is_some_and(|e| SOURCE_EXTENSIONS.contains(&e))
        && digits > 0
        && line[digits..].strip_prefix(':').is_some_and(|column| number(column) > 0)
}

/// How many tokens a model may use or has used: `"max_tokens":4096`, `input_tokens=12`.
fn counts_tokens(name: &str, after: &str) -> bool {
    let value = after.trim_start_matches(['"', '\\', ' ']);
    let Some(value) = value.strip_prefix([':', '=']).map(|value| value.trim_start_matches(' ')) else { return false };
    let rest = value.trim_start_matches(|c: char| c.is_ascii_digit());
    name.ends_with("_tokens") && rest.len() < value.len() && rest.chars().next().is_none_or(|c| " ,}])\n".contains(c))
}

/// What follows the secret name at `start..end` of `line` and is to be hidden; the blanks after a `=` go with it.
fn value_after(line: &str, start: usize, end: usize) -> Option<Range<usize>> {
    let after = line[end..].trim_start_matches(['"', '\'', '\\']);
    let name_closed = after.len() < line.len() - end;
    let place = |rest: &str| line.len() - rest.len();
    let sign = after.trim_start_matches(' ');
    let yaml = sign.starts_with(':');
    let (from, value) = if let Some(value) = sign.strip_prefix('=') {
        (place(value), value.trim_start_matches([' ', '=']))
    } else if yaml && !sign.starts_with("::") && !line[..start].ends_with("::") {
        let value = sign[1..].trim_start_matches([' ', '=']);
        (place(value), value)
    } else if line[start..].starts_with('-') {
        // The value is the next argument, unless that is a flag.
        let value = after.strip_prefix(',').unwrap_or(after).trim_start_matches(' ');
        let flag = value.trim_start_matches(['"', '\'', '\\']).starts_with('-');
        if flag || !line[..place(value)].ends_with(' ') {
            return None;
        }
        (place(value), value)
    } else {
        return None;
    };
    let inner = value.strip_prefix("Some(").unwrap_or(value);
    // `password="a b"`, or the whole argument in quotes: `"-Dpassword=a b"`.
    let around = Quote::before(&line[..start]).filter(|_| !name_closed);
    let length = if let Some(quote) = Quote::opening(inner) {
        let opened = value.len() - inner.len() + quote.len();
        quote.closing(&value[opened..]).map(|mark| opened + mark.end)
    } else if let Some(quote) = around {
        quote.closing(value).map(|mark| mark.start)
    } else if yaml {
        None
    } else {
        value.find(|c: char| c.is_whitespace() || matches!(c, '&' | ',' | ';' | ')'))
    };
    let length = length.unwrap_or(value.trim_end().len());
    (length > 0).then(|| from..place(value) + length)
}

/// `input` without authorization headers, credentials in URLs, bearer tokens and the keys of well-known services.
pub fn secrets(input: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    for line in input.split('\n') {
        let line = auth_header(line);
        let line = url_credentials(&line);
        let line = bearer_and_tokens(&line);
        lines.push(line);
    }
    lines.join("\n")
}

fn auth_header(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    for header in ["authorization:", "proxy-authorization:", "x-api-key:"] {
        if let Some(pos) = lower.find(header) {
            let mut out = line[..pos + header.len()].to_owned();
            out.push_str(" <REDACTED>");
            return out;
        }
    }
    line.to_owned()
}

fn url_credentials(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(idx) = rest.find("://") {
        out.push_str(&rest[..idx + 3]);
        rest = &rest[idx + 3..];
        let ends = |c: char| c.is_whitespace() || matches!(c, '/' | '"' | '\'' | ')' | ']');
        let authority_end = rest.find(ends).unwrap_or(rest.len());
        let authority = &rest[..authority_end];
        if let Some(at) = authority.rfind('@') {
            out.push_str("<REDACTED>@");
            out.push_str(&rest[at + 1..authority_end]);
            rest = &rest[authority_end..];
        }
    }
    out.push_str(rest);
    out
}

fn bearer_and_tokens(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &line[i..];
        let at_word_start = i == 0 || !line[..i].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_');
        if at_word_start {
            // `Bearer <token>` (case-insensitive)
            if rest.len() > 7 && rest.as_bytes()[..7].eq_ignore_ascii_case(b"bearer ") {
                let after = &rest[7..];
                let ws = after.bytes().take_while(|b| *b == b' ').count();
                let tok_len = after[ws..].bytes().take_while(|b| is_token_byte(*b)).count();
                if tok_len >= 8 {
                    out.push_str(&rest[..7 + ws]);
                    out.push_str("<REDACTED>");
                    i += 7 + ws + tok_len;
                    continue;
                }
            }
            // Known API / GitHub token prefixes
            if let Some(prefix) =
                ["github_pat_", "ghp_", "gho_", "ghu_", "ghs_", "ghr_", "sk-"].iter().find(|p| rest.starts_with(**p))
            {
                let tok_len = rest.bytes().take_while(|b| is_token_byte(*b)).count();
                if tok_len >= prefix.len() + 10 {
                    out.push_str("<REDACTED>");
                    i += tok_len;
                    continue;
                }
            }
        }
        let Some(ch) = rest.chars().next() else { break };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn is_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'+' | b'/' | b'=')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_holds_no_credentials() {
        for (text, logged) in [
            ("fetch of https://me:hunter2@host/r.git failed", "fetch of https://<REDACTED>@host/r.git failed"),
            ("Authorization: Basic aHVudGVyMg==", "Authorization: <REDACTED>"),
            ("got sk-ant-0123456789abcdef", "got <REDACTED>"),
            ("mvn -Ddb.password=hunter2 -q verify", "mvn -Ddb.password=<REDACTED> -q verify"),
            ("GET /x?access_token=hunter2&page=2", "GET /x?access_token=<REDACTED>&page=2"),
            ("API-KEY = \"hunter 2\", next", "API-KEY =<REDACTED>, next"),
            ("token='hunter2", "token=<REDACTED>"),
            ("+ export DB_PASS=hunter2", "+ export DB_PASS=<REDACTED>"),
            ("AWS_SECRET_ACCESS_KEY=hunter2 privateKey=x", "AWS_SECRET_ACCESS_KEY=<REDACTED> privateKey=<REDACTED>"),
            ("token=", "token="),
            ("total_ms=12 path=/a/b", "total_ms=12 path=/a/b"),
            ("пароль password=ёж", "пароль password=<REDACTED>"),
            ("\x1b[31mred\x1b[0m", "red"),
            ("  password: hunter 2, or so\n  user: me\n", "  password: <REDACTED>\n  user: me\n"),
            ("login --password hunter2 --verbose", "login --password <REDACTED> --verbose"),
            ("login --password-stdin --verbose", "login --password-stdin --verbose"),
            ("login --token -v", "login --token -v"),
            ("WARN ide_host::secrets: the store is locked", "WARN ide_host::secrets: the store is locked"),
            ("ide::token::refresh failed", "ide::token::refresh failed"),
            ("the password is wrong", "the password is wrong"),
        ] {
            assert_eq!(log_text(text), logged);
        }
    }

    /// Without the position of a panic or the reason of a failure the log is of no use.
    #[test]
    fn the_log_keeps_what_is_no_secret() {
        for text in [
            "ERROR panic: thread 'main' panicked at crates/ide-ssh/src/secrets.rs:317:9:",
            "             at /x/tokio-util-0.7.13/src/sync/cancellation_token.rs:292:9",
            "cannot parse agent-secrets.json:3:14: expected a comma",
            r#"{"max_tokens":4096,"model":"m","error":"overloaded"}"#,
            r#"{\"input_tokens\": 12}"#,
            "input_tokens=12 output_tokens=7",
            "WARN ide_ssh::secrets: no credential store: locked",
            "credential store: cannot read an entry (me@host): locked",
            "credential store: could not forget an entry (proxy-password): locked",
            "credential store: could not remove a file (/d/saved-passwords.json): denied",
            "credential store: the list of entries (/d/saved-passwords.json): damaged; moved to /d/old",
            "credential store: an entry does not fit and is forgotten (github-token): too long",
            "credential store: could not move an entry there (github-token): locked",
            "could not check ssh-passwords.json for old credentials: denied",
            "a password is not in the credential store: locked",
            "the single sign-on is not in the credential store: locked",
            "cannot tell whether an SSH password is saved, the question failed: closed",
            "a plugin's value (api_key) is kept in the plugin's data directory: locked",
            "a plugin's value (acme.ai/token): locked",
            "agent settings: API_TOKEN is kept in the file (/d/agent-secrets.json): locked",
        ] {
            assert_eq!(log_text(text), text);
        }
        for text in [
            "password: 123456",
            "password:123456:7",
            "db.password:123456:7",
            "secrets.rs: hunter2",
            "secret.json:123456",
            "passwords: 1, 2",
            "tokens: 123456",
            "max_tokens: hunter2",
            "max_tokens: 12hunter2",
            r#"{"access_token":123456}"#,
        ] {
            let logged = log_text(text);
            assert!(
                !logged.contains("hunter2") && !logged.contains("123456") && logged.contains("<REDACTED>"),
                "{logged}"
            );
        }
    }

    #[test]
    fn the_log_holds_nothing_a_parser_quotes() {
        let error = "settings.toml is not valid: TOML parse error at line 1, column 8\n  |\n1 | login = hunter2\n  |         ^\nexpected a value\n";
        assert_eq!(
            log_text(error),
            "settings.toml is not valid: TOML parse error at line 1, column 8\nexpected a value\n"
        );
        assert_eq!(
            log_text("invalid type: string \"a \"hunter2\"\", expected u16 at line 1\n"),
            "invalid type: string \"<REDACTED>\", expected u16 at line 1\n"
        );
    }

    /// Every form a secret is written in, as programs, shells and Rust's debug output write it.
    #[test]
    fn a_secret_goes_whole() {
        for form in [
            r#"password="hunter2 x" next"#,
            r#"password="a\"hunter2 x" next"#,
            r#"password = 'hunter2 x' next"#,
            r#""password"="hunter2 x" next"#,
            r#"'api-key' = 'hunter2 x' next"#,
            r#""mvn" "-Ddb.password=hunter2 x" "next""#,
            r#"args: ["--token=\"hunter2 x\"", "next"]"#,
            r#"a "{\"q\": \"token=\\\"hunter2 x\\\"\"}" next"#,
            r#"password=Some("hunter2 x") next"#,
            r#"Login { password: "hunter2 x", next: 1 }"#,
            r#"Login { token: Some("hunter2 x"), next: 1 }"#,
            r#"{"password":"hunter2 x","next":1}"#,
            r#""password: hunter2 x" next"#,
            r#"token := "hunter2 x" next"#,
            r#"mvn --password "hunter2 x" next"#,
            r#""mvn" "--api-key" "hunter2 x" "next""#,
            r#"["--token", "hunter2 x", "next"]"#,
            r#""[\"--token\", \"hunter2 x\", \"next\"]""#,
            r#"invalid value: string "hunter2 x", expected a, invalid type: string "b", expected c, next"#,
        ] {
            let logged = log_text(form);
            assert!(!logged.contains("hunter2") && !logged.contains(" x"), "{form} became {logged}");
            assert!(logged.contains("next"), "{form} became {logged}");
        }
        assert_eq!(log_text("Bearer abc~hunter2~x next"), "Bearer <REDACTED> next");
    }

    #[test]
    fn a_long_line_takes_linear_time() {
        for part in [
            "a://",
            "token=",
            "token=\"",
            "token: ",
            "--token ",
            "token ",
            "bearer ",
            "password=\\\"",
            "=",
            "\"",
            "sk-",
            "\\",
        ] {
            let text = part.repeat(1_000_000 / part.len());
            let started = std::time::Instant::now();
            log_text(&text);
            assert!(started.elapsed().as_secs() < 10, "{part:?}: {:?}", started.elapsed());
        }
    }

    /// A command's arguments reach the log as Rust's debug output, also of a list in a list.
    #[test]
    fn debug_output_of_any_depth_hides_the_secret() {
        const PARTS: [&str; 9] = ["a", "hunter2", "x y", "\"", "\\", "'", "é", ",", "&"];
        let mut seed = 5u64;
        let mut below = |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        for _ in 0..5_000 {
            let middle: String = (0..below(5)).map(|_| PARTS[below(PARTS.len())]).collect();
            let secret = format!("ZZ{middle}ZZ");
            let name = ["password", "-Ddb.password", "--api-key"][below(3)];
            let sign = ["=", ": "][below(2)];
            let mut text = match below(3) {
                0 => format!("{:?}", format!("{name}{sign}{secret}")),
                1 => format!("{name}{sign}{secret:?}"),
                _ => format!("{:?}", ["--password", secret.as_str()]),
            };
            for _ in 0..below(3) {
                text = format!("{:?}", [text.as_str(), "next"]);
            }
            let logged = log_text(&format!("run {text} next"));
            assert!(!logged.contains("ZZ") && logged.ends_with(" next"), "{text} became {logged}");
        }
    }
}
