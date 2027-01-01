//! Names of refs beside commits.

use crate::repo::{gx, to_string};
use gix::ObjectId;
use gix::bstr::ByteSlice;
use ide_core::IdeResult;
use std::collections::HashMap;

#[cfg(test)]
thread_local!(static DECORATION_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });

/// How many times this thread listed all refs.
#[cfg(test)]
pub(crate) fn decorations_scans() -> usize {
    DECORATION_SCANS.get()
}

type RefLabels = HashMap<ObjectId, Vec<String>>;

/// Commit id → decoration labels, and the HEAD they label.
pub(crate) fn decorations(repo: &gix::Repository) -> IdeResult<(RefLabels, Option<ObjectId>)> {
    #[cfg(test)]
    DECORATION_SCANS.set(DECORATION_SCANS.get() + 1);
    let mut map: HashMap<ObjectId, Vec<String>> = HashMap::new();
    let head = repo.head_id().ok().map(|id| id.detach());
    if let Some(id) = head {
        map.entry(id).or_default().push("HEAD".to_string());
    }
    let platform = repo.references().map_err(gx)?;
    for reference in platform.all().map_err(gx)? {
        let Ok(mut reference) = reference else { continue };
        let full = reference.name().as_bstr().to_owned();
        let label = if let Some(n) = full.strip_prefix(b"refs/heads/").or_else(|| full.strip_prefix(b"refs/remotes/")) {
            to_string(n.as_bstr())
        } else if let Some(n) = full.strip_prefix(b"refs/tags/") {
            format!("tag: {}", to_string(n.as_bstr()))
        } else {
            continue;
        };
        // Symbolic references are aliases of the branches they point at, not branches of their
        // own; the graph takes a remote's `HEAD` from the branches that reach a commit instead.
        if reference.target().try_name().is_some() {
            continue;
        }
        let Ok(id) = reference.peel_to_id() else { continue };
        map.entry(id.detach()).or_default().push(label);
    }
    Ok((map, head))
}
