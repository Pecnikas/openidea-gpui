//! Takes secrets out of text that leaves the machine: reports to plugin authors, the log file.

/// The target of log records that carry the text of another program or its arguments, which may hold anything: source
/// code, prompts, passwords. The app's log file leaves them out unless `RUST_LOG` asks for them.
pub const PROGRAM_OUTPUT: &str = "program_output";

/// Names whose value in `name=value` is secret, in lower case; a part of a longer name counts.
const SECRET_NAMES: [&str; 8] =
    ["password", "passwd", "passphrase", "secret", "token", "api_key", "apikey", "signature"];

/// What stands before the value of the file in serde's errors: `invalid type: string "…", expected …`.
const QUOTING_ERRORS: [&str; 2] = ["invalid type: string \"", "invalid value: string \""];

/// `text` as the app's log file holds it, which people paste into public issues: without [`secrets`], the values of
/// passwords and tokens, and what parsers quote from a file.
pub fn log_text(text: &str) -> String {
    let text = secrets(&crate::output_encoding::strip_ansi(text));
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        if !quotes_source(line) {
            out.push_str(&assigned_secrets(&quoted_value(line)));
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
    for error in QUOTING_ERRORS {
        if let Some((before, rest)) = line.split_once(error) {
            let after = rest.rfind("\", expected").map_or("\"\n", |end| &rest[end..]);
            return format!("{before}{error}<REDACTED>{after}");
        }
    }
    line.to_owned()
}

fn assigned_secrets(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find('=') {
        let (before, value) = (&rest[..at], &rest[at + 1..]);
        out.push_str(before);
        out.push('=');
        rest = value;
        let is_name = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.');
        let name = before.trim_end().rsplit(|c| !is_name(c)).next().unwrap_or_default();
        let name = name.to_ascii_lowercase().replace('-', "_");
        if !SECRET_NAMES.iter().any(|secret| name.contains(secret)) {
            continue;
        }
        let value = value.trim_start_matches(' ');
        let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''));
        let end = match quote {
            Some(quote) => value[1..].find(quote).map(|end| end + 2),
            None => value.find(|c: char| c.is_whitespace() || matches!(c, '&' | ',' | ';' | ')')),
        };
        let end = end.unwrap_or(value.trim_end().len());
        if end > 0 {
            out.push_str("<REDACTED>");
            rest = &value[end..];
        }
    }
    out.push_str(rest);
    out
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
        let end = rest.find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ']')).unwrap_or(rest.len());
        let authority_end = rest[..end].find('/').unwrap_or(end);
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
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+' | b'/' | b'=')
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
            ("token=", "token="),
            ("total_ms=12 path=/a/b", "total_ms=12 path=/a/b"),
            ("пароль password=ёж", "пароль password=<REDACTED>"),
            ("\x1b[31mred\x1b[0m", "red"),
        ] {
            assert_eq!(log_text(text), logged);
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
}
