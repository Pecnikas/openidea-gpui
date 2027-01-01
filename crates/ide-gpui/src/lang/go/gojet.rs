//! Regenerate go-jet Code: generates the code of the module of the open file again, from a data source of the project.
//! The host builds the command and gives it the password (`ide_host::ops::gojet`). The generated code is compared with
//! the connected databases (`stale.rs`), and its tables are shown in the Database tool window.

use crate::app::backend::BackendEvent;
use crate::database::db::Node;
use crate::edit::editor::DocView;
use crate::shell::workspace::Workspace;
use crate::ui::chooser::{Item, Picked};
use crate::ui::prompt::Level;
use gpui_kit::*;
use ide_core::{Diagnostic, IdeEvent, Pos, Severity};
use ide_db::{DataSource, DbDriver};
use ide_host::ops::gojet::{GoJetFile, is_generated};
use ide_host::ops::{db, gojet};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

mod stale;

actions!(gojet, [RegenerateGoJetCode, ShowGoJetTable]);

pub const SHOW: &str = "Show Table in Database";
pub const PRODUCER: &str = "go-jet-stale";
/// The producer of the names that no field of the result struct takes.
pub const ALIASES: &str = "go-jet-alias";
/// The generator writes its files one after the other.
const DELAY: Duration = Duration::from_millis(800);

pub const TITLE: &str = "Regenerate go-jet Code\u{2026}";

/// Whether the command belongs in the menu of a Go file with this text.
pub fn applies(text: &str) -> bool {
    is_generated(text) || gojet::is_generator(text)
}

#[derive(Default)]
pub struct AliasCheck {
    task: Option<Task<()>>,
    published: bool,
}

/// Checks the names of the columns again once the text has rested (`now`: at once).
pub fn schedule(view: &mut DocView, now: bool, cx: &mut Context<DocView>) {
    if view.language != "go" || view.read_only {
        return;
    }
    view.go_jet.task = Some(cx.spawn(async move |this, cx| {
        if !now {
            cx.background_executor().timer(Duration::from_millis(500)).await;
        }
        let asked = this.update(cx, |v, cx| {
            let (of, path) = (v.text(cx), v.path.clone());
            if !of.contains("go-jet/jet") && !v.go_jet.published {
                return None;
            }
            let text = of.clone();
            let task = v.backend.call_trusted(cx, move |host, w| async move {
                gojet::go_jet_aliases(&host, &w, path.into(), text).await
            });
            Some((of, task))
        });
        let Ok(Some((of, task))) = asked else { return };
        let found = task.await.unwrap_or_default();
        this.update(cx, |v, cx| {
            if v.text(cx) != of || found.is_empty() && !v.go_jet.published {
                return;
            }
            v.go_jet.published = !found.is_empty();
            let message = |name: &str, into: &str| format!("'{into}' has no field with the tag db:\"{name}\"");
            let found = found.iter().map(|a| warning(&of, a.from as usize..a.to as usize, message(&a.name, &a.into)));
            let (path, found) = (v.path.clone(), found.collect());
            v.intel.clone().update(cx, |i, cx| i.publish(path, ALIASES, found, cx));
        })
        .ok();
    }));
}

/// The struct may be in another file, which changed.
pub fn on_editor_event(view: &mut DocView, event: &BackendEvent, cx: &mut Context<DocView>) {
    let go = |p: &ide_core::IpcPath| p.extension().is_some_and(|e| e == "go");
    if let BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, .. }) = event
        && [created, modified, removed].iter().any(|all| all.iter().any(go))
    {
        schedule(view, false, cx);
    }
}

fn warning(text: &str, range: std::ops::Range<usize>, message: String) -> Diagnostic {
    let at = |byte: usize| {
        let (line, col) = ide_language::django::line_col(text, byte);
        Pos { line, col }
    };
    Diagnostic {
        range: ide_core::Range { start: at(range.start), end: at(range.end) },
        severity: Severity::Warning,
        message,
        source: Some("go-jet".into()),
        code: None,
        unnecessary: false,
        deprecated: false,
        server: None,
    }
}

/// Whether a Go file with this text can name go-jet's tables.
pub fn names_tables(text: &str) -> bool {
    is_generated(text) || text.contains("/table\"") || text.contains("/view\"")
}

