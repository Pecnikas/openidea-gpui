//! Reading pull requests through GraphQL, in the shape of `gh … --json`, so that both ways to GitHub share the
//! parsers of [`crate::model`].

use crate::repository::Target;
use crate::{GhAvailability, PrListQuery, PrStateFilter, PullRequestDetails, PullRequestSummary, parse};
use ide_core::error::ErrorKind;
use ide_core::{IdeError, IdeResult};
use serde_json::{Map, Value, json};

const SUMMARY: &str = "number title author{login} state isDraft headRefName baseRefName createdAt updatedAt \
    labels(first:50){nodes{name color}} reviewDecision url additions deletions";

const DETAILS: &str = "body headRefOid baseRefOid mergeable mergeStateStatus isCrossRepository mergedAt closedAt \
    reviewRequests(first:100){nodes{requestedReviewer{...on User{login} ...on Mannequin{login} ...on Team{name slug}}}} \
    assignees(first:100){nodes{login}}";

/// The lists of a pull request that can be longer than a page: what they are called in the answer, in the
/// schema, and the fields of an entry.
const LISTS: [(&str, &str, &str); 4] = [
    (
        "commits",
        "commits",
        "commit{oid messageHeadline messageBody committedDate authors(first:10){nodes{name user{login}}}}",
    ),
    ("files", "files", "path additions deletions changeType"),
    ("comments", "comments", "author{login} body createdAt url"),
    ("reviews", "reviews", "author{login} body state submittedAt"),
];

const CHECKS: &str = "nodes{__typename ...on CheckRun{name status conclusion detailsUrl \
    checkSuite{workflowRun{workflow{name}}}} ...on StatusContext{context state targetUrl}} pageInfo{hasNextPage endCursor}";

/// Runs a GraphQL request and returns its `data`. Errors beside usable data are only logged: one check of a
/// foreign app that cannot be read must not hide the pull request.
pub fn graphql(target: &Target, query: &str, variables: Value) -> IdeResult<Value> {
    let body = json!({ "query": query, "variables": variables }).to_string();
    let text = target.call("POST", "graphql", Some(&body), crate::Pages::One)?;
    let mut answer: Value = parse(serde_json::from_str(&text))?;
    let data = answer["data"].take();
    let errors = answer["errors"].as_array().cloned().unwrap_or_default();
    if errors.is_empty() {
        return Ok(data);
    }
    let message = errors.iter().filter_map(|e| e["message"].as_str()).collect::<Vec<_>>().join("; ");
    let usable = data.as_object().is_some_and(|d| !d.is_empty() && d.values().all(|v| !v.is_null()));
    if usable {
        tracing::debug!("GitHub GraphQL: {message}");
        return Ok(data);
    }
    let missing = errors.iter().any(|e| e["type"] == "NOT_FOUND");
    Err(if missing { IdeError::not_found(message) } else { IdeError::new(ErrorKind::InvalidInput, message) })
}

/// Connections become plain lists and absent values go, as gh prints them.
fn plain(value: Value) -> Value {
    match value {
        Value::Object(mut map) => match map.remove("nodes") {
            Some(Value::Array(nodes)) => Value::Array(nodes.into_iter().filter(|n| !n.is_null()).map(plain).collect()),
            _ => Value::Object(
                map.into_iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k, plain(v))).collect::<Map<_, _>>(),
            ),
        },
        Value::Array(items) => Value::Array(items.into_iter().map(plain).collect()),
        other => other,
    }
}

fn repository_variables(target: &Target) -> IdeResult<Value> {
    let repo = target.repo()?;
    Ok(json!({ "owner": repo.owner, "name": repo.name }))
}

pub(crate) fn availability(target: &Target) -> GhAvailability {
    let read = || {
        let query = "query($owner:String!,$name:String!){viewer{login} repository(owner:$owner,name:$name){\
            nameWithOwner url defaultBranchRef{name} mergeCommitAllowed squashMergeAllowed rebaseMergeAllowed \
            viewerPermission}}";
        let mut data = graphql(target, query, repository_variables(target)?)?;
        let repo = parse(crate::parse_repo(&plain(data["repository"].take()).to_string()))?;
        Ok::<_, IdeError>(GhAvailability::Ready { repo, login: data["viewer"]["login"].as_str().map(str::to_owned) })
    };
    read().unwrap_or_else(|e| crate::classify_failure(&e.message))
}

