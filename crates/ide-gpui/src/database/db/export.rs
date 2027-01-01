//! Export of the rows a console or a table shows: the format menu, the save dialog and the file.

use super::*;
use crate::ui::ctxpop::{self, Row as MenuRow};
use ide_core::{IdeError, IdeResult};

const EXPORT_KEY: &str = "db-export-folder";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Csv,
    Excel,
}

impl Format {
    fn extension(self) -> &'static str {
        match self {
            Format::Csv => "csv",
            Format::Excel => "xlsx",
        }
    }
}

pub(super) fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

/// The save dialog, then the file. The dialog starts in the folder of the last export and suggests `name`, which also
/// names the sheet of a workbook.
pub(super) fn save(
    format: Format,
    driver: DbDriver,
    result: QueryResult,
    name: String,
    backend: &Backend,
    window: &mut Window,
    cx: &mut App,
) -> Task<IdeResult<()>> {
    let data = backend.dirs.data.clone();
    let last = crate::app::session::ui_load::<PathBuf>(&data, EXPORT_KEY).filter(|d| d.is_dir());
    let suggested = format!("{name}.{}", format.extension());
    let asked = cx.prompt_for_new_path(&last.unwrap_or_else(home), Some(&suggested));
    window.spawn(cx, async move |cx| {
        let Ok(Ok(Some(path))) = asked.await else { return Ok(()) };
        cx.background_executor()
            .spawn(async move {
                let bytes = match format {
                    Format::Csv => result_csv(driver, &result).into_bytes(),
                    Format::Excel => xlsx::workbook(driver, &result, &name)?,
                };
                ide_vfs::replace_file_bytes(&path, &bytes)
                    .map_err(|e| IdeError::invalid(format!("{}: {}", path.display(), e.message)))?;
                crate::app::session::ui_store(&data, EXPORT_KEY, &path.parent());
                Ok(())
            })
            .await
    })
}

/// The formats, as a menu at `at`.
fn menu<V: 'static>(
    at: Point<Pixels>,
    cx: &mut Context<V>,
    close: fn(&mut V),
    run: fn(&mut V, Format, &mut Window, &mut Context<V>),
) -> AnyElement {
    let rows = [MenuRow::item(0, "CSV\u{2026}"), MenuRow::item(1, "Excel Workbook\u{2026}")];
    let (view, closed) = (cx.entity(), cx.entity());
    ctxpop::menu(
        "db-export",
        at,
        &rows,
        move |i| {
            let view = view.clone();
            Box::new(move |_, window, cx| {
                view.update(cx, |this, cx| {
                    close(this);
                    run(this, if i == 0 { Format::Csv } else { Format::Excel }, window, cx);
                    cx.notify();
                })
            })
        },
        move |_, cx| {
            closed.update(cx, |this, cx| {
                close(this);
                cx.notify()
            })
        },
        cx,
    )
    .into_any_element()
}

fn report<V: 'static>(task: Task<IdeResult<()>>, cx: &mut Context<V>, show: fn(&mut V, String)) {
    cx.spawn(async move |this, cx| {
        if let Err(e) = task.await {
            this.update(cx, |this, cx| {
                show(this, format!("Export failed: {}", e.message));
                cx.notify();
            })
            .ok();
        }
    })
    .detach();
}

impl Console {
    pub(super) fn export_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        Some(menu(self.export_menu?, cx, |this| this.export_menu = None, Self::export))
    }

    pub(super) fn report_export(&mut self, task: Task<IdeResult<()>>, cx: &mut Context<Self>) {
        report(task, cx, |this, e| this.error = Some(e));
    }
}

impl TableView {
    pub(super) fn export_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        Some(menu(self.export_menu?, cx, |this| this.export_menu = None, Self::export))
    }

    /// Export: the rows shown.
    pub fn export(&mut self, format: Format, window: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = &self.page else { return };
        let name = self.target().name.1;
        let task = save(format, self.source.driver, page.result.clone(), name, &self.backend, window, cx);
        report(task, cx, |this, e| this.error = Some(e));
    }
}
