//! What the composer reads from its text (`composerModel.ts`): the `/command` or `@file` being typed, a `!shell`
//! command, and the order of completions.

use ide_agent::AgentCommand;

/// The `/command` or `@file` being typed at `caret`: its sigil, the byte it starts at, and what follows the sigil up to
/// the caret. It starts the text or follows whitespace.
pub fn token_at(text: &str, caret: usize) -> Option<(char, usize, &str)> {
    let before = text.get(..caret)?;
    let start = before.char_indices().rev().find(|(_, c)| c.is_whitespace()).map_or(0, |(i, c)| i + c.len_utf8());
    let word = &before[start..];
    let sigil = word.chars().next()?;
    let rest = &word[sigil.len_utf8()..];
    (matches!(sigil, '/' | '@') && !rest.contains('@')).then_some((sigil, start, rest))
}

/// The shell command of a `!command` message, which must start with the `!` itself.
pub fn shell_command(text: &str) -> Option<&str> {
    let command = text.strip_prefix('!')?.trim();
    (!command.is_empty()).then_some(command)
}

/// The commands whose name starts with `query`, then those that contain it, each in the agent's order.
pub fn command_matches<'a>(commands: &'a [AgentCommand], query: &str) -> Vec<&'a AgentCommand> {
    let q = query.to_lowercase();
    let starts = commands.iter().filter(|c| c.name.to_lowercase().starts_with(&q));
    let contains =
        commands.iter().filter(|c| !c.name.to_lowercase().starts_with(&q) && c.name.to_lowercase().contains(&q));
    starts.chain(contains).collect()
}

/// The project files (relative paths) a mention could mean: names starting with the query first, then paths holding
/// it, shorter paths first; at most `limit`.
pub fn file_matches(files: &[String], query: &str, limit: usize) -> Vec<String> {
    let q = query.to_lowercase();
    let mut scored: Vec<(u8, usize, &String)> = files
        .iter()
        .filter_map(|f| {
            let lower = f.to_lowercase();
            let name = lower.rsplit('/').next().unwrap_or(&lower);
            let rank = if name.starts_with(&q) {
                0
            } else if lower.contains(&q) {
                1
            } else {
                return None;
            };
            Some((rank, f.len(), f))
        })
        .collect();
    scored.sort();
    scored.into_iter().take(limit).map(|(_, _, f)| f.clone()).collect()
}

/// The value after `current` in `values`, wrapping around (Alt+T cycles the effort).
pub fn cycle<'a>(values: &'a [String], current: Option<&str>) -> Option<&'a String> {
    let at = current.and_then(|c| values.iter().position(|v| v == c));
    match at {
        Some(i) => values.get((i + 1) % values.len()),
        None => values.first(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn command(name: &str) -> AgentCommand {
        AgentCommand {
            name: name.into(),
            description: String::new(),
            hint: None,
            source: Default::default(),
            choices: vec![],
        }
    }

    #[test]
    fn reads_commands_mentions_and_shell() {
        assert_eq!(token_at("/rev", 4), Some(('/', 0, "rev")));
        assert_eq!(token_at("/review now", 11), None, "past the name");
        assert_eq!(token_at("please /rev", 11), Some(('/', 7, "rev")), "after a space");
        assert_eq!(token_at("look at @READ", 13), Some(('@', 8, "READ")));
        assert_eq!(token_at("mail a@b", 8), None, "inside a word");
        assert_eq!(token_at("@src/ma", 7), Some(('@', 0, "src/ma")));
        assert_eq!(token_at("\u{e9}t\u{e9} @x", 8), Some(('@', 6, "x")), "byte offsets");
        assert_eq!(shell_command("!echo hi "), Some("echo hi"));
        assert_eq!(shell_command(" !echo hi"), None);
        assert_eq!(shell_command("!"), None);
    }

    #[test]
    fn orders_completions() {
        let commands = [command("explain"), command("review"), command("preview")];
        let names: Vec<_> = command_matches(&commands, "rev").iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["review", "preview"]);
        let files = ["docs/README.md".to_owned(), "README.md".to_owned(), "src/reader.rs".to_owned()];
        assert_eq!(file_matches(&files, "read", 10), ["README.md", "src/reader.rs", "docs/README.md"]);
        let values = ["low".to_owned(), "medium".to_owned(), "high".to_owned()];
        assert_eq!(cycle(&values, Some("high")).map(String::as_str), Some("low"));
        assert_eq!(cycle(&values, None).map(String::as_str), Some("low"));
    }
}