#[derive(Default)]
pub struct Check {
    task: Option<Task<()>>,
    published: BTreeSet<PathBuf>,
}

/// A database was read, or the generated code changed.
pub fn on_event(ws: &mut Workspace, event: &BackendEvent, cx: &mut Context<Workspace>) {
    let generated = |p: &Path| {
        let kind = p.parent().and_then(|d| d.file_name());
        p.extension().is_some_and(|e| e == "go") && kind.is_some_and(|k| k == "table" || k == "view")
    };
    let changed = match event {
        BackendEvent::DatabaseRead | BackendEvent::Ide(IdeEvent::DbSourcesChanged) => true,
        BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, .. }) => {
            [created, modified, removed].iter().any(|all| all.iter().any(|p| generated(p)))
        }
        _ => false,
    };
    if !changed || ws.project().is_none() {
        return;
    }
    let backend = ws.backend().clone();
    ws.go_jet.task = Some(cx.spawn(async move |this, cx| {
        cx.background_executor().timer(DELAY).await;
        let found = cx.update(|cx| {
            backend.call_trusted(cx, |host, w| async move {
                let catalogs = crate::database::sqlstrings::catalogs(&host, &w).await;
                if catalogs.is_empty() {
                    return Ok(BTreeMap::new());
                }
                let mut found = BTreeMap::new();
                for file in gojet::go_jet_files(&host, &w).await? {
                    let own: Vec<_> = catalogs.iter().filter(|c| c.database == file.database).collect();
                    // One of several databases of that name is enough.
                    let problems = own.iter().map(|c| problems(&file, &c.model)).min_by_key(Vec::len);
                    if let Some(problems) = problems.filter(|p| !p.is_empty()) {
                        found.insert(file.path.to_path_buf(), problems);
                    }
                }
                Ok(found)
            })
        });
        let found = found.await.unwrap_or_default();
        this.update(cx, |ws, cx| {
            let gone = std::mem::take(&mut ws.go_jet.published);
            ws.go_jet.published = found.keys().cloned().collect();
            let cleared = gone.into_iter().filter(|p| !found.contains_key(p)).map(|p| (p, Vec::new()));
            let all: Vec<_> = cleared.chain(found.clone()).collect();
            ws.backend().events.clone().update(cx, |_, cx| {
                for (path, items) in all {
                    let source = PRODUCER.to_owned();
                    cx.emit(BackendEvent::Ide(IdeEvent::Diagnostics { path: path.into(), source, items }));
                }
            });
        })
        .ok();
    }));
}

fn problems(file: &GoJetFile, model: &ide_db::CompletionModel) -> Vec<Diagnostic> {
    let Some(table) = stale::table(&file.text) else { return Vec::new() };
    let found = stale::problems(&table, model).into_iter().map(|p| warning(&file.text, p.range, p.message));
    found.collect()
}

/// Shows the table or column at the caret, `table.Book.Title`, in the Database tool window; on another place of a
/// generated file, its table.
pub fn show_table(ws: &mut Workspace, cx: &mut Context<Workspace>) {
    let Some(view) = ws.active_editor(cx).filter(|v| v.read(cx).language == "go") else { return };
    let (text, caret) = {
        let view = view.read(cx);
        (view.text(cx), view.state.read(cx).cursor())
    };
    let found = ws.backend().call_trusted(cx, move |host, w| async move {
        let files = gojet::go_jet_files(&host, &w).await?;
        let texts = files.iter().map(|f| f.text.as_str());
        let Some((at, column)) = stale::named_at(&text, caret, texts) else { return Ok(None) };
        let (file, table) = (&files[at], stale::table(&files[at].text));
        let source = crate::database::sqlstrings::catalogs(&host, &w)
            .await
            .iter()
            .find(|c| c.database == file.database)
            .cloned();
        Ok(table.map(|t| (file.database.clone(), source.map(|c| c.source.clone()), t, column)))
    });
    cx.spawn(async move |this, cx| {
        let found = found.await;
        this.update(cx, |ws, cx| match found {
            Ok(Some((_, Some(source), table, column))) => {
                let node = match column {
                    Some(column) => Node::Column(source, table.schema, table.name, column),
                    None => Node::Table(source, table.schema, table.name),
                };
                ws.show_in_database(node, cx);
            }
            Ok(Some((database, None, ..))) => {
                let text = format!("Connect a data source of the database '{database}' in the Database tool window");
                ws.notify(Level::Info, text, cx);
            }
            Ok(None) => ws.notify(Level::Info, "No table of go-jet at the caret", cx),
            Err(e) => ws.notify(Level::Error, e.message, cx),
        })
        .ok();
    })
    .detach();
}

