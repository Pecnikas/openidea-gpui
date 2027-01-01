//! The details of conflicts.

use super::ResolveAccept;
use crate::cli::{args, target};
use crate::ops::update::property_conflicts;
use crate::workspace::WorkingCopy;
use crate::xml;
use ide_core::{IdeError, IdeResult};
use std::path::Path;

impl WorkingCopy {
    pub(crate) fn conflicts_of(&self, path: &Path) -> IdeResult<Vec<xml::Conflict>> {
        let out = self.run(&[args(["info", "--xml"]), vec![target(path)]].concat())?;
        Ok(xml::info(&out)?.into_iter().next().map(|info| info.conflicts).unwrap_or_default())
    }

    /// The conflicts of `path`, for the conflicts dialog: a text conflict (the merge
    /// editor's), each property in conflict with both values, a tree conflict in svn's words.
    pub fn conflict_details(&self, path: &Path) -> IdeResult<Vec<ide_vcs::ConflictDetail>> {
        let mut details = Vec::new();
        for conflict in self.conflicts_of(path)? {
            match conflict.kind.as_str() {
                "text" => details.push(ide_vcs::ConflictDetail {
                    kind: ide_vcs::ConflictKind::Text,
                    description: format!("text conflict upon {}", conflict.operation),
                    property: None,
                    mine: None,
                    theirs: None,
                    incoming_delete: false,
                    left: None,
                    right: None,
                }),
                "property" => {
                    let report = conflict.prop_file.as_ref().and_then(|f| std::fs::read(self.abs(f)).ok());
                    let report = String::from_utf8_lossy(&report.unwrap_or_default()).into_owned();
                    details.extend(property_conflicts(&report));
                }
                "tree" => {
                    let revision = |v: &Option<xml::ConflictVersion>| v.as_ref()?.revision.map(|r| r.to_string());
                    details.push(ide_vcs::ConflictDetail {
                        kind: ide_vcs::ConflictKind::Tree,
                        description: self.tree_conflict_text(path).unwrap_or_else(|| tree_description(&conflict)),
                        property: None,
                        mine: None,
                        theirs: None,
                        incoming_delete: conflict.action == "delete",
                        left: revision(&conflict.left),
                        right: revision(&conflict.right),
                    });
                }
                _ => {}
            }
        }
        Ok(details)
    }

    /// svn's own words for the tree conflict of `path` (`svn info`: "local file edit,
    /// incoming file delete or move upon update"), which `--xml` does not give.
    fn tree_conflict_text(&self, path: &Path) -> Option<String> {
        let out = self.run(&[args(["info"]), vec![target(path)]].concat()).ok()?;
        let text = String::from_utf8_lossy(&out);
        text.lines().find_map(|l| l.strip_prefix("Tree conflict: ")).map(|l| l.trim().to_owned())
    }

    /// Resolves a tree conflict whose incoming change deleted `path` by taking
    /// the deletion: the local item (kept by svn as a scheduled copy) goes too.
    pub fn accept_incoming_delete(&self, path: &Path) -> IdeResult<()> {
        // Only for that conflict: a stale dialog (resolved in a terminal meanwhile) must not
        // delete a file that is fine now.
        let incoming_delete = self.conflicts_of(path)?.iter().any(|c| c.kind == "tree" && c.action == "delete");
        if !incoming_delete {
            return Err(IdeError::invalid(format!(
                "{} has no tree conflict with an incoming deletion",
                self.rel(path)
            )));
        }
        self.resolve(&[path.to_path_buf()], ResolveAccept::Working)?;
        if path.symlink_metadata().is_ok() {
            self.run(&[args(["delete", "--force"]), vec![target(path)]].concat())?;
        }
        Ok(())
    }
}

/// A tree conflict described as svn does, from its `--xml` fields: the local side is the
/// victim's kind, the incoming side the kind of what came in (the right version, or the left
/// one when nothing came in).
pub(super) fn tree_description(c: &xml::Conflict) -> String {
    let kind_of = |v: &Option<xml::ConflictVersion>| v.as_ref().map(|v| v.kind.clone()).filter(|k| k != "none");
    let incoming = kind_of(&c.right).or_else(|| kind_of(&c.left)).unwrap_or_else(|| c.node_kind.clone());
    let reason = match c.reason.as_str() {
        "edited" | "edit" => "edit",
        "deleted" | "delete" => "delete",
        "added" | "add" => "add",
        "replaced" | "replace" => "replace",
        "obstructed" => "obstruction",
        other => other,
    }
    .replace('-', " ");
    let action = match c.action.as_str() {
        "delete" => "delete or move".to_owned(),
        other => other.replace('-', " "),
    };
    format!("local {} {reason}, incoming {incoming} {action} upon {}", c.node_kind, c.operation)
}
