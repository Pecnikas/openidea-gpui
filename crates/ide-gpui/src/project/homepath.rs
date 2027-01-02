//! Paths in the home folder as people read and type them: `~/work/app`.

use std::path::{Path, PathBuf};

/// `path` with the home folder as `~`.
pub(crate) fn home_relative(path: &Path) -> String {
    match dirs::home_dir().and_then(|h| path.strip_prefix(h).ok().map(Path::to_path_buf)) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// The path of a typed `~/…`; `None` for any other text.
pub(crate) fn expand_home(text: &str) -> Option<PathBuf> {
    Some(dirs::home_dir()?.join(text.strip_prefix("~/")?))
}
