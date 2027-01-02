//! "This project is not loaded" above a build file that project detection does not reach (deep in the project, in a
//! module's resources): Load Project adds its folder to `projectStructure.linkedProjects`, Skip stops offering it and
//! the ones below. Maven, Gradle and sbt builds are linked from their tool windows.

use crate::backend::{Backend, BackendEvent};
use gpui_kit::*;
use ide_core::IdeEvent;
use ide_host::ops;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const SKIPPED: &str = "skipped-projects";

/// The files `ide-run` detects projects by. Go and .NET are missing: their projects are found at any depth.
const BUILD_FILES: &[&str] = &[
    "package.json",
    "deno.json",
    "deno.jsonc",
    "Cargo.toml",
    "pyproject.toml",
    "setup.py",
    "setup.cfg",
    "requirements.txt",
    "pytest.ini",
    "tox.ini",
    "manage.py",
    "composer.json",
    "phpunit.xml",
    "phpunit.xml.dist",
    "phpunit.dist.xml",
    "Gemfile",
    "Rakefile",
    "rakefile",
    "Rakefile.rb",
    "config.ru",
    "rebar.config",
    "mix.exs",
    "gleam.toml",
    "CMakeLists.txt",
    "build.zig",
    "Package.swift",
    "Makefile",
    "makefile",
    "GNUmakefile",
    "justfile",
    "Justfile",
    ".justfile",
    "project.godot",
    "pubspec.yaml",
];

/// Whether an editor of `path` can show the banner.
pub fn applies(path: &Path) -> bool {
    path.file_name().and_then(|n| n.to_str()).is_some_and(|n| BUILD_FILES.contains(&n))
}

/// Whether a build file in `dir` (project-relative, `/`) can be a project of its own, not build output, a dependency,
/// tool data or test data.
fn can_hold_project(dir: &str) -> bool {
    let parts: Vec<&str> = dir.split('/').collect();
    let output =
        |d: &&str| d.starts_with('.') || matches!(*d, "target" | "build" | "out" | "dist" | "vendor" | "node_modules");
    let tests = |w: &[&str]| w[0] == "src" && (w[1] == "test" || w[1].len() > 4 && w[1].ends_with("Test"));
    !parts.iter().any(output) && !parts.windows(2).any(tests)
}

fn is_skipped(dir: &str, skipped: &[String]) -> bool {
    skipped.iter().any(|s| dir.strip_prefix(s.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('/')))
}

pub struct Unlinked {
    backend: Backend,
    path: PathBuf,
    /// The project and the folder in it that loading would add.
    offered: Option<(PathBuf, String)>,
    task: Option<Task<()>>,
    _events: Subscription,
}

