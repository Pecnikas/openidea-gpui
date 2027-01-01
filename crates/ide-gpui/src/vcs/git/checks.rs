//! The "GitHub Commit Checks" column: the state of the check rollup of a commit, read through `gh api graphql`
//! (gh's own login, as the web version does) for the commits of a github.com remote.

use ide_core::IdeResult;
use ide_host::github_auth::parse_github_owner_repo;
use ide_vcs::Remote;
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Posts a GraphQL body; the production sender is `gh api`, tests put a local server in its place.
pub type Sender = Arc<dyn Fn(String) -> IdeResult<String> + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Check {
    Success,
    Failure,
    Pending,
}

impl Check {
    fn parse(state: &str) -> Option<Self> {
        Some(match state {
            "SUCCESS" => Self::Success,
            "FAILURE" | "ERROR" => Self::Failure,
            "PENDING" | "EXPECTED" | "IN_PROGRESS" | "QUEUED" => Self::Pending,
            _ => return None,
        })
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failure => "test-error",
            Self::Pending => "test-pending",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Success => "Checks passed",
            Self::Failure => "Checks failed",
            Self::Pending => "Checks in progress…",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failure => "failure",
            Self::Pending => "pending",
        }
    }
}

/// `(owner, name)` of the github.com remotes, `origin` first.
pub fn github_repos(remotes: &[Remote]) -> Vec<(String, String)> {
    let mut found: Vec<(bool, (String, String))> = Vec::new();
    for r in remotes {
        let Some(repo) = parse_github_owner_repo(r.resolved_url.as_deref().unwrap_or(&r.url)) else { continue };
        if !found.iter().any(|(_, f)| *f == repo) {
            found.push((r.name == "origin", repo));
        }
    }
    found.sort_by_key(|(origin, _)| !origin);
    found.into_iter().map(|(_, r)| r).collect()
}

fn body(repo: &(String, String), ids: &[&String]) -> String {
    let fields: String = (0..ids.len())
        .map(|i| format!("c{i}: object(oid: $oid{i}) {{ ... on Commit {{ statusCheckRollup {{ state }} }} }} "))
        .collect();
    let params: String = (0..ids.len()).map(|i| format!(", $oid{i}: GitObjectID!")).collect();
    let mut variables = serde_json::json!({ "repoOwner": repo.0, "repoName": repo.1 });
    for (i, id) in ids.iter().enumerate() {
        variables[format!("oid{i}")] = Value::String((*id).clone());
    }
    let query = format!(
        "query($repoOwner: String!, $repoName: String!{params}) {{ repository(owner: $repoOwner, name: $repoName) {{ {fields}}} }}"
    );
    serde_json::json!({ "query": query, "variables": variables }).to_string()
}

fn parse(text: &str, n: usize) -> Vec<Option<Check>> {
    let json: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    (0..n)
        .map(|i| {
            let state = json.pointer(&format!("/data/repository/c{i}/statusCheckRollup/state"))?;
            Check::parse(state.as_str()?)
        })
        .collect()
}

/// The check of each of `ids`; the repositories are tried in order and the first answer for a commit counts.
/// Any failure (no login, offline) leaves the commit without one.
pub fn fetch(remotes: &[Remote], ids: &[&String], send: &dyn Fn(String) -> IdeResult<String>) -> Vec<Option<Check>> {
    let mut out = vec![None; ids.len()];
    for repo in github_repos(remotes) {
        let todo: Vec<usize> = (0..ids.len()).filter(|i| out[*i].is_none()).collect();
        if todo.is_empty() {
            break;
        }
        let asked: Vec<&String> = todo.iter().map(|i| ids[*i]).collect();
        let Ok(text) = send(body(&repo, &asked)) else { continue };
        for (i, check) in todo.into_iter().zip(parse(&text, asked.len())) {
            out[i] = check;
        }
    }
    out
}

const BATCH: usize = 20;

/// How long an answer holds before the commit is asked again: pending 30 s, none (failed or unknown) 60 s, else 5 min.
fn ttl(check: Option<Check>) -> Duration {
    Duration::from_secs(match check {
        Some(Check::Pending) => 30,
        None => 60,
        Some(_) => 300,
    })
}

/// The answers and the queue of commits waiting for one: batches of 20, one request in flight.
#[derive(Default)]
pub struct Cache {
    done: HashMap<String, (Option<Check>, Instant)>,
    queue: VecDeque<String>,
    queued: HashSet<String>,
    busy: bool,
}

