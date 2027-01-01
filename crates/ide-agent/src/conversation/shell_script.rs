//! The script inside the shell wrapper an agent puts around a command.

/// A command as a permission card shows it: the script of a `<shell> -c <script>` line.
pub(crate) fn shown_command(command: &str) -> String {
    shell_script(command).unwrap_or_else(|| command.to_owned())
}

/// The script of a `<shell> -c <quoted script>` command line, when the whole line is exactly that.
pub(crate) fn shell_script(command: &str) -> Option<String> {
    let command = command.trim();
    if let Some(script) = powershell_script(command) {
        return Some(script);
    }
    let (shell, rest) = command.split_once(' ')?;
    if !matches!(shell.rsplit('/').next(), Some("sh" | "bash" | "zsh")) {
        return None;
    }
    let quoted = rest.strip_prefix("-lc ").or_else(|| rest.strip_prefix("-c "))?;
    let mut out = String::new();
    let mut chars = quoted.chars();
    // Adjacent quoted words, e.g. 'a'\''b' or "a \"b\"".
    while let Some(c) = chars.next() {
        match c {
            '\'' => loop {
                match chars.next()? {
                    '\'' => break,
                    c => out.push(c),
                }
            },
            '"' => loop {
                match chars.next()? {
                    '"' => break,
                    '\\' => match chars.next()? {
                        c @ ('"' | '\\' | '$' | '`') => out.push(c),
                        '\n' => {}
                        c => {
                            out.push('\\');
                            out.push(c);
                        }
                    },
                    c => out.push(c),
                }
            },
            '\\' => out.push(chars.next()?),
            _ => return None,
        }
    }
    Some(out)
}

/// Whether a program is PowerShell, from its name or the last part of its path.
fn is_powershell_program(program: &str) -> bool {
    let base = program.rsplit(['/', '\\']).next().unwrap_or(program).to_ascii_lowercase();
    let base = base.strip_suffix(".exe").unwrap_or(&base);
    matches!(base, "pwsh" | "powershell")
}

/// The program and the rest of a command line. A quoted program ends at its closing quote; an
/// unquoted Windows path with spaces ends at its `.exe`.
fn command_program(command: &str) -> Option<(&str, &str)> {
    if let Some(quoted) = command.strip_prefix('"') {
        let end = quoted.find('"')?;
        return Some((&quoted[..end], &quoted[end + 1..]));
    }
    let end = command.find(char::is_whitespace).unwrap_or(command.len());
    if is_powershell_program(&command[..end]) {
        return Some((&command[..end], &command[end..]));
    }
    let drive_path = matches!(command.as_bytes(), [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic());
    if !drive_path && !command.starts_with("\\\\") {
        return None;
    }
    let lower = command.to_ascii_lowercase();
    let mut from = 0;
    while let Some(offset) = lower[from..].find(".exe") {
        let end = from + offset + 4;
        if command[end..].starts_with(char::is_whitespace) && is_powershell_program(&command[..end]) {
            return Some((&command[..end], &command[end..]));
        }
        from = end;
    }
    None
}

/// One whitespace-delimited argument; a double-quoted word loses its quotes. `\"` inside it is a
/// literal quote (Windows command-line quoting), so paths keep their backslashes.
fn command_word(text: &str) -> Option<(String, &str)> {
    let text = text.trim_start();
    if text.is_empty() {
        return None;
    }
    let Some(quoted) = text.strip_prefix('"') else {
        let end = text.find(char::is_whitespace).unwrap_or(text.len());
        return Some((text[..end].to_owned(), &text[end..]));
    };
    let mut out = String::new();
    let mut slashes = 0usize;
    for (i, c) in quoted.char_indices() {
        if c == '\\' {
            slashes += 1;
            continue;
        }
        if c == '"' {
            if slashes % 2 == 1 {
                out.push_str(&"\\".repeat(slashes / 2));
                out.push('"');
                slashes = 0;
                continue;
            }
            out.push_str(&"\\".repeat(slashes / 2));
            return Some((out, &quoted[i + 1..]));
        }
        if slashes > 0 {
            out.push_str(&"\\".repeat(slashes));
            slashes = 0;
        }
        out.push(c);
    }
    None
}

/// A PowerShell script written as one quoted literal: `'...'` (a doubled `''` is one quote) or
/// `"..."` (Windows command-line `\"` and PowerShell `""` both give a quote). Anything after the
/// literal other than whitespace means the line is not a plain wrapper and stays as it is.
fn script_literal(text: &str) -> Option<String> {
    let quote = text.chars().next()?;
    if quote != '\'' && quote != '"' {
        return None;
    }
    let body = &text[1..];
    let mut out = String::new();
    let mut slashes = 0usize;
    let mut pos = 0usize;
    while pos < body.len() {
        let c = body[pos..].chars().next()?;
        let next = pos + c.len_utf8();
        if quote == '"' && c == '\\' {
            slashes += 1;
            pos = next;
            continue;
        }
        if c == quote {
            if quote == '"' && slashes % 2 == 1 {
                out.push_str(&"\\".repeat(slashes / 2));
                out.push('"');
                slashes = 0;
                pos = next;
                continue;
            }
            if slashes > 0 {
                out.push_str(&"\\".repeat(slashes / 2));
                slashes = 0;
            }
            if body[next..].starts_with(quote) {
                out.push(quote);
                pos = next + quote.len_utf8();
                continue;
            }
            return text[1 + next..].trim().is_empty().then_some(out);
        }
        if slashes > 0 {
            out.push_str(&"\\".repeat(slashes));
            slashes = 0;
        }
        out.push(c);
        pos = next;
    }
    None
}

/// The script of a PowerShell line: `pwsh(.exe)` / `powershell(.exe)`, its path quoted or ending
/// at `.exe`, flags such as `-NoProfile` or `-ExecutionPolicy Bypass`, then `-Command` / `-c`
/// and one quoted script. `-File` and `-EncodedCommand` lines are left alone.
pub(crate) fn powershell_script(command: &str) -> Option<String> {
    let (program, rest) = command_program(command)?;
    if !is_powershell_program(program) {
        return None;
    }
    let mut rest = rest.trim_start();
    loop {
        let (flag, after) = command_word(rest)?;
        let flag = flag.to_ascii_lowercase();
        if flag == "-command" || flag == "-c" {
            return script_literal(after.trim_start());
        }
        if flag.len() < 2 || !flag.starts_with('-') || !flag[1..].chars().all(|c| c.is_ascii_alphabetic()) {
            return None;
        }
        if matches!(flag.as_str(), "-file" | "-encodedcommand" | "-e" | "-ec" | "-enc" | "-f") {
            return None;
        }
        rest = after.trim_start();
        // PowerShell parameters that take a value, which is not the command.
        if matches!(
            flag.as_str(),
            "-executionpolicy"
                | "-windowstyle"
                | "-inputformat"
                | "-outputformat"
                | "-version"
                | "-configurationname"
                | "-custompipename"
                | "-workingdirectory"
                | "-psconsolefile"
                | "-settingsfile"
        ) {
            let (_value, after) = command_word(rest)?;
            rest = after.trim_start();
        }
    }
}
