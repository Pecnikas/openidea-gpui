//! What only GitHub's GraphQL API offers for a review: threads and whether they are resolved, the files marked
//! as viewed, a review that is submitted at once (a pending one), draft and ready, merging when the checks pass.

use crate::repository::Target;
use crate::{ReviewEvent, queries::graphql};
use ide_core::{IdeError, IdeResult};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Side {
    /// The base: removed lines.
    Left,
    /// The head.
    Right,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadComment {
    /// The id for [`PrChange`].
    pub id: String,
    /// The id of the REST API ([`crate::PrReviewComment::id`]).
    pub database_id: Option<u64>,
    pub author: String,
    pub body: String,
    pub created_at: String,
    pub url: String,
    /// Part of the viewer's review that is not submitted yet: nobody else sees it.
    pub pending: bool,
    pub viewer_can_update: bool,
    pub viewer_can_delete: bool,
    pub diff_hunk: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Thread {
    pub id: String,
    pub path: String,
    pub resolved: bool,
    pub resolved_by: Option<String>,
    /// The lines changed since: `line` is none, `original_line` is where the thread began.
    pub outdated: bool,
    /// 1-based, the last line of a range; `None` for a thread on a file or an outdated one.
    pub line: Option<u32>,
    /// The first line of a range; `None` for a single line.
    pub start_line: Option<u32>,
    pub original_line: Option<u32>,
    pub original_start_line: Option<u32>,
    pub side: Side,
    pub start_side: Option<Side>,
    /// The thread is about the whole file.
    pub on_file: bool,
    pub viewer_can_reply: bool,
    pub viewer_can_resolve: bool,
    pub viewer_can_unresolve: bool,
    pub comments: Vec<ThreadComment>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Viewed {
    Viewed,
    Unviewed,
    /// Viewed, and changed since.
    Dismissed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileViewed {
    pub path: String,
    pub state: Viewed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MergeMethod {
    Merge,
    Squash,
    Rebase,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoMerge {
    pub method: MergeMethod,
    pub enabled_by: Option<String>,
}

/// The state of a review beyond [`crate::PullRequestDetails`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewState {
    /// The pull request's id for [`PrChange`].
    pub id: String,
    pub is_draft: bool,
    pub viewer_can_update: bool,
    pub auto_merge: Option<AutoMerge>,
    pub viewer_can_enable_auto_merge: bool,
    pub viewer_can_disable_auto_merge: bool,
    /// The viewer's review that is not submitted yet.
    pub pending_review: Option<String>,
    pub threads: Vec<Thread>,
    pub files: Vec<FileViewed>,
}

/// A thread to start.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewThread {
    pub path: String,
    pub body: String,
    /// The last line; `None`: the whole file.
    pub line: Option<u32>,
    pub side: Side,
    /// The first line when there are several, and its side.
    pub start: Option<(u32, Side)>,
}

/// A change of a review. The ids come from [`ReviewState`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase", tag = "kind")]
pub enum PrChange {
    Resolve {
        thread: String,
        resolved: bool,
    },
    SetViewed {
        pull_request: String,
        path: String,
        viewed: bool,
    },
    /// Starts a review that only the viewer sees until it is submitted; the result is its id.
    StartReview {
        pull_request: String,
    },
    /// Adds a thread to a pending review.
    AddThread {
        review: String,
        thread: NewThread,
    },
    /// Answers a thread: at once, or with the pending `review`.
    Reply {
        thread: String,
        review: Option<String>,
        body: String,
    },
    EditComment {
        comment: String,
        body: String,
    },
    DeleteComment {
        comment: String,
    },
    SubmitReview {
        review: String,
        event: ReviewEvent,
        body: String,
    },
    /// Throws a pending review away with its comments.
    DiscardReview {
        review: String,
    },
    SetDraft {
        pull_request: String,
        draft: bool,
    },
    /// Merges when everything the repository asks for is there. `head` is the commit the user saw.
    EnableAutoMerge {
        pull_request: String,
        method: MergeMethod,
        head: String,
        title: Option<String>,
        message: Option<String>,
    },
    DisableAutoMerge {
        pull_request: String,
    },
}

const PAGE: &str = "pageInfo{hasNextPage endCursor}";
const COMMENT: &str =
    "id fullDatabaseId databaseId author{login} body createdAt url state viewerCanUpdate viewerCanDelete diffHunk";

/// Reads the threads, the viewed files and the pending review of pull request `number`.
pub fn state(target: &Target, number: u32) -> IdeResult<ReviewState> {
    let repo = target.repo()?;
    let after = |cursor: &Value| if cursor.is_null() { String::new() } else { format!(",after:{cursor}") };
    let (mut threads, mut files) = (Vec::new(), Vec::new());
    let (mut thread_page, mut file_page) = (Some(Value::Null), Some(Value::Null));
    let mut head: Option<Value> = None;
    while thread_page.is_some() || file_page.is_some() {
        let mut fields = String::new();
        if head.is_none() {
            fields.push_str(
                "id isDraft viewerCanUpdate viewerCanEnableAutoMerge viewerCanDisableAutoMerge \
                 autoMergeRequest{mergeMethod enabledBy{login}} \
                 reviews(last:20,states:PENDING){nodes{id viewerDidAuthor}} ",
            );
        }
        if let Some(cursor) = &thread_page {
            fields.push_str(&format!(
                "reviewThreads(first:50{}){{nodes{{id path isResolved isOutdated resolvedBy{{login}} line startLine \
                 originalLine originalStartLine diffSide startDiffSide subjectType viewerCanReply viewerCanResolve \
                 viewerCanUnresolve comments(first:100){{nodes{{{COMMENT}}} {PAGE}}}}} {PAGE}}} ",
                after(cursor)
            ));
        }
        if let Some(cursor) = &file_page {
            fields.push_str(&format!("files(first:100{}){{nodes{{path viewerViewedState}} {PAGE}}}", after(cursor)));
        }
        let query = format!(
            "query($owner:String!,$name:String!,$number:Int!){{repository(owner:$owner,name:$name){{\
             pullRequest(number:$number){{{fields}}}}}}}"
        );
        let variables = json!({ "owner": repo.owner, "name": repo.name, "number": number });
        let mut pull = graphql(target, &query, variables)?["repository"]["pullRequest"].take();
        if pull.is_null() {
            return Err(IdeError::not_found(format!("There is no pull request #{number}")));
        }
        for thread in nodes(&mut pull["reviewThreads"]) {
            threads.push(read_thread(target, thread)?);
        }
        thread_page = thread_page.and_then(|_| next(&pull["reviewThreads"]));
        files.extend(nodes(&mut pull["files"]).iter().map(|f| FileViewed {
            path: text(&f["path"]),
            state: serde_json::from_value(f["viewerViewedState"].clone()).unwrap_or(Viewed::Unviewed),
        }));
        file_page = file_page.and_then(|_| next(&pull["files"]));
        head.get_or_insert(pull);
    }
    let head = head.unwrap_or_default();
    let yes = |key: &str| head[key] == true;
    let auto = &head["autoMergeRequest"];
    let pending = head["reviews"]["nodes"].as_array().into_iter().flatten().find(|r| r["viewerDidAuthor"] == true);
    Ok(ReviewState {
        id: text(&head["id"]),
        is_draft: yes("isDraft"),
        viewer_can_update: yes("viewerCanUpdate"),
        auto_merge: serde_json::from_value(auto["mergeMethod"].clone())
            .ok()
            .map(|method| AutoMerge { method, enabled_by: auto["enabledBy"]["login"].as_str().map(str::to_owned) }),
        viewer_can_enable_auto_merge: yes("viewerCanEnableAutoMerge"),
        viewer_can_disable_auto_merge: yes("viewerCanDisableAutoMerge"),
        pending_review: pending.map(|r| text(&r["id"])),
        threads,
        files,
    })
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn nodes(connection: &mut Value) -> Vec<Value> {
    match connection.get_mut("nodes").map(Value::take) {
        Some(Value::Array(nodes)) => nodes.into_iter().filter(|n| !n.is_null()).collect(),
        _ => Vec::new(),
    }
}

/// The cursor of the page after `connection`'s, if there is one.
fn next(connection: &Value) -> Option<Value> {
    let page = &connection["pageInfo"];
    (page["hasNextPage"] == true && page["endCursor"].is_string()).then(|| page["endCursor"].clone())
}

fn read_thread(target: &Target, mut t: Value) -> IdeResult<Thread> {
    let id = text(&t["id"]);
    let mut comments: Vec<ThreadComment> = nodes(&mut t["comments"]).iter().map(read_comment).collect();
    let mut more = next(&t["comments"]);
    while let Some(cursor) = more {
        let query = format!(
            "query($id:ID!){{node(id:$id){{...on PullRequestReviewThread{{\
             comments(first:100,after:{cursor}){{nodes{{{COMMENT}}} {PAGE}}}}}}}}}"
        );
        let mut page = graphql(target, &query, json!({ "id": id }))?["node"]["comments"].take();
        comments.extend(nodes(&mut page).iter().map(read_comment));
        more = next(&page);
    }
    let line = |key: &str| t[key].as_u64().and_then(|n| u32::try_from(n).ok());
    let side = |key: &str| serde_json::from_value::<Side>(t[key].clone()).ok();
    let yes = |key: &str| t[key] == true;
    Ok(Thread {
        path: text(&t["path"]),
        resolved: yes("isResolved"),
        resolved_by: t["resolvedBy"]["login"].as_str().map(str::to_owned),
        outdated: yes("isOutdated"),
        line: line("line"),
        start_line: line("startLine"),
        original_line: line("originalLine"),
        original_start_line: line("originalStartLine"),
        side: side("diffSide").unwrap_or(Side::Right),
        start_side: side("startDiffSide"),
        on_file: t["subjectType"] == "FILE",
        viewer_can_reply: yes("viewerCanReply"),
        viewer_can_resolve: yes("viewerCanResolve"),
        viewer_can_unresolve: yes("viewerCanUnresolve"),
        comments,
        id,
    })
}

fn read_comment(c: &Value) -> ThreadComment {
    // The full id is a string: it may be longer than GraphQL's Int.
    let id = c["fullDatabaseId"].as_str().and_then(|n| n.parse().ok()).or_else(|| c["databaseId"].as_u64());
    ThreadComment {
        id: text(&c["id"]),
        database_id: id,
        author: c["author"]["login"].as_str().unwrap_or("ghost").to_owned(),
        body: text(&c["body"]),
        created_at: text(&c["createdAt"]),
        url: text(&c["url"]),
        pending: c["state"] == "PENDING",
        viewer_can_update: c["viewerCanUpdate"] == true,
        viewer_can_delete: c["viewerCanDelete"] == true,
        diff_hunk: text(&c["diffHunk"]),
    }
}

/// Makes `change`; the id of what it created, if anything.
pub fn change(target: &Target, change: &PrChange) -> IdeResult<Option<String>> {
    let (mutation, input, result) = request(change)?;
    let query = format!("mutation($input:{}Input!){{{mutation}(input:$input){{{result}}}}}", type_name(mutation));
    let data = graphql(target, &query, json!({ "input": input }))?;
    let answer = &data[mutation];
    let id = ["pullRequestReview", "thread", "comment"].iter().find_map(|k| answer[*k]["id"].as_str());
    Ok(id.map(str::to_owned))
}

fn type_name(mutation: &str) -> String {
    let mut chars = mutation.chars();
    chars.next().map(|c| c.to_ascii_uppercase()).into_iter().chain(chars).collect()
}

fn written(body: &str) -> IdeResult<&str> {
    if body.trim().is_empty() { Err(IdeError::invalid("the comment is empty")) } else { Ok(body) }
}

/// The mutation, its input and the fields of its result.
fn request(change: &PrChange) -> IdeResult<(&'static str, Value, &'static str)> {
    const NOTHING: &str = "clientMutationId";
    Ok(match change {
        PrChange::Resolve { thread, resolved } => {
            let mutation = if *resolved { "resolveReviewThread" } else { "unresolveReviewThread" };
            (mutation, json!({ "threadId": thread }), NOTHING)
        }
        PrChange::SetViewed { pull_request, path, viewed } => {
            let mutation = if *viewed { "markFileAsViewed" } else { "unmarkFileAsViewed" };
            (mutation, json!({ "pullRequestId": pull_request, "path": path }), NOTHING)
        }
        PrChange::StartReview { pull_request } => {
            ("addPullRequestReview", json!({ "pullRequestId": pull_request }), "pullRequestReview{id}")
        }
        PrChange::AddThread { review, thread } => {
            let mut input = json!({
                "pullRequestReviewId": review, "path": thread.path, "body": written(&thread.body)?,
            });
            match thread.line {
                Some(line) => {
                    input["line"] = line.into();
                    input["side"] = json!(thread.side);
                    if let Some((start, side)) =
                        thread.start.filter(|(start, side)| (*start, *side) != (line, thread.side))
                    {
                        input["startLine"] = start.into();
                        input["startSide"] = json!(side);
                    }
                }
                None => input["subjectType"] = "FILE".into(),
            }
            ("addPullRequestReviewThread", input, "thread{id}")
        }
        PrChange::Reply { thread, review, body } => {
            let mut input = json!({ "pullRequestReviewThreadId": thread, "body": written(body)? });
            if let Some(review) = review {
                input["pullRequestReviewId"] = review.as_str().into();
            }
            ("addPullRequestReviewThreadReply", input, "comment{id}")
        }
        PrChange::EditComment { comment, body } => (
            "updatePullRequestReviewComment",
            json!({ "pullRequestReviewCommentId": comment, "body": written(body)? }),
            NOTHING,
        ),
        PrChange::DeleteComment { comment } => ("deletePullRequestReviewComment", json!({ "id": comment }), NOTHING),
        PrChange::SubmitReview { review, event, body } => {
            let mut input = json!({ "pullRequestReviewId": review, "event": event.name() });
            if !body.trim().is_empty() {
                input["body"] = body.as_str().into();
            }
            ("submitPullRequestReview", input, NOTHING)
        }
        PrChange::DiscardReview { review } => {
            ("deletePullRequestReview", json!({ "pullRequestReviewId": review }), NOTHING)
        }
        PrChange::SetDraft { pull_request, draft } => {
            let mutation = if *draft { "convertPullRequestToDraft" } else { "markPullRequestReadyForReview" };
            (mutation, json!({ "pullRequestId": pull_request }), NOTHING)
        }
        PrChange::EnableAutoMerge { pull_request, method, head, title, message } => {
            let mut input = json!({ "pullRequestId": pull_request, "mergeMethod": method, "expectedHeadOid": head });
            for (key, value) in [("commitHeadline", title), ("commitBody", message)] {
                if let Some(value) = value {
                    input[key] = value.as_str().into();
                }
            }
            ("enablePullRequestAutoMerge", input, NOTHING)
        }
        PrChange::DisableAutoMerge { pull_request } => {
            ("disablePullRequestAutoMerge", json!({ "pullRequestId": pull_request }), NOTHING)
        }
    })
}
