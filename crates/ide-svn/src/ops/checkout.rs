//! Checking out, and the formats of working copies.

use super::{Depth, validate_revision, validate_url};
use crate::cli::{REMOTE, Svn, SvnContext, args, target};
use crate::ops::remote::url_at_revision;
use crate::workspace::WorkingCopy;
use crate::xml;
use ide_core::{CancellationToken, IdeError, IdeResult};
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

impl WorkingCopy {
    /// Repository URL of `path` (`svn info --xml`).
    pub fn url_of(&self, path: &Path) -> IdeResult<String> {
        self.require_inside(&[path.to_path_buf()])?;
        let out = self.run(&[args(["info", "--xml"]), vec![target(path)]].concat())?;
        xml::info(&out)?
            .into_iter()
            .next()
            .map(|info| info.url)
            .filter(|url| !url.is_empty())
            .ok_or_else(|| IdeError::invalid("Selected path is not under Subversion control"))
    }

    /// `svn checkout` of `url` into `dest` ("Get from Version Control").
    pub fn checkout(
        url: &str,
        revision: Option<&str>,
        dest: &Path,
        depth: Depth,
        ctx: Arc<SvnContext>,
        cancel: &CancellationToken,
    ) -> IdeResult<WorkingCopy> {
        Self::checkout_reporting(url, revision, dest, depth, ctx, cancel, &|_| {})
    }

    /// [`checkout`](Self::checkout), with svn's progress lines (`A    src/main.rs`) passed to
    /// `on_line` as they come.
    pub fn checkout_reporting(
        url: &str,
        revision: Option<&str>,
        dest: &Path,
        depth: Depth,
        ctx: Arc<SvnContext>,
        cancel: &CancellationToken,
        on_line: &dyn Fn(String),
    ) -> IdeResult<WorkingCopy> {
        Self::checkout_with_options(url, revision, dest, depth, false, false, ctx, cancel, on_line)
    }

    /// [`checkout_reporting`](Self::checkout_reporting) with `ignore_externals` and revision validation.
    /// `force` (`--force`, as IntelliJ's checkout passes): unversioned files already in `dest`
    /// become part of the working copy instead of failing the checkout.
    #[allow(clippy::too_many_arguments)]
    pub fn checkout_with_options(
        url: &str,
        revision: Option<&str>,
        dest: &Path,
        depth: Depth,
        ignore_externals: bool,
        force: bool,
        ctx: Arc<SvnContext>,
        cancel: &CancellationToken,
        on_line: &dyn Fn(String),
    ) -> IdeResult<WorkingCopy> {
        let url = validate_url(url)?;
        let rev = validate_revision(revision)?;
        // svn runs in the parent: a relative `dest` would be taken from there a second time.
        let dest = &std::path::absolute(dest)?;
        let parent = dest.parent().filter(|p| p.is_dir()).unwrap_or(Path::new("."));
        let svn = Svn::new(ctx.clone(), parent)?;
        let mut argv = args(["checkout", "--depth", depth.arg(), "-r", rev]);
        if ignore_externals {
            argv.push("--ignore-externals".into());
        }
        if force {
            argv.push("--force".into());
        }
        argv.push("--".into());
        argv.push(url_at_revision(url, rev));
        argv.push(dest.as_os_str().to_owned());
        svn.run_streaming(&argv, REMOTE, Some(cancel), Some(on_line))?;
        WorkingCopy::discover(dest, ctx)?
            .ok_or_else(|| IdeError::internal(format!("no working copy at {}", dest.display())))
    }

    /// The working copy formats the configured svn writes, oldest first (IntelliJ's Change Format
    /// choices): `1.8`, and `1.15` from svn 1.15 on.
    pub fn supported_formats(&self) -> Vec<String> {
        match self.context().version() {
            Ok(version) if version >= (1, 15) => vec!["1.8".to_owned(), "1.15".to_owned()],
            Ok(_) => vec!["1.8".to_owned()],
            Err(_) => Vec::new(),
        }
    }

    /// Working Copies Information › Format › Change: `svn upgrade` of the working copy at `path`
    /// to the format `version`, one [`supported_formats`](Self::supported_formats) names. Only the
    /// checkout's own root: svn upgrades a whole checkout, and a format cannot go back, so a
    /// project inside a larger checkout does not upgrade the folders around it.
    pub fn upgrade(&self, path: &Path, version: &str, cancel: &CancellationToken) -> IdeResult<()> {
        if path != self.root() || self.root() != self.wc_root() {
            return Err(IdeError::invalid(format!(
                "{} is not the root of its working copy ({}); only a working copy root can change its format",
                path.display(),
                self.wc_root().display()
            )));
        }
        if !self.supported_formats().iter().any(|f| f == version) {
            return Err(IdeError::invalid(format!("this svn cannot write the working copy format {version}")));
        }
        let mut argv = args(["upgrade"]);
        // `--compatible-version` came with 1.15; before it, `svn upgrade` writes 1.8's format.
        if self.context().version().is_ok_and(|v| v >= (1, 15)) {
            argv.extend(args(["--compatible-version", version]));
        }
        argv.push("--".into());
        argv.push(target(path));
        self.remote(&argv, Some(cancel))?;
        let _ = self.refresh();
        Ok(())
    }
}

pub(super) fn read_wc_format(wc_root: &Path) -> Option<String> {
    let svn_dir = wc_root.join(".svn");
    if let Ok(mut file) = std::fs::File::open(svn_dir.join("wc.db")) {
        let mut header = [0u8; 64];
        if file.read_exact(&mut header).is_ok() && &header[..16] == b"SQLite format 3\0" {
            let version = u32::from_be_bytes([header[60], header[61], header[62], header[63]]);
            if version > 0 {
                return Some(version.to_string());
            }
        }
    }
    let raw = std::fs::read_to_string(svn_dir.join("format")).ok()?;
    let line = raw.lines().next()?.trim();
    (!line.is_empty()).then(|| line.to_owned())
}
