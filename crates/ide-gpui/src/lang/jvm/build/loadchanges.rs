//! Load Maven Changes, Load Gradle Changes and Load sbt Changes above a build file whose change left the imported project behind.

use crate::edit::editor::DocView;
use gpui_kit::*;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadTool {
    Maven,
    Gradle,
    Sbt,
}

type Files = HashMap<PathBuf, Option<String>>;

#[derive(Default)]
struct Tool {
    /// The files that changed since the last reload.
    changed: Files,
    /// Every file the imported model was read from.
    read: Files,
    /// Saved after the model was last checked against the disk.
    saved: HashSet<PathBuf>,
}

/// The build files of one window that changed since the last reload, by tool. The tools' windows fill it, and the
/// editors tell what they hold unsaved.
#[derive(Default)]
pub struct LoadChanges {
    maven: Tool,
    gradle: Tool,
    sbt: Tool,
    unsaved: HashMap<EntityId, PathBuf>,
    /// When the editors last wrote a file.
    written: HashMap<PathBuf, Instant>,
}

/// How long after an editor wrote a file the watcher's events for it still count as that save.
const OWN_SAVE: Duration = Duration::from_secs(5);

/// A click on the banner's button: the reload to run, of one Gradle build.
pub struct LoadRequested(pub LoadTool, pub Option<String>);

impl EventEmitter<LoadRequested> for LoadChanges {}

impl Tool {
    /// The Gradle build (or `None` inside, for the other tools) the model read `path` for.
    fn build_of(&self, path: &Path) -> Option<&Option<String>> {
        let catalog = || {
            // Any catalog in `gradle/` counts like the default one.
            let name = path.file_name()?.to_str()?;
            self.read.get(&path.with_file_name(CATALOG)).filter(|_| name.ends_with(".versions.toml"))
        };
        self.read.get(path).or_else(catalog)
    }
}

/// The version catalog Gradle reads by itself, relative to `gradle/`.
pub const CATALOG: &str = "libs.versions.toml";

impl LoadChanges {
    fn tool(&mut self, tool: LoadTool) -> &mut Tool {
        match tool {
            LoadTool::Maven => &mut self.maven,
            LoadTool::Gradle => &mut self.gradle,
            LoadTool::Sbt => &mut self.sbt,
        }
    }

    /// The files of `tool` that offer the reload, each with the folder of its Gradle build.
    pub fn set(&mut self, tool: LoadTool, files: Files, cx: &mut Context<Self>) {
        let own = &mut self.tool(tool).changed;
        if *own != files {
            *own = files;
            cx.notify();
        }
    }

    /// The files the model of `tool` was read from: unsaved text in one offers the reload too. None while it reloads.
    pub fn read_from(&mut self, tool: LoadTool, files: Files, cx: &mut Context<Self>) {
        let own = &mut self.tool(tool).read;
        if *own != files {
            *own = files;
            cx.notify();
        }
    }