impl Cache {
    /// Forgets answers and the queue; a request in flight still has to be `finish`ed or `release`d.
    pub fn clear(&mut self) {
        self.done.clear();
        self.queue.clear();
        self.queued.clear();
    }

    pub fn check(&self, id: &str) -> Option<Check> {
        self.done.get(id).and_then(|(c, _)| *c)
    }

    /// Queues the commits without a fresh answer.
    pub fn want(&mut self, ids: impl IntoIterator<Item = String>, now: Instant) {
        for id in ids {
            if self.done.get(&id).is_some_and(|(_, until)| *until > now) || !self.queued.insert(id.clone()) {
                continue;
            }
            self.queue.push_back(id);
        }
    }

    pub fn has_work(&self) -> bool {
        !self.queue.is_empty()
    }

    /// The next request's commits, none while one is in flight.
    pub fn next_batch(&mut self) -> Option<Vec<String>> {
        if self.busy || self.queue.is_empty() {
            return None;
        }
        self.busy = true;
        Some(self.queue.drain(..BATCH.min(self.queue.len())).collect())
    }

    pub fn finish(&mut self, ids: Vec<String>, found: Vec<Option<Check>>, now: Instant) {
        self.busy = false;
        for (i, id) in ids.into_iter().enumerate() {
            let check = found.get(i).copied().flatten();
            self.queued.remove(&id);
            self.done.insert(id, (check, now + ttl(check)));
        }
    }

    /// The request in flight belonged to a log that is gone.
    pub fn release(&mut self) {
        self.busy = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(name: &str, url: &str) -> Remote {
        Remote { name: name.into(), url: url.into(), resolved_url: None }
    }

    #[test]
    fn only_github_com_remotes_count_and_origin_comes_first() {
        let remotes = [
            remote("up", "https://github.com/up/w.git"),
            remote("lab", "https://gitlab.com/a/b.git"),
            remote("origin", "git@github.com:me/w.git"),
            remote("ghe", "https://ghe.example.com/a/b"),
            remote("ssh", "ssh://git@github.com/me/w"),
            remote("org", "org-123@github.com:up/w.git"),
        ];
        assert_eq!(github_repos(&remotes), [("me".into(), "w".into()), ("up".into(), "w".into())]);
    }

    #[test]
    fn states_map_to_three_marks_and_unknown_ones_to_none() {
        let text = r#"{"data":{"repository":{"c0":{"statusCheckRollup":{"state":"SUCCESS"}},
            "c1":{"statusCheckRollup":{"state":"ERROR"}},"c2":{"statusCheckRollup":{"state":"IN_PROGRESS"}},
            "c3":{"statusCheckRollup":null},"c4":null}}}"#;
        use Check::*;
        assert_eq!(parse(text, 6), [Some(Success), Some(Failure), Some(Pending), None, None, None]);
        assert_eq!(parse("nonsense", 1), [None]);
    }

    #[test]
    fn sixty_commits_go_out_in_three_serial_requests_of_twenty() {
        let (mut cache, now) = (Cache::default(), Instant::now());
        cache.want((0..60).map(|i| i.to_string()), now);
        cache.want((0..60).map(|i| i.to_string()), now);
        let mut sizes = Vec::new();
        while let Some(batch) = cache.next_batch() {
            assert!(cache.next_batch().is_none(), "one request in flight");
            sizes.push(batch.len());
            let found = vec![Some(Check::Success); batch.len()];
            cache.finish(batch, found, now);
        }
        assert_eq!(sizes, [20, 20, 20]);
        assert_eq!(cache.check("59"), Some(Check::Success));
    }

    #[test]
    fn answers_are_asked_again_after_30_s_pending_60_s_failed_and_5_min_others() {
        let (mut cache, now) = (Cache::default(), Instant::now());
        cache.want(["p", "f", "s"].map(String::from), now);
        let batch = cache.next_batch().unwrap();
        cache.finish(batch, vec![Some(Check::Pending), None, Some(Check::Success)], now);
        let again = |cache: &mut Cache, secs| {
            cache.want(["p", "f", "s"].map(String::from), now + Duration::from_secs(secs));
            let mut ids = cache.queue.drain(..).collect::<Vec<_>>();
            cache.queued.clear();
            ids.sort();
            ids
        };
        assert!(again(&mut cache, 29).is_empty());
        assert_eq!(again(&mut cache, 31), ["p"]);
        assert_eq!(again(&mut cache, 61), ["f", "p"]);
        assert_eq!(again(&mut cache, 301), ["f", "p", "s"]);
    }
}
