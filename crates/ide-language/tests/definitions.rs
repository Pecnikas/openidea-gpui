//! What `languages/*.toml` says about every language, against a second copy in `definitions.tsv`. A wrong comment sign
//! or server command breaks no other test.

use ide_language::{LanguageConfig, LanguageRegistry};

const TABLE: &str = include_str!("definitions.tsv");

fn command(name: &str, command: &str, args: &[String]) -> String {
    format!("{name}: {}", [&[command.to_owned()], args].concat().join(" "))
}

/// The line of the table for a language.
fn row(language: &LanguageConfig) -> String {
    let brackets = &language.rainbow_brackets;
    let servers: Vec<_> = language.language_servers.iter().map(|s| command(&s.name, &s.command, &s.args)).collect();
    let cells = [
        language.id.as_str().to_owned(),
        language.extensions.join(" "),
        language.filenames.join(" "),
        language.line_comment.clone().unwrap_or_default(),
        language.block_comment.as_ref().map(|(open, close)| format!("{open} {close}")).unwrap_or_default(),
        [&brackets.angle[..], &brackets.tags].concat().join(" "),
        servers.join("; "),
        language.debugger.as_ref().map(|d| command(&d.adapter, &d.command, &d.args)).unwrap_or_default(),
    ];
    cells.map(|cell| if cell.is_empty() { "-".to_owned() } else { cell }).join("\t")
}

#[test]
fn every_language_has_the_signs_names_and_commands_of_the_table() {
    let mut languages: Vec<_> = LanguageRegistry::load(None).unwrap().all().iter().map(row).collect();
    languages.sort();
    let mut table: Vec<_> = TABLE.lines().filter(|line| !line.starts_with('#')).map(str::to_owned).collect();
    table.sort();
    let only = |these: &[String], those: &[String]| -> Vec<String> {
        these.iter().filter(|line| !those.contains(line)).cloned().collect()
    };
    let (defined, listed) = (only(&languages, &table), only(&table, &languages));
    assert!(
        defined.is_empty() && listed.is_empty(),
        "languages/*.toml and definitions.tsv differ. If the change is meant, the table needs these lines:\n{}\ninstead of:\n{}",
        defined.join("\n"),
        listed.join("\n"),
    );
    assert_eq!(languages.len(), table.len(), "a language stands twice in definitions.tsv");
}