impl Unlinked {
    pub fn new(backend: Backend, path: PathBuf, cx: &mut Context<Self>) -> Self {
        let events = cx.subscribe(&backend.events.clone(), |this, _, event: &BackendEvent, cx| match event {
            BackendEvent::Ide(IdeEvent::SettingsChanged { key })
                if key.is_empty() || key == "settings.toml" || key.starts_with("projectStructure") =>
            {
                this.check(cx)
            }
            BackendEvent::Ide(IdeEvent::ProjectTrustChanged { trusted: true, .. }) => this.check(cx),
            BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, .. })
                if created.iter().chain(modified).chain(removed).any(|p| **p == *this.path) =>
            {
                this.check(cx)
            }
            _ => {}
        });
        let mut this = Self { backend, path, offered: None, task: None, _events: events };
        this.check(cx);
        this
    }

    pub fn offered(&self) -> Option<&str> {
        self.offered.as_ref().map(|(_, dir)| dir.as_str())
    }

    fn check(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.path.parent().map(Path::to_path_buf) else { return };
        let data = self.backend.dirs.data.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let root = host.project_root(&w)?;
            let Ok(rel) = folder.strip_prefix(&root) else { return Ok(None) };
            let dir = rel.to_string_lossy().replace('\\', "/");
            // The root's own build files are always detected.
            if dir.is_empty() || !can_hold_project(&dir) {
                return Ok(None);
            }
            let skipped: BTreeMap<PathBuf, Vec<String>> =
                crate::app::session::ui_load(&data, SKIPPED).unwrap_or_default();
            if skipped.get(&root).is_some_and(|s| is_skipped(&dir, s)) {
                return Ok(None);
            }
            let ids = ops::run::run_linkable_configs(&host, &w, folder.clone()).await?;
            if ids.is_empty() {
                return Ok(None);
            }
            // A workspace member's configurations are named after its package, not its folder.
            let configs = ops::run::run_configs(&host, &w).await?;
            let loaded = configs.iter().any(|c| {
                let here = || c.cwd.as_deref().is_some_and(|cwd| root.join(cwd) == folder);
                ids.contains(&c.id) || (c.kind == "npm" && c.detected && here())
            });
            Ok((!loaded).then_some((root, dir)))
        });
        self.task = Some(cx.spawn(async move |this, cx| {
            let offered = task.await.ok().flatten();
            this.update(cx, |this, cx| {
                if this.offered != offered {
                    this.offered = offered;
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let Some((_, dir)) = self.offered.take() else { return };
        cx.notify();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let key = "projectStructure.linkedProjects";
            let mut linked: Vec<String> = crate::backend::project_setting(&host, &w, key).await?;
            if !linked.contains(&dir) {
                linked.push(dir);
            }
            let value = serde_json::json!(linked).to_string();
            let scope = ide_workspace::SettingsScope::Project;
            ops::project::settings_set(&host, &w, scope, key.into(), value).map(drop)
        });
        // Its result comes with the change of the settings; a failed write offers the project again.
        self.task = Some(cx.spawn(async move |this, cx| {
            if let Err(e) = task.await {
                this.update(cx, |this, cx| {
                    this.backend.emit(IdeEvent::Notify {
                        level: ide_core::event::NotifyLevel::Error,
                        title: e.message,
                        body: None,
                    });
                    this.check(cx);
                })
                .ok();
            }
        }));
    }

    fn skip(&mut self, cx: &mut Context<Self>) {
        let Some((root, dir)) = self.offered.take() else { return };
        let data = &self.backend.dirs.data;
        let mut skipped: BTreeMap<PathBuf, Vec<String>> =
            crate::app::session::ui_load(data, SKIPPED).unwrap_or_default();
        skipped.entry(root).or_default().push(dir);
        crate::app::session::ui_store(data, SKIPPED, &skipped);
        cx.notify();
    }
}

pub fn banner(unlinked: &Entity<Unlinked>, cx: &mut Context<crate::edit::editor::DocView>) -> Option<AnyElement> {
    use gpui_kit::component::Sizable as _;
    use gpui_kit::component::button::Button;
    unlinked.read(cx).offered()?;
    let p = *crate::ui::theme::palette(cx);
    let button = |id: &'static str, label: &'static str, run: fn(&mut Unlinked, &mut Context<Unlinked>)| {
        let unlinked = unlinked.clone();
        Button::new(id)
            .debug_selector(move || id.into())
            .small()
            .label(crate::app::locale::text(label))
            .on_click(move |_, _, cx| unlinked.update(cx, run))
    };
    Some(
        div()
            .debug_selector(|| "unlinked-banner".into())
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .bg(p.feedback_warning)
            .child(crate::ui::icons::icon("warning", px(16.), cx))
            .child(div().flex_1().min_w_0().child(crate::app::locale::text("This project is not loaded")))
            .child(button("unlinked-load", "Load Project", Unlinked::load))
            .child(button("unlinked-skip", "Skip", Unlinked::skip))
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn build_output_dependencies_and_test_data_are_not_offered() {
        for dir in ["src/main/resources/webapp", "a/b/c/d/tool"] {
            assert!(can_hold_project(dir), "{dir}");
        }
        for dir in ["a/node_modules/x", "target/x", ".venv/x", "src/test/resources/x", "m/src/integrationTest/x"] {
            assert!(!can_hold_project(dir), "{dir}");
        }
        let skipped = ["a/b".to_owned()];
        assert!(is_skipped("a/b", &skipped) && is_skipped("a/b/c", &skipped) && !is_skipped("a/bc", &skipped));
    }
}
