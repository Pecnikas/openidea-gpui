//! The Parameters dialog: a value for each query parameter of the statements about to run, remembered for the next run.

use super::*;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::dialog::DialogFooter;
use ide_db::format::Dialect;
use ide_db::params::{Param, bind_params, find_params};

pub struct ParamsDialog {
    console: WeakEntity<Console>,
    statements: Vec<(SqlStatement, Vec<Param>)>,
    fields: Vec<(String, Entity<InputState>)>,
}

impl Console {
    /// Asks for the values of the statements' query parameters; without any the statements are handed back.
    pub(super) fn ask_params(
        &mut self,
        statements: Vec<SqlStatement>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Vec<SqlStatement>> {
        let (dialect, mut numbered) = (Dialect::of(&self.source), 0);
        let statements: Vec<_> = statements
            .into_iter()
            .map(|s| {
                let params = find_params(&s.text, dialect, numbered);
                numbered += params.iter().filter(|p| p.positional).count();
                (s, params)
            })
            .collect();
        let mut names: Vec<String> = Vec::new();
        for p in statements.iter().flat_map(|(_, params)| params) {
            if !names.contains(&p.name) {
                names.push(p.name.clone());
            }
        }
        if names.is_empty() {
            return Some(statements.into_iter().map(|(s, _)| s).collect());
        }
        let console = cx.weak_entity();
        let values = &self.param_values;
        let dialog = cx.new(|cx| {
            let fields: Vec<_> = names
                .into_iter()
                .map(|name| {
                    let last = values.get(&name).cloned().unwrap_or_default();
                    let field = cx.new(|cx| InputState::new(window, cx).placeholder("NULL").default_value(last));
                    cx.subscribe_in(&field, window, |this: &mut ParamsDialog, _, event: &InputEvent, window, cx| {
                        if let InputEvent::PressEnter { .. } = event {
                            this.execute(window, cx)
                        }
                    })
                    .detach();
                    (name, field)
                })
                .collect();
            ParamsDialog { console, statements, fields }
        });
        let first = dialog.read(cx).fields[0].1.clone();
        window.open_dialog(cx, move |d, _, _| {
            let run = dialog.clone();
            d.title(locale::text("Parameters")).w(px(480.)).child(dialog.clone()).footer(
                DialogFooter::new()
                    .child(
                        Button::new("db-params-cancel")
                            .debug_selector(|| "db-params-cancel".into())
                            .label(locale::text("Cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("db-params-execute")
                            .debug_selector(|| "db-params-execute".into())
                            .primary()
                            .label(locale::text("Execute"))
                            .on_click(move |_, window, cx| run.update(cx, |d, cx| d.execute(window, cx))),
                    ),
            )
        });
        first.update(cx, |f, cx| f.focus(window, cx));
        None
    }
}

impl ParamsDialog {
    fn execute(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let values: HashMap<String, String> =
            self.fields.iter().map(|(name, field)| (name.clone(), field.read(cx).value().to_string())).collect();
        let statements = std::mem::take(&mut self.statements)
            .into_iter()
            .map(|(s, params)| SqlStatement { text: bind_params(&s.text, &params, &values), ..s })
            .collect();
        window.close_dialog(cx);
        self.console
            .update(cx, |c, cx| {
                c.param_values.extend(values);
                c.run_checked(statements, cx);
                // Enter reaches the dialog after the field: the keys go back once both have closed it.
                let editor = c.editor.clone();
                window.defer(cx, move |window, cx| editor.update(cx, |e, cx| e.focus(window, cx)));
            })
            .ok();
    }
}

impl Render for ParamsDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let rows = self.fields.iter().enumerate().map(|(i, (name, field))| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().w(px(120.)).flex_none().truncate().font_family(theme::code_family()).child(name.clone()))
                .child(
                    div()
                        .debug_selector(move || format!("db-param-{i}"))
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(field).font_family(theme::code_family())),
                )
        });
        // The padding keeps the focus ring of the fields inside the clipped area.
        div().id("db-params").flex().flex_col().gap_2().p_1().max_h(px(360.)).overflow_y_scroll().children(rows).child(
            div()
                .text_size(metrics::fs_small())
                .text_color(p.fg_muted)
                .child(locale::text("Values are inserted as SQL: quote strings, e.g. 'abc'.")),
        )
    }
}