    /// The model of `tool` was compared with the files on disk.
    pub fn checked(&mut self, tool: LoadTool, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.tool(tool).saved).is_empty() {
            cx.notify();
        }
    }

    /// The editor `view` holds unsaved text of `path`, or no longer does.
    pub fn set_unsaved(&mut self, view: EntityId, path: Option<&Path>, cx: &mut Context<Self>) {
        if self.unsaved.get(&view).map(PathBuf::as_path) != path {
            match path {
                Some(path) => self.unsaved.insert(view, path.to_path_buf()),
                None => self.unsaved.remove(&view),
            };
            cx.notify();
        }
    }

    /// `path` was written: the offer stays until its tool has compared the model with it.
    pub fn saved(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.written.insert(path.to_path_buf(), Instant::now());
        for tool in [&mut self.maven, &mut self.gradle, &mut self.sbt] {
            if tool.build_of(path).is_some() && tool.saved.insert(path.to_path_buf()) {
                cx.notify();
            }
        }
    }

    /// Whether something other than an editor's save changed `path`: a VCS update, another tool.
    pub fn from_outside(&self, path: &Path) -> bool {
        self.written.get(path).is_none_or(|at| at.elapsed() > OWN_SAVE)
    }

    /// The unsaved files of `tool`, only those of the Gradle build in `dir` when given.
    pub fn unsaved(&self, tool: LoadTool, dir: Option<&str>) -> HashSet<PathBuf> {
        let files = match tool {
            LoadTool::Maven => &self.maven,
            LoadTool::Gradle => &self.gradle,
            LoadTool::Sbt => &self.sbt,
        };
        let of = |p: &&PathBuf| files.build_of(p).is_some_and(|b| dir.is_none() || b.as_deref() == dir);
        self.unsaved.values().filter(of).cloned().collect()
    }

    pub fn of(&self, path: &Path) -> Option<(LoadTool, Option<String>)> {
        let all = [(LoadTool::Maven, &self.maven), (LoadTool::Gradle, &self.gradle), (LoadTool::Sbt, &self.sbt)];
        all.into_iter().find_map(|(tool, files)| {
            if let Some(dir) = files.changed.get(path) {
                return Some((tool, dir.clone()));
            }
            let dir = files.build_of(path)?;
            let edited = self.unsaved.values().chain(&files.saved).any(|p| files.build_of(p) == Some(dir))
                || files.changed.values().any(|changed| changed == dir);
            edited.then(|| (tool, dir.clone()))
        })
    }
}

/// Runs the reload `then` of a tool window that the user asked for, once the `unsaved` build files are written. Nothing
/// runs when one is not.
pub fn save_then<T: 'static>(
    this: &mut T,
    workspace: &WeakEntity<crate::shell::workspace::Workspace>,
    unsaved: HashSet<PathBuf>,
    then: impl FnOnce(&mut T, &mut Context<T>) + 'static,
    cx: &mut Context<T>,
) {
    if unsaved.is_empty() {
        return then(this, cx);
    }
    let workspace = workspace.clone();
    cx.spawn(async move |this, cx| {
        let save = |w: &mut crate::shell::workspace::Workspace, cx: &mut Context<_>| {
            w.editors().clone().update(cx, |e, cx| e.save_files(&unsaved, cx))
        };
        let Ok(saves) = workspace.update(cx, save) else { return };
        if saves.await {
            this.update(cx, then).ok();
        }
    })
    .detach();
}

/// Whether an editor of `path` can show the banner.
pub fn applies(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let within = |dir: &str| path.parent().is_some_and(|d| d.file_name().is_some_and(|n| n == dir));
    // A `<module>` can name any XML file.
    [".xml", ".gradle", ".gradle.kts", ".sbt", ".versions.toml"].iter().any(|e| name.ends_with(e))
        || matches!(&*name, "gradle.properties" | "gradle-wrapper.properties")
        || (name.ends_with(".scala") || name == "build.properties") && within("project")
        || within(".mvn")
}

pub fn banner(changes: &Entity<LoadChanges>, path: &Path, cx: &mut Context<DocView>) -> Option<AnyElement> {
    use gpui_kit::component::Sizable as _;
    use gpui_kit::component::button::Button;
    let (tool, dir) = changes.read(cx).of(path)?;
    let (icon, label) = match tool {
        LoadTool::Maven => ("maven-load-changes", "Load Maven Changes"),
        LoadTool::Gradle => ("gradle-load-changes", "Load Gradle Changes"),
        LoadTool::Sbt => ("sbt-load-changes", "Load sbt Changes"),
    };
    let p = *crate::ui::theme::palette(cx);
    let changes = changes.clone();
    Some(
        div()
            .debug_selector(|| "load-changes-banner".into())
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .bg(p.feedback_warning)
            .child(crate::ui::icons::icon(icon, crate::ui::theme::metrics::ICON, cx))
            .child(div().flex_1().child("Build files changed since the last reload"))
            .child(
                Button::new("load-changes")
                    .debug_selector(|| "load-changes".into())
                    .small()
                    .label(label)
                    .on_click(move |_, _, cx| changes.update(cx, |_, cx| cx.emit(LoadRequested(tool, dir.clone())))),
            )
            .into_any_element(),
    )
}
