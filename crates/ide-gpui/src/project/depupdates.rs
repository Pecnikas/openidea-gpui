//! Newer versions of the dependencies a manifest declares, from the registry of its packages (Maven Central, npm,
//! PyPI, the Go proxy): a hint on the version ("Newer version available") and an Alt+Enter fix that writes the newer
//! one. A version the requirement already allows is no news: installing again brings it.

use crate::code::lsp::Slot;
use crate::edit::editor::DocView;
use gpui_kit::component::input::{CodeActionProvider, EditorState};
use gpui_kit::*;
use ide_core::Severity;
use std::ops::Range;
use std::path::Path;
use std::time::Duration;

/// How long after the last edit the versions are asked for again.
const DELAY: Duration = Duration::from_millis(800);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Update {
    /// Byte range of the version in the text it was found in.
    pub range: Range<usize>,
    pub package: String,
    pub latest: String,
    pub replacement: String,
}

#[derive(Default)]
pub struct Updates {
    pub items: Vec<Update>,
    /// Shown as information, as in `Cargo.toml`; those of Gradle and Maven are warnings.
    quiet: bool,
    task: Option<Task<()>>,
    slot: Slot,
}

pub fn applies(path: &Path) -> bool {
    use ide_workspace::dependencies::{gradle, python};
    let named = |n: &str| {
        gradle::is_gradle_file(n)
            || ide_build::maven::pom_name_ok(n)
            || matches!(n, "package.json" | "pyproject.toml" | "go.mod")
    };
    path.file_name().and_then(|n| n.to_str()).is_some_and(named) || python::is_requirements_path(path, None)
}

pub fn message(update: &Update) -> String {
    format!("Newer version available: {}", update.latest)
}

/// The hints as problems of the file, shown with its diagnostics.
pub fn diags(updates: &Updates) -> Vec<crate::code::lsp::Diag> {
    updates
        .items
        .iter()
        .map(|u| crate::code::lsp::Diag {
            range: u.range.clone(),
            severity: if updates.quiet { Severity::Info } else { Severity::Warning },
            message: message(u),
            typo: false,
            unnecessary: false,
        })
        .collect()
}

/// Asks for the versions again once the text has rested; the old hints go at once, their ranges no longer hold.
pub fn schedule(view: &mut DocView, now: bool, cx: &mut Context<DocView>) {
    if !applies(&view.path) {
        return;
    }
    let Some(provider) = view.provider() else { return };
    let name = view.path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let jvm = ide_workspace::dependencies::gradle::is_gradle_file(name) || ide_build::maven::pom_name_ok(name);
    view.updates.quiet = !jvm;
    let had = !view.updates.items.is_empty();
    view.updates.items.clear();
    if had {
        view.refresh_extra_diags(cx);
    }
    let slot = view.updates.slot.clone();
    view.updates.task = Some(cx.spawn(async move |this, cx| {
        if !now {
            cx.background_executor().timer(DELAY).await;
        }
        let blocked = |v: &DocView| v.backend.host.background_requests_blocked();
        if this.read_with(cx, |v, _| blocked(v)).unwrap_or(true) {
            return;
        }
        let Ok(task) = this.update(cx, |v, cx| {
            let len = v.state.read(cx).text().len();
            provider.ask(&slot, len, cx, |host, w, id, doc| async move {
                ide_host::ops::dependencies::dependency_versions(&host, &w, doc, None, id).await
            })
        }) else {
            return;
        };
        let Ok(found) = task.await else { return };
        this.update(cx, |v, cx| {
            let text = v.state.read(cx).text().clone();
            let whole = text.to_string();
            let byte = |at: u32| {
                let mut seen = 0u32;
                whole.char_indices().find_map(|(b, c)| {
                    let here = seen;
                    seen += c.len_utf16() as u32;
                    (here >= at).then_some(b)
                })
            };
            v.updates.items = found
                .into_iter()
                .filter_map(|d| {
                    let update = d.update?;
                    let start = byte(d.dependency.from)?;
                    let end = byte(d.dependency.to).unwrap_or(whole.len());
                    Some(Update {
                        range: start..end,
                        package: d.dependency.package,
                        latest: update.latest,
                        replacement: update.replacement,
                    })
                })
                .collect();
            v.refresh_extra_diags(cx);
        })
        .ok();
    }));
}

