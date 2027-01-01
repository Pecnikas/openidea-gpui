//! Takes secrets out of text that leaves the machine: reports to plugin authors.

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