pub(crate) fn list(target: &Target, q: &PrListQuery) -> IdeResult<Vec<PullRequestSummary>> {
    let limit = q.limit.clamp(1, 500) as usize;
    let filters = crate::search_terms(q);
    let (mut found, mut after) = (Vec::new(), Value::Null);
    while found.len() < limit {
        let first = (limit - found.len()).min(100);
        let mut variables = repository_variables(target)?;
        variables["first"] = first.into();
        variables["after"] = after;
        let mut page = if filters.is_empty() {
            variables["states"] = match q.state {
                PrStateFilter::Open => json!(["OPEN"]),
                PrStateFilter::Closed => json!(["CLOSED"]),
                PrStateFilter::Merged => json!(["MERGED"]),
                PrStateFilter::All => json!(["OPEN", "CLOSED", "MERGED"]),
            };
            let query = format!(
                "query($owner:String!,$name:String!,$first:Int!,$after:String,$states:[PullRequestState!]){{\
                 repository(owner:$owner,name:$name){{pullRequests(states:$states,first:$first,after:$after,\
                 orderBy:{{field:UPDATED_AT,direction:DESC}}){{nodes{{{SUMMARY}}} pageInfo{{hasNextPage endCursor}}}}}}}}"
            );
            graphql(target, &query, variables)?["repository"]["pullRequests"].take()
        } else {
            let state = match q.state {
                PrStateFilter::Open => " is:open",
                PrStateFilter::Closed => " is:closed is:unmerged",
                PrStateFilter::Merged => " is:merged",
                PrStateFilter::All => "",
            };
            let order = if filters.contains("sort:") { "" } else { " sort:updated-desc" };
            let text = format!("repo:{} is:pr{state} {filters}{order}", target.repo()?.full_name());
            let variables = json!({ "query": text, "first": variables["first"], "after": variables["after"] });
            let query = format!(
                "query($query:String!,$first:Int!,$after:String){{search(type:ISSUE,query:$query,first:$first,\
                 after:$after){{nodes{{...on PullRequest{{{SUMMARY}}}}} pageInfo{{hasNextPage endCursor}}}}}}"
            );
            graphql(target, &query, variables)?["search"].take()
        };
        after = page["pageInfo"]["endCursor"].take();
        let more = page["pageInfo"]["hasNextPage"] == true && !after.is_null();
        found.extend(parse(crate::parse_list(&plain(page).to_string()))?);
        if !more {
            break;
        }
    }
    Ok(found)
}

pub(crate) fn view(target: &Target, number: u32) -> IdeResult<PullRequestDetails> {
    /// A list and the cursor of its next page; `None` once it is read.
    type Open = Option<Value>;
    let mut open: Vec<Open> = vec![Some(Value::Null); LISTS.len() + 1];
    let checks = LISTS.len();
    let mut lists: Vec<Vec<Value>> = vec![Vec::new(); LISTS.len() + 1];
    let mut pull: Option<Value> = None;
    while pull.is_none() || open.iter().any(Option::is_some) {
        let mut fields = String::new();
        if pull.is_none() {
            fields.push_str(&format!("{SUMMARY} {DETAILS} "));
        }
        for (i, (alias, list, entry)) in LISTS.iter().enumerate() {
            if let Some(cursor) = &open[i] {
                let after = if cursor.is_null() { String::new() } else { format!(",after:{cursor}") };
                let page = "pageInfo{hasNextPage endCursor}";
                fields.push_str(&format!("{alias}:{list}(first:100{after}){{nodes{{{entry}}} {page}}} "));
            }
        }
        if let Some(cursor) = &open[checks] {
            let after = if cursor.is_null() { String::new() } else { format!(",after:{cursor}") };
            fields.push_str(&format!(
                "head:commits(last:1){{nodes{{commit{{statusCheckRollup{{contexts(first:100{after}){{{CHECKS}}}}}}}}}}}"
            ));
        }
        let query = format!(
            "query($owner:String!,$name:String!,$number:Int!){{repository(owner:$owner,name:$name){{\
             pullRequest(number:$number){{{fields}}}}}}}"
        );
        let mut variables = repository_variables(target)?;
        variables["number"] = number.into();
        let mut answer = graphql(target, &query, variables)?["repository"]["pullRequest"].take();
        if answer.is_null() {
            return Err(IdeError::not_found(format!("There is no pull request #{number}")));
        }
        for i in 0..open.len() {
            if open[i].is_none() {
                continue;
            }
            let mut page = match LISTS.get(i) {
                Some((alias, ..)) => answer[*alias].take(),
                None => answer
                    .pointer_mut("/head/nodes/0/commit/statusCheckRollup/contexts")
                    .map(Value::take)
                    .unwrap_or_default(),
            };
            let cursor = page["pageInfo"]["endCursor"].take();
            open[i] = (page["pageInfo"]["hasNextPage"] == true && !cursor.is_null()).then_some(cursor);
            if let Value::Array(entries) = plain(page) {
                lists[i].extend(entries);
            }
        }
        pull.get_or_insert(answer);
    }
    let Value::Object(mut pull) = plain(pull.unwrap_or_default()) else { return Err(IdeError::internal("no answer")) };
    pull.remove("head");
    let mut lists = lists.into_iter();
    for (alias, ..) in LISTS {
        pull.insert(alias.to_owned(), Value::Array(lists.next().unwrap_or_default()));
    }
    pull.insert("statusCheckRollup".into(), Value::Array(lists.next().unwrap_or_default()));
    shape(&mut pull);
    parse(crate::parse_view(&Value::Object(pull).to_string()))
}

/// What gh flattens: commits with their authors, requested reviewers, the workflow of a check.
fn shape(pull: &mut Map<String, Value>) {
    let each = |pull: &mut Map<String, Value>, key: &str, change: &dyn Fn(&mut Value)| {
        pull.get_mut(key).and_then(Value::as_array_mut).into_iter().flatten().for_each(change);
    };
    each(pull, "commits", &|entry| {
        let mut commit = entry["commit"].take();
        for author in commit["authors"].as_array_mut().into_iter().flatten() {
            author["login"] = author["user"]["login"].as_str().unwrap_or_default().into();
        }
        *entry = commit;
    });
    each(pull, "reviewRequests", &|entry| *entry = entry["requestedReviewer"].take());
    each(pull, "statusCheckRollup", &|check| {
        if let Some(name) = check["checkSuite"]["workflowRun"]["workflow"]["name"].as_str().map(str::to_owned) {
            check["workflowName"] = name.into();
        }
    });
}
