//! The banner above a migration, or a generated table class, that jOOQ's generated classes are behind: which tables and
//! columns differ, with Regenerate jOOQ Sources and Ignore. The host compares them (`ide_host::ops::jooq`).

use super::RegenerateJooqSources;
use crate::app::backend::{Backend, BackendEvent};
use gpui_kit::*;
use ide_core::IdeEvent;
use ide_host::ops::jooq::{JooqDifference, jooq_stale};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

const IGNORED: &str = "ignored-jooq-differences";
/// The generator writes its files one after the other.
const DELAY: Duration = Duration::from_millis(800);
/// How many tables and columns the banner names.
const SHOWN: usize = 3;

/// Whether an editor of `path` can show the banner.
pub fn applies(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "sql") || is_class(path)
}

/// Whether `path` is where the generator writes a table class: `…/tables/Orders.kt`.
fn is_class(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "kt" || e == "java")
        && path.parent().and_then(Path::file_name).is_some_and(|dir| dir == "tables")
}

type Ignored = BTreeMap<PathBuf, BTreeSet<String>>;

fn name(difference: &JooqDifference) -> String {
    match &difference.column {
        Some(column) => format!("{}.{column}", difference.table),
        None => difference.table.clone(),
    }
}

/// The names of what differs, the first few when there are many.
fn names(found: &[String]) -> String {
    let more = if found.len() > SHOWN { ", \u{2026}" } else { "" };
    found[..found.len().min(SHOWN)].join(", ") + more
}

pub struct Stale {
    backend: Backend,
    path: PathBuf,
    /// The project and the names of what differs, without what was ignored.
    found: Option<(PathBuf, Vec<String>)>,
    task: Option<Task<()>>,
    _events: Subscription,
}

impl Stale {
    pub fn new(backend: Backend, path: PathBuf, cx: &mut Context<Self>) -> Self {
        let events = cx.subscribe(&backend.events.clone(), |this, _, event: &BackendEvent, cx| match event {
            // Generated folders are often excluded: the end of a run is all that tells of a change in them.
            BackendEvent::Ide(
                IdeEvent::RunExited { .. }
                | IdeEvent::ExcludedDirsChanged { .. }
                | IdeEvent::ProjectTrustChanged { trusted: true, .. },
            ) => this.check(true, cx),
            BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, .. }) => {
                let build = |p: &Path| {
                    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
                    name.starts_with("build.gradle") || name == "pom.xml"
                };
                if created.iter().chain(modified).chain(removed).any(|p| applies(p) || build(p)) {
                    this.check(true, cx)
                }
            }
            // The build tells where the classes are generated.
            BackendEvent::BuildLoaded => this.check(false, cx),
            _ => {}
        });
        let mut this = Self { backend, path, found: None, task: None, _events: events };
        this.check(false, cx);
        this
    }

    pub fn found(&self) -> Option<&[String]> {
        self.found.as_ref().map(|(_, names)| names.as_slice())
    }

    fn check(&mut self, later: bool, cx: &mut Context<Self>) {
        self.task = Some(cx.spawn(async move |this, cx| {
            if later {
                cx.background_executor().timer(DELAY).await;
            }
            let asked = this.update(cx, |this, cx| {
                let (path, data) = (this.path.clone(), this.backend.dirs.data.clone());
                this.backend.call_trusted(cx, move |host, w| async move {
                    let found = jooq_stale(&host, &w, path.into()).await?;
                    if found.is_empty() {
                        return Ok(None);
                    }
                    let root = host.project(&w)?.root.clone();
                    let ignored: Ignored = crate::app::session::ui_load(&data, IGNORED).unwrap_or_default();
                    let ignored = ignored.get(&root);
                    let names: Vec<String> =
                        found.iter().map(name).filter(|n| !ignored.is_some_and(|i| i.contains(n))).collect();
                    Ok((!names.is_empty()).then_some((root, names)))
                })
            });
            let Ok(asked) = asked else { return };
            let found = asked.await.ok().flatten();
            this.update(cx, |this, cx| {
                if this.found != found {
                    this.found = found;
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    fn ignore(&mut self, cx: &mut Context<Self>) {
        let Some((root, names)) = self.found.take() else { return };
        let data = &self.backend.dirs.data;
        let mut ignored: Ignored = crate::app::session::ui_load(data, IGNORED).unwrap_or_default();
        ignored.entry(root).or_default().extend(names);
        crate::app::session::ui_store(data, IGNORED, &ignored);
        cx.notify();
    }
}

pub fn banner(stale: &Entity<Stale>, cx: &mut Context<crate::edit::editor::DocView>) -> Option<AnyElement> {
    use gpui_kit::component::Sizable as _;
    use gpui_kit::component::button::Button;
    let names = names(stale.read(cx).found()?);
    let text = crate::app::locale::message("Generated jOOQ sources are out of date: {names}", "names", &names);
    let p = *crate::ui::theme::palette(cx);
    let stale = stale.clone();
    Some(
        div()
            .debug_selector(|| "jooq-stale-banner".into())
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .bg(p.feedback_warning)
            .child(crate::ui::icons::icon("warning", px(16.), cx))
            .child(div().flex_1().min_w_0().truncate().child(text))
            .child(
                Button::new("jooq-stale-regenerate")
                    .debug_selector(|| "jooq-stale-regenerate".into())
                    .small()
                    .label(crate::app::locale::text("Regenerate jOOQ Sources"))
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(RegenerateJooqSources), cx)),
            )
            .child(
                Button::new("jooq-stale-ignore")
                    .debug_selector(|| "jooq-stale-ignore".into())
                    .small()
                    .label(crate::app::locale::text("Ignore"))
                    .on_click(move |_, _, cx| stale.update(cx, |s, cx| s.ignore(cx))),
            )
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn migrations_and_table_classes_can_show_it() {
        assert!(applies(Path::new("/p/db/migration/V1__a.sql")));
        assert!(applies(Path::new("/p/com/example/db/tables/Orders.java")));
        assert!(!applies(Path::new("/p/com/example/Orders.kt")));
    }

    #[test]
    fn many_names_are_cut() {
        let all = ["a", "b.c", "d", "e"].map(str::to_owned);
        assert_eq!(names(&all[..2]), "a, b.c");
        assert_eq!(names(&all), "a, b.c, d, \u{2026}");
    }
}
