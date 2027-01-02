//! The banner above a migration, or a generated table class, that jOOQ's generated classes are behind: which tables and
//! columns differ, with Regenerate jOOQ Sources and Ignore. The host compares them (`ide_host::ops::jooq`).

use super::RegenerateJooqSources;
use crate::backend::{Backend, BackendEvent};
use gpui_kit::*;
use ide_core::IdeEvent;
use ide_host::ops::jooq::{JooqDifference, jooq_stale};
use std::collections::{BTreeMap, BTreeSet, HashMap};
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

/// The project and the names of what differs, without what was ignored.
type Found = Option<(PathBuf, Vec<String>)>;

pub struct Stale {
    path: PathBuf,
    found: Found,
    /// The question that `found` answers.
    answered: u64,
    checks: Entity<Checks>,
}

/// Asks the host for all open files of a window together: it compares a module once for all of them.
pub struct Checks {
    backend: Backend,
    open: Vec<WeakEntity<Stale>>,
    /// Those that were not asked about yet.
    new: Vec<WeakEntity<Stale>>,
    /// How many questions were asked.
    asked: u64,
    /// For the files that were opened, and for all of them.
    tasks: [Option<Task<()>>; 2],
    _events: Subscription,
}

/// The checks of each window, by its events.
#[derive(Default)]
struct Shared(HashMap<EntityId, WeakEntity<Checks>>);

impl Global for Shared {}

impl Checks {
    fn of(backend: &Backend, cx: &mut App) -> Entity<Self> {
        let window = backend.events.entity_id();
        if let Some(known) = cx.default_global::<Shared>().0.get(&window).and_then(WeakEntity::upgrade) {
            return known;
        }
        let checks = cx.new(|cx| Self::new(backend.clone(), cx));
        let all = &mut cx.default_global::<Shared>().0;
        all.retain(|_, checks| checks.upgrade().is_some());
        all.insert(window, checks.downgrade());
        checks
    }

    fn new(backend: Backend, cx: &mut Context<Self>) -> Self {
        let events = cx.subscribe(&backend.events.clone(), |this, _, event: &BackendEvent, cx| match event {
            // Generated folders are often excluded: the end of a run is all that tells of a change in them.
            BackendEvent::Ide(
                IdeEvent::RunExited { .. }
                | IdeEvent::ExcludedDirsChanged { .. }
                | IdeEvent::ProjectTrustChanged { trusted: true, .. },
            ) => this.check_all(DELAY, cx),
            BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, .. }) => {
                let build = |p: &Path| {
                    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
                    // Convention plugins as well.
                    name.ends_with(".gradle.kts") || name.ends_with(".gradle") || name == "pom.xml"
                };
                if created.iter().chain(modified).chain(removed).any(|p| applies(p) || build(p)) {
                    this.check_all(DELAY, cx)
                }
            }
            // The build tells where the classes are generated.
            BackendEvent::BuildLoaded => this.check_all(Duration::ZERO, cx),
            _ => {}
        });
        Self { backend, open: Vec::new(), new: Vec::new(), asked: 0, tasks: [None, None], _events: events }
    }

    /// How many questions were asked of the host.
    pub fn asked(&self) -> u64 {
        self.asked
    }

    /// Files that are opened one after the other, as at the start, are asked about together.
    fn opened(&mut self, editor: WeakEntity<Stale>, cx: &mut Context<Self>) {
        self.open.push(editor.clone());
        self.new.push(editor);
        self.tasks[0] = Some(cx.spawn(async move |this, cx| {
            let asked = this.update(cx, |this, cx| this.ask(this.new.clone(), cx));
            let Ok(answer) = asked else { return };
            answer.await;
            this.update(cx, |this, _| this.new.clear()).ok();
        }));
    }

    fn check_all(&mut self, delay: Duration, cx: &mut Context<Self>) {
        self.tasks[1] = Some(cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let asked = this.update(cx, |this, cx| {
                this.open.retain(|editor| editor.upgrade().is_some());
                this.ask(this.open.clone(), cx)
            });
            if let Ok(answer) = asked {
                answer.await;
            }
        }));
    }

    fn ask(&mut self, editors: Vec<WeakEntity<Stale>>, cx: &mut Context<Self>) -> Task<()> {
        let (editors, paths): (Vec<_>, Vec<_>) =
            editors.into_iter().filter_map(|e| Some((e.clone(), e.upgrade()?.read(cx).path.clone()))).unzip();
        if paths.is_empty() {
            return Task::ready(());
        }
        self.asked += 1;
        let (number, data) = (self.asked, self.backend.dirs.data.clone());
        let found = self.backend.call_trusted(cx, move |host, w| async move {
            let found = jooq_stale(&host, &w, paths.into_iter().map(Into::into).collect()).await?;
            if found.iter().all(Vec::is_empty) {
                return Ok(Vec::new());
            }
            let root = host.project_root(&w)?;
            let ignored: Ignored = crate::app::session::ui_load(&data, IGNORED).unwrap_or_default();
            let ignored = ignored.get(&root);
            let named = |found: Vec<JooqDifference>| {
                let names = found.iter().map(name).filter(|n| !ignored.is_some_and(|i| i.contains(n)));
                let names: Vec<String> = names.collect();
                (!names.is_empty()).then(|| (root.clone(), names))
            };
            Ok(found.into_iter().map(named).collect::<Vec<Found>>())
        });
        cx.spawn(async move |_, cx| {
            let mut found = found.await.unwrap_or_default().into_iter();
            for editor in editors {
                let found = found.next().flatten();
                editor.update(cx, |editor, cx| editor.answer(number, found, cx)).ok();
            }
        })
    }
}

impl Stale {
    pub fn new(backend: Backend, path: PathBuf, cx: &mut Context<Self>) -> Self {
        let checks = Checks::of(&backend, cx);
        let editor = cx.weak_entity();
        // Once this entity is there to be read.
        cx.defer({
            let checks = checks.clone();
            move |cx| checks.update(cx, |checks, cx| checks.opened(editor, cx))
        });
        Self { path, found: None, answered: 0, checks }
    }

    pub fn found(&self) -> Option<&[String]> {
        self.found.as_ref().map(|(_, names)| names.as_slice())
    }

    pub fn checks(&self) -> &Entity<Checks> {
        &self.checks
    }

    fn answer(&mut self, number: u64, found: Found, cx: &mut Context<Self>) {
        if number < self.answered {
            return;
        }
        self.answered = number;
        if self.found != found {
            self.found = found;
            cx.notify();
        }
    }

    fn ignore(&mut self, cx: &mut Context<Self>) {
        let Some((root, names)) = self.found.take() else { return };
        let data = self.checks.read(cx).backend.dirs.data.clone();
        let mut ignored: Ignored = crate::app::session::ui_load(&data, IGNORED).unwrap_or_default();
        ignored.entry(root).or_default().extend(names);
        crate::app::session::ui_store(&data, IGNORED, &ignored);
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
