//! The editor session of a project (the web's `editorSession`): open tabs per group, the split layout, the
//! active group, caret and scroll per file and the tool windows shown. One JSON file per project root in
//! the app's data directory; a file that is damaged, from another version or points outside the project is ignored.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const VERSION: u32 = 1;
const MAX_DEPTH: usize = 16;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Layout {
    Pane { tabs: Vec<String>, active: usize },
    Split { dir: String, children: Vec<Layout> },
}

impl Layout {
    pub fn empty() -> Self {
        Layout::Pane { tabs: Vec::new(), active: 0 }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub anchor: usize,
    pub head: usize,
    #[serde(default)]
    pub top_line: usize,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Tools {
    pub left: Option<String>,
    #[serde(default)]
    pub left_low: Option<String>,
    /// Not in a session from before.
    #[serde(default)]
    pub right: Option<String>,
    pub bottom: Option<String>,
    /// Width of the side tool windows and height of the bottom one, in pixels.
    #[serde(default)]
    pub left_size: Option<f32>,
    #[serde(default)]
    pub bottom_size: Option<f32>,
    #[serde(default)]
    pub right_size: Option<f32>,
    /// The tool windows whose stripe button stays; `None` in a session from before.
    #[serde(default)]
    pub pinned: Option<Vec<String>>,
    /// The plugins' tool windows whose stripe button was hidden.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden: Vec<String>,
    /// Where the window was: x, y, width, height.
    #[serde(default)]
    pub window: Option<[f32; 4]>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Session {
    pub version: u32,
    pub layout: Layout,
    pub active_pane: usize,
    pub files: BTreeMap<String, View>,
    #[serde(default)]
    pub tools: Option<Tools>,
}

impl Session {
    /// A session without an open file.
    pub fn empty() -> Self {
        Self { version: VERSION, layout: Layout::empty(), active_pane: 0, files: BTreeMap::new(), tools: None }
    }
}

fn file(data: &Path, root: &Path) -> PathBuf {
    data.join("sessions").join(format!("{:016x}.json", crate::app::recovery::hash(&root.display().to_string())))
}

fn check(layout: Layout, root: &Path, depth: usize) -> Option<Layout> {
    if depth > MAX_DEPTH {
        return None;
    }
    match layout {
        Layout::Pane { tabs, active } => {
            let mut kept: Vec<String> = Vec::new();
            let mut index = 0;
            for (i, t) in tabs.into_iter().enumerate() {
                if Path::new(&t).starts_with(root) && !kept.contains(&t) {
                    if i == active {
                        index = kept.len();
                    }
                    kept.push(t);
                }
            }
            (!kept.is_empty()).then_some(Layout::Pane { tabs: kept, active: index })
        }
        Layout::Split { dir, children } => {
            if dir != "row" && dir != "column" {
                return None;
            }
            let mut kids: Vec<Layout> = children.into_iter().filter_map(|c| check(c, root, depth + 1)).collect();
            match kids.len() {
                0 => None,
                1 => kids.pop(),
                _ => Some(Layout::Split { dir, children: kids }),
            }
        }
    }
}

pub fn parse(bytes: &[u8], root: &Path) -> Option<Session> {
    let mut s: Session = serde_json::from_slice(bytes).ok()?;
    if s.version != VERSION {
        return None;
    }
    // The tool windows are kept for a project without an open file too.
    s.layout = match check(s.layout, root, 0) {
        None if s.tools.is_some() => Layout::empty(),
        layout => layout?,
    };
    s.files.retain(|p, _| Path::new(p).starts_with(root));
    Some(s)
}

/// The window place of the last session of `root`, when it is usable.
pub fn window_of(data: &Path, root: &Path) -> Option<[f32; 4]> {
    load(data, root)?.tools?.window.filter(|[_, _, w, h]| *w >= 300. && *h >= 200.)
}

pub fn load(data: &Path, root: &Path) -> Option<Session> {
    parse(&std::fs::read(file(data, root)).ok()?, root)
}

/// Writes the session of `root`, or removes it when there is nothing to keep.
pub fn store(data: &Path, root: &Path, session: Option<&Session>) {
    let file = file(data, root);
    let result = match session {
        None => std::fs::remove_file(&file)
            .or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) }),
        Some(s) => serde_json::to_vec(s).map_err(std::io::Error::other).and_then(|bytes| {
            std::fs::create_dir_all(file.parent().unwrap_or(data))?;
            let temp = file.with_extension("tmp");
            std::fs::write(&temp, bytes)?;
            std::fs::rename(&temp, &file)
        }),
    };
    if let Err(e) = result {
        tracing::warn!("editor session {}: {e}", file.display());
    }
}

fn ui_file(data: &Path) -> PathBuf {
    data.join("ui-state.json")
}

/// A value of the UI state file (toggles that outlive a project, one JSON object keyed by feature).
pub fn ui_load<T: serde::de::DeserializeOwned>(data: &Path, key: &str) -> Option<T> {
    let mut all: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(&std::fs::read(ui_file(data)).ok()?).ok()?;
    serde_json::from_value(all.remove(key)?).ok()
}

