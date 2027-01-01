//! What a GitHub workflow or action file names that is not there: local actions and workflows, and properties of the
//! contexts in its expressions. Much of it is only known to a run, like the outputs and variables a script writes:
//! nothing is said of those.

use super::{Fix, Problem, documents, last, nearest, place, strings};
use crate::value::{Data, Node, Span};
use ide_docker::dockerfile::{Entry, Files, closest};
use std::collections::BTreeSet;
use std::path::Path;

pub const MISSING_USES: &str = "github-workflow-missing-uses";
pub const UNDEFINED_PROPERTY: &str = "github-workflow-undefined-property";

/// The properties GitHub defines itself, by the path of the object that has them.
pub const PROPERTIES: [(&str, &str); 5] = [
    (
        "github",
        "action action_path action_ref action_repository action_status actor actor_id api_url base_ref env event \
         event_name event_path graphql_url head_ref job path ref ref_name ref_protected ref_type repository \
         repository_id repository_owner repository_owner_id repositoryUrl retention_days run_attempt run_id run_number \
         secret_source server_url sha token triggering_actor workflow workflow_ref workflow_sha workspace",
    ),
    ("job", "check_run_id container services status workflow_file_path workflow_ref workflow_repository workflow_sha"),
    ("job.container", "id network"),
    ("runner", "arch debug environment name os temp tool_cache"),
    ("strategy", "fail-fast job-index job-total max-parallel"),
];

/// Those that runs have and GitHub's documentation does not list.
const UNDOCUMENTED: [(&str, &str); 2] = [
    (
        "github",
        "artifact_cache_size_limit enterprise enterprise_id job_workflow_ref job_workflow_sha output repository_visibility \
         state step_summary",
    ),
    ("runner", "perflog workspace"),
];

/// Actions that set no variables and make no files of the repository.
const PLAIN_ACTIONS: [&str; 2] = ["actions/checkout", "actions/upload-artifact"];

/// In a script or the name of an action that may bring the files of another place.
const FETCHES: [&str; 14] = [
    "git ",
    "gh ",
    "checkout",
    "clone",
    "download",
    "fetch",
    "restore",
    "submodule",
    "repo",
    "curl",
    "wget",
    "tar ",
    "unzip",
    "rsync",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Workflow,
    Action,
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// The names an object certainly has and no others; `None` when only a run knows.
type Names<'n> = Option<BTreeSet<&'n str>>;

/// The keys of a mapping that says all of them.
fn keys(node: Option<&Node>) -> Names<'_> {
    let Some(node) = node else { return Some(BTreeSet::new()) };
    match &node.data {
        Data::Null => Some(BTreeSet::new()),
        Data::Object(entries) => {
            let sure = entries.iter().all(|e| e.key != "<<" && !e.key.contains("${{"));
            sure.then(|| entries.iter().map(|e| e.key.as_str()).collect())
        }
        _ => None,
    }
}

/// Where an expression stands, for what it can see.
#[derive(Clone, Copy)]
struct Scope<'n> {
    job: Option<&'n Node>,
    /// The steps that ran before; `None`: not known.
    before: Option<&'n [Node]>,
    /// The step it is in.
    step: Option<&'n Node>,
}

/// One name of `github.event.number` and where it is.
struct Part {
    name: String,
    span: Span,
}

/// `github.event.number`, up to where a name is computed (`a.b[c]` is `a.b`).
struct Chain {
    parts: Vec<Part>,
    /// `a.b || 'c'`, `!a.b`: it is known that the value may be missing.
    optional: bool,
}

/// Whether the value at `at` has an anchor: an alias uses it again, in another job with other names.
fn is_anchored(text: &str, at: usize) -> bool {
    if text[at..].starts_with('&') {
        return true;
    }
    let mut before = text[..at].trim_end();
    loop {
        let line = before.rfind('\n').map_or(0, |i| i + 1);
        let comment = before[line..].match_indices('#').map(|(i, _)| line + i);
        let Some(comment) =
            comment.into_iter().find(|i| before[..*i].chars().next_back().is_none_or(char::is_whitespace))
        else {
            return before.rsplit(char::is_whitespace).next().is_some_and(|word| word.starts_with('&'));
        };
        before = before[..comment].trim_end();
    }
}