/// The data sources the generator can read, the connected ones first.
fn usable(sources: Vec<DataSource>, connected: &[String]) -> Vec<DataSource> {
    let mut found: Vec<_> = sources.into_iter().filter(|s| s.driver == DbDriver::Postgres).collect();
    found.sort_by_key(|s| !connected.contains(&s.id));
    found
}

pub fn regenerate(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let Some(file) =
        ws.active_editor(cx).map(|v| v.read(cx).path.clone()).filter(|p| p.extension().is_some_and(|e| e == "go"))
    else {
        ws.notify(Level::Info, "Open a file of the go-jet generator or of the code it generated", cx);
        return;
    };
    let sources = ws.backend().call_trusted(cx, |host, w| async move {
        Ok(usable(db::db_sources(&host, &w)?, &db::db_connected(&host, &w)?))
    });
    cx.spawn_in(window, async move |this, cx| {
        let sources = sources.await;
        this.update_in(cx, |ws, window, cx| match sources {
            Ok(sources) if sources.is_empty() => {
                ws.notify(Level::Info, "Add a PostgreSQL data source in the Database tool window first", cx);
            }
            Ok(sources) => choose(ws, file, sources, window, cx),
            Err(e) => ws.notify(Level::Error, e.message, cx),
        })
        .ok();
    })
    .detach();
}

/// Generated files are overwritten: the source is picked even when there is one.
fn choose(
    ws: &mut Workspace,
    file: PathBuf,
    sources: Vec<DataSource>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let items = sources.iter().map(|s| Item::new(&s.name).detail(place(s))).collect();
    let this = cx.weak_entity();
    let pick = move |picked: Picked, _: &mut Window, cx: &mut App| {
        let Picked::Item(i) = picked else { return };
        this.update(cx, |ws, cx| run(ws, file.clone(), sources[i].id.clone(), cx)).ok();
    };
    let chooser = ws.chooser().clone();
    chooser.update(cx, |c, cx| c.show("Regenerate go-jet Code", "Data source", items, false, pick, window, cx));
}

fn place(source: &DataSource) -> String {
    if source.url_only || source.host.is_empty() {
        return String::new();
    }
    format!("{}:{}/{}", source.host, source.port.unwrap_or(5432), source.database)
}

fn run(ws: &mut Workspace, file: PathBuf, source: String, cx: &mut Context<Workspace>) {
    let config = ws
        .backend()
        .call_trusted(cx, move |host, w| async move { gojet::go_jet_run(&host, &w, file.into(), source).await });
    cx.spawn(async move |this, cx| {
        let config = config.await;
        this.update(cx, |ws, cx| match config {
            Ok(config) => ws.run_config(config, cx),
            Err(e) => ws.notify(Level::Error, e.message, cx),
        })
        .ok();
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn postgres_sources_are_offered_the_connected_first() {
        let source = |id: &str, driver| DataSource { id: id.into(), driver, ..Default::default() };
        let all = vec![source("a", DbDriver::Postgres), source("b", DbDriver::Sqlite), source("c", DbDriver::Postgres)];
        let found: Vec<_> = usable(all, &["b".into(), "c".into()]).into_iter().map(|s| s.id).collect();
        assert_eq!(found, ["c", "a"]);
    }

    #[test]
    fn the_host_and_database_tell_sources_apart() {
        let source = DataSource { host: "h".into(), database: "d".into(), ..Default::default() };
        assert_eq!(place(&source), "h:5432/d");
        assert_eq!(place(&DataSource { url_only: true, url: "postgres://u:p@h/d".into(), ..source }), "");
    }
}