pub fn ui_store<T: Serialize>(data: &Path, key: &str, value: &T) {
    let file = ui_file(data);
    let mut all: serde_json::Map<String, serde_json::Value> =
        std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let Ok(value) = serde_json::to_value(value) else { return };
    all.insert(key.to_owned(), value);
    let result = serde_json::to_vec(&all).map_err(std::io::Error::other).and_then(|bytes| {
        type Values = serde_json::Map<String, serde_json::Value>;
        ide_core::user_file::keep_damaged::<Values>(&file).map_err(|e| std::io::Error::other(e.message))?;
        std::fs::create_dir_all(data)?;
        let temp = file.with_extension("tmp");
        // Readable by this user only before anything is in it: it holds what was typed in the Python Console.
        std::fs::write(&temp, [])?;
        crate::exec::runany::owner_only(&temp);
        std::fs::write(&temp, bytes)?;
        std::fs::rename(&temp, &file)
    });
    if let Err(e) = result {
        tracing::warn!("ui state {}: {e}", file.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_damaged_ui_state_is_kept_beside_the_new_one() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(ui_file(dir.path()), "{\"filters\": [").unwrap();
        ui_store(dir.path(), "zoom", &2);
        assert_eq!(ui_load::<u32>(dir.path(), "zoom"), Some(2));
        let kept = std::fs::read_to_string(dir.path().join("ui-state.json.damaged")).unwrap();
        assert_eq!(kept, "{\"filters\": [");
    }

    #[cfg(unix)]
    #[test]
    fn the_ui_state_is_readable_by_its_owner_only() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let file = ui_file(dir.path());
        // One of the previous version, which anyone could read.
        std::fs::write(&file, r#"{"kept": 1}"#).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        ui_store(dir.path(), "key", &"value");
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(ui_load::<i32>(dir.path(), "kept"), Some(1));
        assert_eq!(ui_load::<String>(dir.path(), "key").as_deref(), Some("value"));
    }

    fn pane(tabs: &[&str], active: usize) -> Layout {
        Layout::Pane { tabs: tabs.iter().map(|t| t.to_string()).collect(), active }
    }

    fn session(layout: Layout) -> Session {
        Session { version: 1, layout, active_pane: 0, files: BTreeMap::new(), tools: None }
    }

    #[test]
    fn a_session_round_trips_and_is_cleaned() {
        let root = Path::new("/p");
        let layout = Layout::Split {
            dir: "row".into(),
            children: vec![pane(&["/p/a", "/p/a", "/etc/passwd", "/p/b"], 3), pane(&["/x/c"], 0)],
        };
        let bytes = serde_json::to_vec(&session(layout)).unwrap();
        let got = parse(&bytes, root).unwrap();
        assert_eq!(got.layout, pane(&["/p/a", "/p/b"], 1));
    }

    #[test]
    fn the_tool_windows_are_kept_without_a_file_and_an_old_session_loads() {
        let root = Path::new("/p");
        let tools = Tools { right: Some("database".into()), ..Tools::default() };
        let s = Session { tools: Some(tools.clone()), ..Session::empty() };
        assert_eq!(parse(&serde_json::to_vec(&s).unwrap(), root), Some(s));
        // Files that are gone from the project do not take the tool windows with them.
        let s = Session { tools: Some(tools.clone()), ..session(pane(&["/q/a"], 0)) };
        assert_eq!(parse(&serde_json::to_vec(&s).unwrap(), root).unwrap().layout, Layout::empty());
        let old = br#"{"version":1,"layout":{"kind":"pane","tabs":["/p/a"],"active":0},"active_pane":0,"files":{},
            "tools":{"left":"project","left_low":null,"bottom":"run","left_size":300.0,"bottom_size":null}}"#;
        let tools = parse(old, root).unwrap().tools.unwrap();
        assert_eq!((tools.left.as_deref(), tools.bottom.as_deref()), (Some("project"), Some("run")));
        assert_eq!(tools.right, None);
    }

    #[test]
    fn broken_old_or_empty_files_are_ignored() {
        let root = Path::new("/p");
        assert!(parse(b"{not json", root).is_none());
        assert!(parse(b"", root).is_none());
        let mut s = session(pane(&["/p/a"], 0));
        s.version = 2;
        assert!(parse(&serde_json::to_vec(&s).unwrap(), root).is_none());
        assert!(parse(&serde_json::to_vec(&session(pane(&["/q/a"], 0))).unwrap(), root).is_none());
        let bad =
            br#"{"version":1,"layout":{"kind":"split","dir":"diagonal","children":[]},"active_pane":0,"files":{}}"#;
        assert!(parse(bad, root).is_none());
    }
}

#[cfg(test)]
mod pinned_tests {
    use super::Tools;

    #[test]
    fn the_pinned_stripe_buttons_survive_a_round_trip_and_an_old_session_has_none() {
        let tools = Tools { pinned: Some(vec!["Git".into()]), ..Tools::default() };
        let back: Tools = serde_json::from_str(&serde_json::to_string(&tools).unwrap()).unwrap();
        assert_eq!(back.pinned, Some(vec!["Git".to_owned()]));
        let old: Tools = serde_json::from_str(r#"{"left":null,"bottom":null}"#).unwrap();
        assert_eq!(old.pinned, None);
    }

    #[test]
    fn the_window_place_comes_back_with_the_session_and_a_tiny_one_is_ignored() {
        use super::{Layout, Session, VERSION, store, window_of};
        let data = std::env::temp_dir().join(format!("ide-gpui-window-{}", std::process::id()));
        let root = std::path::Path::new("/p");
        let session = |window| Session {
            version: VERSION,
            layout: Layout::Pane { tabs: vec!["/p/a.rs".into()], active: 0 },
            active_pane: 0,
            files: Default::default(),
            tools: Some(Tools { window, ..Tools::default() }),
        };
        store(&data, root, Some(&session(Some([10., 20., 900., 700.]))));
        assert_eq!(window_of(&data, root), Some([10., 20., 900., 700.]));
        store(&data, root, Some(&session(Some([0., 0., 10., 10.]))));
        assert_eq!(window_of(&data, root), None);
        std::fs::remove_dir_all(&data).ok();
    }
}