/// The expressions in the text of a scalar: between `${{` and `}}`, or all of a condition that has no such marks.
fn expressions(raw: &str, condition: bool) -> Vec<Span> {
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(start) = raw[at..].find("${{").map(|i| at + i + 3) {
        let mut quoted = false;
        let end = raw[start..].char_indices().find(|(i, c)| {
            quoted ^= *c == '\'';
            !quoted && raw[start + i..].starts_with("}}")
        });
        let Some((end, _)) = end else { return found };
        found.push(start..start + end);
        at = start + end + 2;
    }
    if condition && found.is_empty() {
        found.push(0..raw.len());
    }
    found
}

fn chains(expression: &str, from: usize) -> Vec<Chain> {
    let bytes = expression.as_bytes();
    let blank = |mut at: usize| {
        while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        at
    };
    let word = |at: usize| {
        let starts = bytes.get(at).is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_');
        let more = bytes[at..].iter().take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')).count();
        starts.then_some(at..at + more)
    };
    // `'…'` at `at`; a quote in it is written twice.
    let string = |at: usize| {
        (bytes.get(at) == Some(&b'\'')).then(|| {
            let mut end = at + 1;
            while let Some(b) = bytes.get(end) {
                match b {
                    b'\'' if bytes.get(end + 1) == Some(&b'\'') => end += 2,
                    b'\'' => break,
                    _ => end += 1,
                }
            }
            at + 1..end.min(bytes.len())
        })
    };
    let part =
        |span: Span| Part { name: expression[span.clone()].to_owned(), span: from + span.start..from + span.end };
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if let Some(text) = string(at) {
            at = text.end + 1;
            continue;
        }
        if bytes[at] == b'.' || bytes[at].is_ascii_digit() {
            // A number, or a property of what a function or an index gave.
            at = blank(at + 1);
            at += bytes[at.min(bytes.len())..]
                .iter()
                .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'*'))
                .count();
            continue;
        }
        let Some(first) = word(at) else {
            at += 1;
            continue;
        };
        at = first.end;
        let negated = expression[..first.start].trim_end().ends_with('!');
        let mut parts = vec![part(first)];
        loop {
            let next = blank(at);
            if bytes.get(next) == Some(&b'.')
                && let Some(name) = word(blank(next + 1))
            {
                at = name.end;
                parts.push(part(name));
            } else if bytes.get(next) == Some(&b'[')
                && let Some(name) = string(blank(next + 1))
                && let close = blank(name.end + 1)
                && bytes.get(close) == Some(&b']')
            {
                at = close + 1;
                parts.push(part(name));
            } else {
                // `contains(…)` is no context.
                if bytes.get(next) != Some(&b'(') {
                    out.push(Chain { parts, optional: negated || expression[next..].starts_with("||") });
                }
                break;
            }
        }
    }
    out
}

struct Check<'a> {
    text: &'a str,
    document: &'a Node,
    kind: Kind,
    files: &'a dyn Files,
    found: Vec<Problem>,
}

/// The path of a `uses: ./…` in the repository; `None` for another one or one that is not told.
fn local(uses: &str) -> Option<&str> {
    let path = uses.strip_prefix("./")?.trim_end_matches('/');
    let told = !path.contains(['$', '\\', '@']) && !path.split('/').any(|part| matches!(part, "." | ".." | ""));
    (told || path.is_empty()).then_some(path)
}

fn is_yaml(path: &str) -> bool {
    path.ends_with(".yml") || path.ends_with(".yaml")
}

