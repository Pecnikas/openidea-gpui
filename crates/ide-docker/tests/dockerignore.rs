//! `.dockerignore` rules against `moby/patternmatcher`: `[rules, path, whether it is kept out]` per line, made by
//! `compare/dockerignore.go`. `DOCKERIGNORE_CASES` names a bigger file to try.

use ide_docker::dockerignore::parse;

#[test]
fn rules_match_like_moby() {
    let own = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/dockerignore.jsonl");
    let path = std::env::var("DOCKERIGNORE_CASES").unwrap_or_else(|_| own.into());
    let text = std::fs::read_to_string(path).unwrap();
    let mut wrong = Vec::new();
    for line in text.lines() {
        let (rules, path, kept_out): (String, String, bool) = serde_json::from_str(line).unwrap();
        // Moby loses the `!` of `!../..`, which cannot name anything in the context anyway.
        if rules.contains("!../") {
            continue;
        }
        if parse(&rules).excluded(&path, false).is_some() != kept_out {
            wrong.push(line);
        }
    }
    assert!(wrong.is_empty(), "{} differ, such as {:#?}", wrong.len(), &wrong[..wrong.len().min(15)]);
}
