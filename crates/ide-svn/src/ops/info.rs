//! What a working copy is.

use crate::cli::{args, target};
use crate::ops::checkout::read_wc_format;
use crate::workspace::WorkingCopy;
use crate::xml;
use ide_core::{CancellationToken, IdeError, IdeResult};
use std::path::{Path, PathBuf};

impl WorkingCopy {
    fn working_copy_info_at(
        &self,
        path: &Path,
        is_switched: bool,
        shared_format: Option<&str>,
    ) -> IdeResult<WorkingCopyInfo> {
        let out = self.run(&[args(["info", "--xml", "--"]), vec![target(path)]].concat())?;
        let info = xml::info(&out)?
            .into_iter()
            .next()
            .ok_or_else(|| IdeError::internal("missing `svn info` entry for working copy"))?;
        let format = info
            .wc_format
            .or_else(|| shared_format.map(str::to_owned))
            .or_else(|| {
                let out =
                    self.run(&[args(["info", "--show-item", "wc-format", "--"]), vec![target(path)]].concat()).ok()?;
                let s = String::from_utf8_lossy(&out).trim().to_owned();
                (!s.is_empty()).then_some(s)
            })
            .or_else(|| read_wc_format(self.wc_root()));
        Ok(WorkingCopyInfo {
            root: path.display().to_string(),
            url: info.url,
            repository_root: info.repository_root,
            uuid: info.repository_uuid,
            revision: info.revision,
            last_changed_rev: info.last_changed_rev,
            last_changed_author: info.last_changed_author,
            last_changed_time_ms: info.last_changed_date_ms,
            depth: info.depth,
            format,
            is_wc_root: path == self.wc_root(),
            is_switched,
        })
    }

    pub fn working_copy_info(&self) -> IdeResult<WorkingCopyInfo> {
        self.working_copy_info_for(self.root())
    }

    /// Reads structured working copy metadata for `path` inside this checkout, marking `is_switched`
    /// when `path` is switched relative to the checkout root.
    pub fn working_copy_info_for(&self, path: &Path) -> IdeResult<WorkingCopyInfo> {
        let path = self.resolve_wc_target(Some(path))?;
        let is_switched = self.wc_root() != path.as_path()
            && self
                .run(&[args(["status", "--depth", "empty", "--xml", "--"]), vec![target(&path)]].concat())
                .ok()
                .and_then(|raw| xml::status(&raw).ok())
                .is_some_and(|entries| entries.iter().any(|e| e.switched));
        self.working_copy_info_at(&path, is_switched, None)
    }

    /// Reads metadata for this working copy root plus any switched descendant subtrees within it.
    /// The working copy and its switched folders (Working Copies Information). The switched ones
    /// come from the Changes view's last status when the working copy is unchanged since, else
    /// from a scan `cancel` stops.
    pub fn working_copy_infos(&self, cancel: &CancellationToken) -> IdeResult<Vec<WorkingCopyInfo>> {
        let root_info = self.working_copy_info()?;
        let shared_format = root_info.format.clone();
        let mut out = vec![root_info];
        let mut switched_paths: Vec<PathBuf> = self
            .switched_paths(cancel)?
            .into_iter()
            .map(|p| dunce::canonicalize(&p).unwrap_or(p))
            .filter(|p| p != self.root() && p.starts_with(self.root()))
            .collect();
        switched_paths.sort();
        switched_paths.dedup();
        // Omit descendants whose parent switched folder is already reported.
        let mut top_switched: Vec<PathBuf> = Vec::new();
        for path in switched_paths {
            if !top_switched.iter().any(|kept| path.starts_with(kept)) {
                top_switched.push(path);
            }
        }
        for path in top_switched {
            if let Ok(info) = self.working_copy_info_at(&path, true, shared_format.as_deref()) {
                out.push(info);
            }
        }
        Ok(out)
    }
}

/// Working copy metadata returned by [`WorkingCopy::working_copy_info`].
#[derive(Clone, Debug, PartialEq)]
pub struct WorkingCopyInfo {
    pub root: String,
    pub url: String,
    pub repository_root: String,
    pub uuid: String,
    pub revision: Option<u64>,
    pub last_changed_rev: Option<u64>,
    pub last_changed_author: String,
    pub last_changed_time_ms: f64,
    pub depth: String,
    pub format: Option<String>,
    pub is_switched: bool,
    /// `root` is the root of its working copy, not a switched folder in it.
    pub is_wc_root: bool,
}
