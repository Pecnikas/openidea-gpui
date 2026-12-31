//! `# check=skip=Rule,Rule` at the top of a Dockerfile or right above an instruction: BuildKit's own way to turn its
//! checks off. It counts for the same checks here. Errors always stay.

use super::check::{Problem, Severity};
use super::parse::Document;

/// BuildKit's name of a check.
fn rule(code: &str) -> Option<&'static str> {
    Some(match code {
        "shell-form" => "JSONArgsRecommended",
        "secret-in-image" => "SecretsUsedInArgOrEnv",
        "relative-workdir" => "WorkdirRelativePath",
        "repeated-instruction" => "MultipleInstructionsDisallowed",
        "casing" => "ConsistentInstructionCasing",
        "legacy-pair" => "LegacyKeyValueFormat",
        "blank-continuation" => "NoEmptyContinuation",
        "duplicate-stage" => "DuplicateStageName",
        "reserved-stage" => "ReservedStageName",
        "deprecated-maintainer" => "MaintainerDeprecated",
        "undeclared-arg" | "undeclared-variable" => "UndefinedVar",
        "no-default" => "InvalidDefaultArgInFrom",
        "ignored-source" => "CopyIgnoredFile",
        "port-mapping" => "ExposeInvalidFormat",
        _ => return None,
    })
}

/// Whether `settings` (`skip=A,B;error=true`) turn the check off; `all` takes in the advice BuildKit does not have.
fn skips(settings: &str, code: &str, advice: bool) -> bool {
    let named = settings.split(';').filter_map(|part| part.trim().strip_prefix("skip=")).flat_map(|s| s.split(','));
    let rule = rule(code);
    named.map(str::trim).any(|name| {
        (name.eq_ignore_ascii_case("all") && (advice || rule.is_some()))
            || rule.is_some_and(|r| r.eq_ignore_ascii_case(name))
    })
}

pub fn apply(doc: &Document, problems: &mut Vec<Problem>, advice: bool) {
    let whole = doc.directives.iter().find(|d| d.name == "check").map(|d| d.value.as_str());
    problems.retain(|p| {
        let above = doc.instructions.iter().find(|i| i.span.start <= p.at.start && p.at.start <= i.span.end);
        let above = above.into_iter().flat_map(|i| &i.comments).filter_map(|c| c.strip_prefix("check="));
        p.severity == Severity::Error || !whole.into_iter().chain(above).any(|s| skips(s, p.code, advice))
    });
}
