//! Commits, blame and the queries of the log.

use serde::{Deserialize, Serialize};
use specta::Type;

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BlameLine {
    pub commit: String,
    pub author: String,
    pub time_ms: f64,
    pub summary: String,
    /// The file blamed for this line when it had another path in the attributed commit.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub origin_path: Option<ide_core::IpcPath>,
    /// The line's 0-based number in the attributed commit's version of the file.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub origin_line: Option<u32>,
}

/// History for Selection: the commits that changed a block of lines, newest first.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BlockHistory {
    /// The selected lines in HEAD (0-based, inclusive); None when none of them is committed.
    pub head_lines: Option<(u32, u32)>,
    /// Those lines as HEAD has them, each ending with `\n`; None from servers that predate it.
    #[serde(default)]
    pub head: Option<String>,
    pub revisions: Vec<BlockRevision>,
}

/// The commit and line range used by every query in one selection history tab.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BlockHistoryAnchor {
    pub commit: String,
    pub lines: (u32, u32),
}

/// The revision list and its eagerly loaded diffs. `diffs` holds the first revisions
/// (all of them for small selections or short histories); `rest` holds the headers of
/// any remaining revisions, whose diffs load on navigation.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BlockHistorySummary {
    pub anchor: Option<BlockHistoryAnchor>,
    /// The selected lines as HEAD has them, each ending with `\n`.
    #[serde(default)]
    pub head: Option<String>,
    pub diffs: Vec<BlockRevision>,
    pub rest: Vec<BlockRevisionSummary>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BlockRevisionSummary {
    pub id: String,
    pub short_id: String,
    pub author: String,
    pub email: String,
    pub time_ms: f64,
    pub summary: String,
    /// Line ranges `git log -L` followed in this commit, so its diff can be read starting
    /// here instead of re-walking from the anchor; empty for diff-less commits (merges),
    /// None when the path cannot be passed back to Git (not UTF-8).
    pub ranges: Option<Vec<BlockSpotRange>>,
}

/// Where a selection history row's diff comes from: the line ranges `git log -L` followed
/// in that commit, so its diff can be read starting there instead of walking down from the
/// anchor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BlockRevisionSpot {
    pub id: String,
    /// The ranges in this commit; empty when Git shows the commit without a diff (a merge).
    /// None when they cannot be passed back to Git (a path that is not UTF-8).
    pub ranges: Option<Vec<BlockSpotRange>>,
}

/// Lines `start..=end` (1-based) of `path` (repository-relative) in a commit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BlockSpotRange {
    pub path: String,
    pub start: u32,
    pub end: u32,
}

/// A commit that changed the block, with the block in its first parent and in it.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BlockRevision {
    pub id: String,
    pub short_id: String,
    pub author: String,
    pub email: String,
    pub time_ms: f64,
    pub summary: String,
    /// Repository-relative path of the file in this commit (before a later rename).
    pub path: String,
    /// The block before the commit; empty when the commit added it.
    pub before: String,
    pub after: String,
    /// 0-based first line of the block before and after the commit.
    pub before_line: u32,
    pub after_line: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Commit {
    pub id: String,
    pub short_id: String,
    pub parents: Vec<String>,
    /// Connections in the filtered graph; never use these as revision/diff parents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph_parents: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub graph_dashed: Vec<bool>,
    /// Repository-relative filename at this revision in rename-following history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_position: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_total: Option<u32>,
    /// Newest committer time at or after this row if newer than the row's commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_merge_time_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub graph_boundary_parents: Vec<String>,
    /// Reachability from HEAD, computed independently of the visible filters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_current_branch: Option<bool>,
    /// The branch the graph colours this commit by, computed without the visible filters: of the
    /// branches whose first-parent line reaches it, the one that outranks the others. At most one
    /// name; [`LogDetails::containing_branches`] lists them all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub containing_branches: Vec<String>,
    pub author: String,
    pub email: String,
    #[serde(default)]
    pub committer: String,
    #[serde(default)]
    pub committer_email: String,
    pub time_ms: f64,
    pub summary: String,
    pub message: String,
    #[serde(default)]
    pub message_truncated: bool,
    pub refs: Vec<String>,
    /// Committer time (Log › View Options › Commit Timestamp).
    #[serde(default)]
    pub commit_time_ms: f64,
    /// Legacy alias of `graph_dashed`, indexed by displayed parents.
    #[serde(default)]
    #[specta(optional)]
    pub dashed: Vec<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LogDetails {
    pub message: String,
    pub containing_branches: Vec<String>,
    /// Git's verification code: G/U good, B bad, E error, N unsigned, X/Y expired, R revoked.
    pub signature: String,
    pub signer: String,
    pub key: String,
    pub fingerprint: String,
}

/// Order of the Git Log (Graph Options › Sort).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum LogOrder {
    /// `--topo-order`: lines of history are not intermixed.
    #[default]
    Topo,
    /// `--date-order`: commit time, but never a parent before its children.
    Date,
    // Topological grouping with incoming merge parents visited before the main line.
    Standard,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LogQuery {
    #[serde(default)]
    pub speed_search: Option<String>,
    #[serde(default)]
    pub search_fields: Vec<String>,
    /// Jump directly to an indexed window containing this commit (50 rows of context).
    #[serde(default)]
    pub seek: Option<String>,
    #[serde(default)]
    pub retain_until: Option<String>,
    pub branch: Option<String>,
    pub path: Option<ide_core::IpcPath>,
    #[serde(default)]
    pub paths: Vec<ide_core::IpcPath>,
    /// File history follows renames; structure filters retain fixed paths.
    #[serde(default)]
    pub follow: bool,
    pub author: Option<String>,
    pub text: Option<String>,
    pub skip: u32,
    pub limit: u32,
    /// A revision range such as `@{u}..HEAD` (commits reachable from the right side but
    /// not the left). Takes precedence over `branch`.
    #[serde(default)]
    pub range: Option<String>,
    /// Additional ranges unioned with each other and with selected branches.
    #[serde(default)]
    pub ranges: Vec<String>,
    /// `text` is a regular expression (Log filter `.*`).
    #[serde(default)]
    pub text_regex: bool,
    /// `text` matches case-sensitively (Log filter `Cc`).
    #[serde(default)]
    pub text_match_case: bool,
    /// More starting revisions next to `branch` (Log Branch filter with several branches).
    #[serde(default)]
    pub branches: Vec<String>,
    /// More author needles next to `author`; a commit matches any of them (Log User filter).
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub authors_exact: bool,
    #[serde(default)]
    pub order: LogOrder,
    /// Follow only the first parent of merges (`--first-parent`).
    #[serde(default)]
    pub first_parent: bool,
    /// Leave out merge commits (`--no-merges`); their children link to their parents.
    #[serde(default)]
    pub no_merges: bool,
    /// Committer time bounds (epoch ms; `since` inclusive, `until` exclusive). Parents
    /// outside the range are rewritten to their nearest shown ancestors (or dropped when
    /// older), so the graph stays connected.
    #[serde(default)]
    pub since_ms: Option<f64>,
    #[serde(default)]
    pub until_ms: Option<f64>,
    #[serde(default)]
    pub request: Option<ide_core::RequestId>,
    #[serde(default)]
    pub summary_only: bool,
    /// For lists that draw no graph: leaves out the graph parents, the current-branch mark and
    /// the containing branches, which take a walk of the whole history. Pages by `skip` and
    /// `limit` only.
    #[serde(default)]
    pub list_only: bool,
    /// Inclusive refresh boundary. Clients join only verified linear prefixes.
    #[serde(default)]
    pub stop_at: Option<String>,
}
