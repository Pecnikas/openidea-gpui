//! Regenerate go-jet Code: generates the code of the module of the open file again, from a data source of the project.
//! The host builds the command and gives it the password (`ide_host::ops::gojet`).

use crate::chooser::{Item, Picked};
use crate::prompt::Level;
use crate::workspace::Workspace;
use gpui_kit::*;
use ide_db::{DataSource, DbDriver};
use ide_host::ops::{db, gojet};
use std::path::PathBuf;

actions!(gojet, [RegenerateGoJetCode]);

pub const TITLE: &str = "Regenerate go-jet Code\u{2026}";

/// Whether the command belongs in the menu of a Go file with this text.
pub fn applies(text: &str) -> bool {
    gojet::is_generated(text) || gojet::is_generator(text)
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