/// Alt+Enter on a version with a newer one: "Change to X".
pub struct Fix {
    pub view: WeakEntity<DocView>,
}

impl Fix {
    fn title(update: &Update) -> String {
        format!("Change to {}", update.replacement)
    }

    fn action(update: &Update) -> lsp_types::CodeAction {
        lsp_types::CodeAction {
            title: Self::title(update),
            kind: Some(lsp_types::CodeActionKind::QUICKFIX),
            is_preferred: Some(true),
            data: Some(update.range.start.into()),
            ..Default::default()
        }
    }

    /// The update an action was made for: two dependencies can share the same "Change to X" title.
    fn pick<'a>(items: &'a [Update], action: &lsp_types::CodeAction) -> Option<&'a Update> {
        let start = action.data.as_ref()?.as_u64()? as usize;
        items.iter().find(|u| u.range.start == start)
    }

    pub fn install(view: WeakEntity<DocView>, state: &mut EditorState) {
        state.lsp_mut().code_action_providers.push(std::rc::Rc::new(Fix { view }));
    }
}

impl CodeActionProvider for Fix {
    fn id(&self) -> SharedString {
        "dependency-updates".into()
    }

    fn code_actions(
        &self,
        _: Entity<EditorState>,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        let Some(view) = self.view.upgrade() else { return Task::ready(Ok(Vec::new())) };
        let actions = view
            .read(cx)
            .updates
            .items
            .iter()
            .filter(|u| u.range.start <= range.end && range.start <= u.range.end)
            .map(Self::action)
            .collect();
        Task::ready(Ok(actions))
    }

    fn perform_code_action(
        &self,
        _: Entity<EditorState>,
        action: lsp_types::CodeAction,
        _: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        let view = self.view.clone();
        // The kit calls this inside `state.update`: the edit waits for the next turn.
        window.spawn(cx, async move |cx| {
            view.update_in(cx, |v, window, cx| {
                let found = Self::pick(&v.updates.items, &action).cloned();
                let Some(update) = found else { return };
                let text = v.state.read(cx).text().clone();
                if update.range.end > text.len() {
                    return;
                }
                v.replace_text(update.range.clone(), update.replacement.clone(), window, cx);
                v.updates.items.retain(|u| u != &update);
                v.refresh_extra_diags(cx);
            })?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn scripts_and_catalogs_are_checked() {
        assert!(applies(Path::new("/p/app/build.gradle.kts")));
        assert!(applies(Path::new("/p/build.gradle")));
        assert!(applies(Path::new("/p/app/pom.xml")));
        assert!(applies(Path::new("/p/gradle/libs.versions.toml")));
        for name in ["web/package.json", "pyproject.toml", "requirements-dev.txt", "go.mod"] {
            assert!(applies(&Path::new("/p").join(name)), "{name}");
        }
        assert!(!applies(Path::new("/p/Cargo.toml")), "`manifest` checks it");
        assert!(!applies(Path::new("/p/tsconfig.json")) && !applies(Path::new("/p/go.sum")));
        assert!(!applies(Path::new("/p/src/Main.kt")));
    }

    #[test]
    fn an_action_changes_its_own_dependency_when_titles_match() {
        let update = |start| Update {
            range: start..start + 5,
            package: "p".into(),
            latest: "3.0.1".into(),
            replacement: "3.0.1".into(),
        };
        let items = vec![update(10), update(40)];
        let action = Fix::action(&items[1]);
        assert_eq!(Fix::pick(&items, &action), Some(&items[1]));
    }
}
