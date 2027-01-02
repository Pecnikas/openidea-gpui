//! `needs:` of a GitHub Actions workflow that can never be met: a job the workflow does not have, and jobs that wait
//! for each other.

use ide_core::{Diagnostic, Range, Severity};
use ide_language::{Syntax, YamlDialect, YamlNames};
use std::collections::{HashMap, HashSet, VecDeque};

pub const UNDEFINED: &str = "github-workflow-undefined-needs";
pub const CYCLIC: &str = "github-workflow-cyclic-needs";
/// Longer files are not checked while typing.
const MAX_TEXT: usize = 1 << 20;

/// A message, and the `{name}` in it with its value.
pub type Wording<'a> = &'a dyn Fn(&str, &str, &str) -> String;

#[derive(Debug, Default, PartialEq)]
pub struct Problems {
    pub undefined: Vec<Diagnostic>,
    pub cyclic: Vec<Diagnostic>,
}

fn problem(inspection: &str, range: Range, message: String) -> Diagnostic {
    Diagnostic {
        range,
        severity: Severity::Error,
        message,
        source: Some("GitHub Actions".into()),
        code: None,
        unnecessary: false,
        deprecated: false,
        server: Some(inspection.into()),
    }
}

/// The jobs on the shortest way from `from` to `to` along `needs`, both included.
fn way(needs: &[Vec<usize>], from: usize, to: usize) -> Option<Vec<usize>> {
    let (mut before, mut queue) = (HashMap::new(), VecDeque::from([from]));
    let mut seen = HashSet::from([from]);
    while let Some(job) = queue.pop_front() {
        if job == to {
            let mut path = vec![job];
            while let Some(&previous) = path.last().and_then(|last| before.get(last)) {
                path.push(previous);
            }
            path.reverse();
            return Some(path);
        }
        for &next in &needs[job] {
            if seen.insert(next) {
                before.insert(next, job);
                queue.push_back(next);
            }
        }
    }
    None
}

fn check(names: &YamlNames, word: Wording<'_>) -> Problems {
    let jobs = &names.declarations;
    // GitHub compares job ids without regard to case.
    let by_id: HashMap<String, usize> = jobs.iter().enumerate().map(|(i, j)| (j.name.to_lowercase(), i)).collect();
    let mut out = Problems::default();
    let (mut needs, mut found) = (vec![Vec::new(); jobs.len()], Vec::new());
    for need in &names.references {
        let Some(owner) = jobs.iter().rposition(|j| j.range.start <= need.range.start) else { continue };
        match by_id.get(&need.name.to_lowercase()) {
            Some(&target) => {
                needs[owner].push(target);
                found.push((owner, target, need.range));
            }
            None => {
                let message = word("The workflow has no job '{name}'", "name", &need.name);
                out.undefined.push(problem(UNDEFINED, need.range, message));
            }
        }
    }
    for (owner, target, range) in found {
        if let Some(back) = way(&needs, target, owner) {
            let cycle: Vec<&str> = std::iter::once(owner).chain(back).map(|i| jobs[i].name.as_str()).collect();
            let message = word("Cyclic job dependency: {cycle}", "cycle", &cycle.join(" → "));
            out.cyclic.push(problem(CYCLIC, range, message));
        }
    }
    out
}

/// The problems of `text`; none while its YAML does not parse, as jobs may be missing from the tree then.
pub fn problems(syntax: &Syntax, text: &str, word: Wording<'_>) -> Problems {
    if text.len() > MAX_TEXT {
        return Problems::default();
    }
    let yaml = ide_core::LanguageId::new("yaml");
    syntax
        .with_parsed(&yaml, text, &|| false, |p| {
            (!p.tree.root_node().has_error()).then(|| p.yaml_names(YamlDialect::GithubWorkflow))
        })
        .ok()
        .flatten()
        .map(|names| check(&names, word))
        .unwrap_or_default()
}