/// The file of an action, in the runner's order.
fn action_file(files: &dyn Files, path: &str) -> Option<String> {
    let inside = ["action.yml", "action.yaml", "Dockerfile"].map(|name| match path {
        "" => name.to_owned(),
        path => format!("{path}/{name}"),
    });
    let itself = is_yaml(path).then(|| path.to_owned());
    itself.into_iter().chain(inside).find(|f| files.entry(f) == Some(Entry::File))
}

fn string<'n>(node: &'n Node, key: &str) -> Option<&'n str> {
    last(node, key)?.as_str()
}

/// The name of a remote action without its version.
fn action_name(uses: &str) -> &str {
    uses.split('@').next().unwrap_or_default()
}

/// The steps of a job or an action, when each of them is one that is understood.
fn steps(holder: &Node) -> Option<&[Node]> {
    let Some(node) = last(holder, "steps") else { return Some(&[]) };
    let Data::Array(items) = &node.data else { return None };
    let understood = |s: &Node| ["run", "uses"].iter().any(|k| last(s, k).is_some());
    items.iter().all(understood).then_some(items)
}

impl<'a> Check<'a> {
    fn jobs(&self) -> Option<&'a Node> {
        last(self.document, "jobs")
    }

    fn job(&self, name: &str) -> Option<&'a Node> {
        self.jobs()?.entries().iter().find(|e| same(&e.key, name)).map(|e| &e.value)
    }

    fn run(&mut self) {
        match self.kind {
            Kind::Workflow => self.workflow(),
            Kind::Action => self.action(),
        }
    }

    fn workflow(&mut self) {
        let Some(jobs) = self.jobs().filter(|j| !j.entries().is_empty()) else { return };
        let top = Scope { job: None, before: Some(&[]), step: None };
        for entry in self.document.entries() {
            match entry.key.as_str() {
                "env" | "run-name" | "concurrency" | "defaults" => self.scan(&entry.value, false, top),
                "on" => {
                    let outputs = last(&entry.value, "workflow_call").and_then(|c| last(c, "outputs"));
                    for output in outputs.map(Node::entries).unwrap_or_default() {
                        if let Some(value) = last(&output.value, "value") {
                            self.scan(value, false, top);
                        }
                    }
                }
                _ => {}
            }
        }
        for entry in jobs.entries() {
            let job = &entry.value;
            if let Some(uses) = last(job, "uses") {
                self.reusable(uses);
            }
            let anchored = is_anchored(self.text, job.span.start);
            for field in job.entries() {
                // These are read when the steps are done.
                let after = matches!(field.key.as_str(), "outputs" | "environment");
                let before = if after { steps(job) } else { Some(&[][..]) };
                let scope = Scope { job: (!anchored).then_some(job), before: before.filter(|_| !anchored), step: None };
                match field.key.as_str() {
                    "steps" => self.steps(&field.value, Some(job)),
                    key => self.scan(&field.value, key == "if", scope),
                }
            }
        }
    }

    fn action(&mut self) {
        let Some(runs) = last(self.document, "runs") else { return };
        let scope = Scope { job: None, before: None, step: None };
        for output in last(self.document, "outputs").map(Node::entries).unwrap_or_default() {
            if let Some(value) = last(&output.value, "value") {
                self.scan(value, false, scope);
            }
        }
        for field in runs.entries() {
            match field.key.as_str() {
                "steps" => self.steps(&field.value, None),
                _ => self.scan(&field.value, false, scope),
            }
        }
    }

    fn steps(&mut self, list: &'a Node, job: Option<&'a Node>) {
        let Data::Array(items) = &list.data else { return };
        let anchored = is_anchored(self.text, list.span.start);
        for (i, step) in items.iter().enumerate() {
            if let (Some(_), Some(uses)) = (job, last(step, "uses")) {
                self.local_action(uses, &items[..i]);
            }
            let scope = match anchored || is_anchored(self.text, step.span.start) {
                true => Scope { job: None, before: None, step: None },
                false => Scope { job, before: Some(&items[..i]), step: Some(step) },
            };
            for field in step.entries() {
                self.scan(&field.value, field.key == "if", scope);
            }
        }
    }

    /// The expressions in the strings of `node`.
    fn scan(&mut self, node: &'a Node, condition: bool, mut scope: Scope<'a>) {
        if is_anchored(self.text, node.span.start) {
            scope = Scope { job: None, before: None, step: None };
        }
        match &node.data {
            Data::Array(items) => items.iter().for_each(|n| self.scan(n, false, scope)),
            Data::Object(entries) => entries.iter().for_each(|e| self.scan(&e.value, false, scope)),
            Data::String(_) => {
                let raw = self.text.get(node.span.clone()).unwrap_or_default();
                // What the quotes of YAML change, with every byte in its place.
                let raw = match raw.as_bytes() {
                    [b'\'', .., b'\''] => format!(" {} ", raw[1..raw.len() - 1].replace("''", "' ")),
                    [b'"', .., b'"'] => {
                        let inner = &raw[1..raw.len() - 1];
                        format!(" {} ", inner.replace("\\\\", "  ").replace("\\\"", "  ").replace("\\n", "  "))
                    }
                    _ => raw.to_owned(),
                };
                for span in expressions(&raw, condition) {
                    for chain in chains(&raw[span.clone()], node.span.start + span.start) {
                        self.chain(&chain, scope);
                    }
                }
            }
            _ => {}
        }
    }

    /// Follows `github.event` from name to name until one is not there or only a run knows.
    fn chain(&mut self, chain: &Chain, scope: Scope<'a>) {
        let (chain, optional) = (chain.parts.as_slice(), chain.optional);
        for n in 1..chain.len().min(4) {
            let object: Vec<String> = chain[..n].iter().map(|p| p.name.to_ascii_lowercase()).collect();
            let object: Vec<&str> = object.iter().map(String::as_str).collect();
            let (part, names) = (&chain[n], self.names(&object, scope));
            let names: Option<BTreeSet<String>> = match object[..] {
                // Of a local action or workflow.
                ["steps" | "needs" | "jobs", name, "outputs"] if names.is_none() => self.outputs(&object, name, scope),
                _ => names.map(|names| names.into_iter().map(str::to_owned).collect()),
            };
            let Some(names) = names else { return };
            if names.iter().any(|n| same(n, &part.name)) {
                continue;
            }
            // What a runner sets is not in `env`, but that is not for the file to say.
            let of_run =
                ["GITHUB_", "RUNNER_", "ACTIONS_"].iter().any(|p| part.name.to_ascii_uppercase().starts_with(p));
            if object == ["env"] && of_run {
                return;
            }
            if optional && matches!(object[..], ["env" | "inputs" | "matrix"]) {
                return;
            }
            // Blanks stand for what was escaped.
            if part.name.is_empty() || part.name.contains(char::is_whitespace) {
                return;
            }
            let written: Vec<&str> = chain[..n].iter().map(|p| p.name.as_str()).collect();
            let of_runner = |(path, _): &&(&str, &str)| *path == object.join(".");
            let unlisted = UNDOCUMENTED
                .iter()
                .find(of_runner)
                .is_some_and(|(_, names)| names.split_whitespace().any(|n| same(n, &part.name)));
            if unlisted {
                return;
            }
            let (object, name) = (written.join("."), part.name.clone());
            let other_job = same(&object, "needs") && self.job(&name).is_some();
            let near = closest(&name, names.iter().map(String::as_str)).filter(|_| !other_job);
            let (message, values) = match other_job {
                true => ("Job '{name}' is not in the 'needs' of this job", vec![("name", name.clone())]),
                false => ("'{object}' has no '{name}'", vec![("object", object.clone()), ("name", name.clone())]),
            };
            // An input that an action does not declare reaches it all the same, with a warning of the runner.
            if self.kind == Kind::Action && object.as_str() == "inputs" && near.is_none() {
                return;
            }
            let plain = |n: &&str| n.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
            let fix = near.filter(plain).map(|n| Fix { name: n.into(), span: part.span.clone(), text: n.into() });
            self.found.push(Problem { inspection: UNDEFINED_PROPERTY, span: part.span.clone(), message, values, fix });
            return;
        }
    }

    /// Everything the object at a path has, by the file itself.
    fn names(&self, object: &[&str], scope: Scope<'a>) -> Names<'a> {
        let known = |names: &'static str| Some(names.split_whitespace().collect());
        match *object {
            ["inputs"] => self.inputs(),
            ["env"] => self.env(scope),
            ["matrix"] => self.matrix(scope.job?),
            ["needs"] => self.needs(scope.job?),
            ["steps"] => {
                let holder = match self.kind {
                    Kind::Workflow => scope.job?,
                    Kind::Action => last(self.document, "runs")?,
                };
                self.step_ids(holder)
            }
            ["jobs"] => keys(self.jobs()),
            ["steps", _] => known("conclusion outcome outputs"),
            ["needs" | "jobs", _] => known("outputs result"),
            ["needs" | "jobs", name, "outputs"] => {
                let job = self.job(name)?;
                if last(job, "uses").is_some() { None } else { keys(last(job, "outputs")) }
            }
            _ => {
                let path = object.join(".");
                PROPERTIES.iter().find(|(object, _)| *object == path).and_then(|(_, names)| known(names))
            }
        }
    }

    fn inputs(&self) -> Names<'a> {
        if self.kind == Kind::Action {
            return keys(last(self.document, "inputs"));
        }
        let on = last(self.document, "on")?;
        match &on.data {
            Data::String(_) | Data::Array(_) => Some(BTreeSet::new()),
            Data::Object(_) => {
                keys(Some(on))?;
                let mut all = BTreeSet::new();
                for event in ["workflow_dispatch", "workflow_call"].iter().filter_map(|e| last(on, e)) {
                    keys(Some(event))?;
                    all.extend(keys(last(event, "inputs"))?);
                }
                Some(all)
            }
            _ => None,
        }
    }

    fn matrix(&self, job: &'a Node) -> Names<'a> {
        keys(Some(job))?;
        let Some(strategy) = last(job, "strategy") else { return Some(BTreeSet::new()) };
        keys(Some(strategy))?;
        let matrix = last(strategy, "matrix");
        let mut all = keys(matrix)?;
        all.remove("exclude");
        if all.remove("include")
            && let Some(include) = matrix.and_then(|m| last(m, "include"))
        {
            let Data::Array(items) = &include.data else { return None };
            for item in items {
                // An expression can stand for any item.
                let Data::Object(_) = item.data else { return None };
                all.extend(keys(Some(item))?);
            }
        }
        Some(all)
    }

    /// The jobs a job waits for. Also those they wait for: GitHub documents only the direct ones, yet conditions of
    /// jobs see them all.
    fn needs(&self, job: &'a Node) -> Names<'a> {
        let mut all = BTreeSet::new();
        let mut waiting = vec![job];
        while let Some(job) = waiting.pop() {
            keys(Some(job))?;
            let names: Option<Vec<&str>> = match last(job, "needs").map(|n| &n.data) {
                None | Some(Data::Null) => Some(Vec::new()),
                Some(Data::String(name)) => Some(vec![name.as_str()]),
                Some(Data::Array(items)) => items.iter().map(Node::as_str).collect(),
                _ => None,
            };
            let new = names?.into_iter().filter(|name| all.insert(*name));
            waiting.extend(new.filter_map(|name| self.job(name)));
        }
        Some(all)
    }

    fn step_ids(&self, holder: &'a Node) -> Names<'a> {
        keys(Some(holder))?;
        let mut ids = BTreeSet::new();
        for step in steps(holder)? {
            keys(Some(step))?;
            if let Some(id) = last(step, "id") {
                ids.insert(id.as_str().filter(|id| !id.contains('$'))?);
            }
        }
        Some(ids)
    }

    /// The variables of the workflow, the job and the step, when no step before could have set others.
    fn env(&self, scope: Scope<'a>) -> Names<'a> {
        if self.kind == Kind::Action {
            return None;
        }
        let plain = |step: &Node| {
            last(step, "run").is_none() && string(step, "uses").is_some_and(|u| PLAIN_ACTIONS.contains(&action_name(u)))
        };
        if !scope.before?.iter().all(plain) {
            return None;
        }
        let mut all = keys(last(self.document, "env"))?;
        for holder in [scope.job, scope.step, scope.job.and_then(|j| last(j, "container"))].into_iter().flatten() {
            all.extend(keys(last(holder, "env"))?);
        }
        // What a runner sets itself.
        all.extend(["CI", "HOME", "PATH"]);
        Some(all)
    }

    /// The outputs the local action or reusable workflow behind `steps.name` or `needs.name` declares.
    fn outputs(&self, object: &[&str], name: &str, scope: Scope<'a>) -> Option<BTreeSet<String>> {
        let of_step = object[0] == "steps";
        let uses = if of_step {
            let holder = match self.kind {
                Kind::Workflow => scope.job?,
                // `./` is where the action is used.
                Kind::Action => return None,
            };
            let mut named = steps(holder)?.iter().filter(|s| string(s, "id").is_some_and(|id| same(id, name)));
            string(named.next()?, "uses")?
        } else {
            string(self.job(name)?, "uses")?
        };
        let path = local(uses)?;
        let file = if of_step { action_file(self.files, path)? } else { path.to_owned() };
        let document = documents(&self.files.read(&file).filter(|_| is_yaml(&file))?)?.into_iter().next()?;
        let outputs = if of_step {
            // A program can set outputs that its action does not declare.
            last(&document, "runs").filter(|r| string(r, "using") == Some("composite"))?;
            last(&document, "outputs")
        } else {
            last(last(&document, "on")?, "workflow_call").and_then(|c| last(c, "outputs"))
        };
        Some(keys(outputs)?.into_iter().map(str::to_owned).collect())
    }

    fn missing(&mut self, node: &Node, message: &'static str, near: Vec<String>) {
        let Some((span, name)) = place(self.text, node).zip(node.as_str()) else { return };
        let fix = nearest(self.text, node, near.iter().map(String::as_str));
        let values = vec![("name", name.to_owned())];
        self.found.push(Problem { inspection: MISSING_USES, span, message, values, fix });
    }

    /// A workflow a job calls is read from the repository before anything runs.
    fn reusable(&mut self, uses: &Node) {
        let Some(path) = uses.as_str().and_then(local).filter(|p| is_yaml(p)) else { return };
        if self.files.entry(path) == Some(Entry::File) {
            return;
        }
        let all = self.files.list(".github/workflows").into_iter().filter(|(n, e)| *e == Entry::File && is_yaml(n));
        let near = all.map(|(name, _)| format!("./.github/workflows/{name}")).collect();
        self.missing(uses, "The repository has no workflow '{name}'", near);
    }

    fn local_action(&mut self, uses: &Node, before: &[Node]) {
        let Some(path) = uses.as_str().and_then(local) else { return };
        if action_file(self.files, path).is_some() || self.may_be_made(path, before) {
            return;
        }
        // Next to where it should be, and the usual place.
        let parent = path.rsplit_once('/').map_or(".", |(folder, _)| folder);
        let mut near = Vec::new();
        for folder in [parent, ".github/actions"] {
            for (name, _) in self.files.list(folder).into_iter().filter(|(_, e)| *e == Entry::Folder) {
                let path = if folder == "." { name } else { format!("{folder}/{name}") };
                if action_file(self.files, &path).is_some() {
                    near.push(format!("./{path}"));
                }
            }
        }
        self.missing(uses, "The repository has no action '{name}'", near);
    }

    /// Whether the action can come from somewhere else than this commit: the steps are free to put files there.
    fn may_be_made(&self, path: &str, before: &[Node]) -> bool {
        // Called from another repository, `./` is that one.
        let called = match last(self.document, "on").map(|on| &on.data) {
            Some(Data::String(event)) => event == "workflow_call",
            Some(Data::Array(events)) => events.iter().any(|e| e.as_str().is_none_or(|e| e == "workflow_call")),
            Some(Data::Object(events)) => events.iter().any(|e| e.key == "workflow_call" || e.key == "<<"),
            _ => true,
        };
        let submodules = self.files.read(".gitmodules").unwrap_or_default();
        let submodule =
            submodules.lines().filter_map(|l| l.trim().strip_prefix("path")?.trim_start().strip_prefix('='));
        let within = |folder: &str| path.strip_prefix(folder).is_some_and(|r| r.is_empty() || r.starts_with('/'));
        if called || submodule.into_iter().any(|s| within(s.trim())) || self.files.generated(path) {
            return true;
        }
        let in_github = path.starts_with(".github/");
        let fetches = |script: &str| FETCHES.iter().any(|w| script.contains(w));
        before.iter().any(|step| {
            if let Some(uses) = string(step, "uses") {
                let name = action_name(uses).to_ascii_lowercase();
                if name == "actions/checkout" {
                    // Another repository, branch or folder.
                    let elsewhere = |w: &Node| ["repository", "ref", "path"].iter().any(|k| last(w, k).is_some());
                    return last(step, "with").is_some_and(elsewhere);
                }
                if let Some(local) = local(uses) {
                    let action = action_file(self.files, local).and_then(|f| self.files.read(&f)).unwrap_or_default();
                    return fetches(&action);
                }
                return name != "actions/upload-artifact"
                    && !name.starts_with("actions/setup-")
                    && (!in_github || fetches(&name));
            }
            // `.github` is rarely written by a build, and then by its name.
            string(step, "run").is_none_or(|script| !in_github || script.contains(".github") || fetches(script))
        })
    }
}

/// The fixes of the jobs that `needs` names and the workflow `text` does not have.
pub fn needs_fixes(text: &str) -> Vec<Fix> {
    let documents = documents(text).unwrap_or_default();
    let jobs = documents.first().and_then(|d| last(d, "jobs")).map(Node::entries).unwrap_or_default();
    let missing = |name: &str| !jobs.iter().any(|j| same(&j.key, name));
    let mut fixes = Vec::new();
    for job in jobs {
        let others = || jobs.iter().filter(|j| j.key != job.key).map(|j| j.key.as_str());
        let needs = last(&job.value, "needs").map(strings).unwrap_or_default();
        let undefined = needs.into_iter().filter(|n| n.as_str().is_some_and(missing));
        fixes.extend(undefined.filter_map(|n| nearest(text, n, others())));
    }
    fixes
}

/// What the file `path` is to GitHub.
pub fn kind(path: &Path) -> Option<Kind> {
    let named = |p: &Path, name: &str| p.file_name().is_some_and(|n| n == name);
    let yaml = path.extension().is_some_and(|e| e == "yml" || e == "yaml");
    let folder = path.parent().filter(|f| named(f, "workflows")).and_then(Path::parent);
    if yaml && folder.is_some_and(|f| named(f, ".github")) {
        return Some(Kind::Workflow);
    }
    (named(path, "action.yml") || named(path, "action.yaml")).then_some(Kind::Action)
}

/// The problems of the workflow or action file `text` in a repository with `files`.
pub fn check(text: &str, kind: Kind, files: &dyn Files) -> Vec<Problem> {
    let Some(documents) = documents(text) else { return Vec::new() };
    let Some(document) = documents.first() else { return Vec::new() };
    let mut check = Check { text, document, kind, files, found: Vec::new() };
    check.run();
    let mut found = check.found;
    found.sort_by_key(|p| (p.span.start, p.span.end));
    found
}
