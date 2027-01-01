//! Reading and setting properties.

use crate::cli::{args, target};
use crate::workspace::WorkingCopy;
use crate::xml;
use ide_core::IdeResult;
use std::io::Write;
use std::path::Path;

/// Working vs BASE comparison of a single Subversion property.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PropertyDiff {
    pub name: String,
    pub value: Option<String>,
    pub base_value: Option<String>,
}

impl WorkingCopy {
    /// The versioned properties of `path` (`svn:ignore`, `svn:needs-lock`, custom ones).
    pub fn properties(&self, path: &Path) -> IdeResult<Vec<(String, String)>> {
        self.require_inside(&[path.to_path_buf()])?;
        xml::properties(&self.run(&[args(["proplist", "-v", "--xml"]), vec![target(path)]].concat())?)
    }

    /// Working copy vs `BASE` properties of `path`. Newly scheduled items have an empty `BASE`.
    pub fn properties_diff(&self, path: &Path) -> IdeResult<Vec<PropertyDiff>> {
        let working: std::collections::BTreeMap<String, String> = self.properties(path)?.into_iter().collect();
        let base: std::collections::BTreeMap<String, String> =
            match self.run(&[args(["proplist", "-v", "--xml", "-r", "BASE"]), vec![target(path)]].concat()) {
                Ok(out) => xml::properties(&out)?.into_iter().collect(),
                Err(_) => std::collections::BTreeMap::new(),
            };
        let mut names: std::collections::BTreeSet<String> = working.keys().cloned().collect();
        names.extend(base.keys().cloned());
        Ok(names
            .into_iter()
            .map(|name| PropertyDiff { value: working.get(&name).cloned(), base_value: base.get(&name).cloned(), name })
            .collect())
    }

    /// Sets property `name` of `path` to `value`, or deletes it with `None`.
    pub fn set_property(&self, path: &Path, name: &str, value: Option<&str>) -> IdeResult<()> {
        self.set_property_recursive(path, name, value, false)
    }

    /// Sets or deletes property `name` of `path`, optionally recursively (`-R`).
    pub fn set_property_recursive(
        &self,
        path: &Path,
        name: &str,
        value: Option<&str>,
        recursive: bool,
    ) -> IdeResult<()> {
        self.require_inside(&[path.to_path_buf()])?;
        match value {
            None => {
                let mut argv = args(["propdel"]);
                if recursive {
                    argv.push("-R".into());
                }
                argv.extend(args(["--", name]));
                argv.push(target(path));
                self.run(&argv).map(|_| ())
            }
            Some(value) => {
                let mut file = tempfile::NamedTempFile::new()?;
                file.write_all(value.as_bytes())?;
                file.flush()?;
                let mut argv = args(["propset"]);
                // `--encoding` applies to svn's own text properties only; others keep the bytes as written.
                if name.starts_with("svn:") {
                    argv.extend(args(["--encoding", "UTF-8"]));
                }
                if recursive {
                    argv.push("-R".into());
                }
                argv.push("-F".into());
                argv.push(file.path().into());
                argv.extend(args(["--", name]));
                argv.push(target(path));
                self.run(&argv).map(|_| ())
            }
        }
    }
}
