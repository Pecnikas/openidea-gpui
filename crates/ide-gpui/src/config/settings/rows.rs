//! A custom option for a list of records with string fields (scopes, file colors, file type
//! patterns): the records as rows with a remove button, and a row of fields to add one. Writes the
//! whole value through the [`Draft`], so Apply, Cancel and Reset cover it.

use super::{Draft, Opt, PageScope};
use crate::app::locale::text as tr;
use crate::navigate::everywhere::match_text;
use crate::ui::theme::metrics;
use gpui_kit::base::actions::Cancel;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, IconName, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde_json::{Map, Value as Json};

/// One field of a record: its key in the record and the placeholder of its input.
pub type Column = (&'static str, &'static str);

/// How a setting's value reads as rows of strings, one per column, and is written back from them
/// (`write` gets the current value, to keep what the rows do not show).
#[derive(Clone, Copy)]
pub struct Codec {
    pub read: fn(&Json, &[Column]) -> Vec<Vec<String>>,
    pub write: fn(Vec<Vec<String>>, &[Column], &Json) -> Json,
}

/// An array of records whose fields are the columns.
pub const RECORDS: Codec = Codec { read: read_records, write: write_records };

fn read_records(value: &Json, columns: &[Column]) -> Vec<Vec<String>> {
    let cell = |item: &Json, field: &str| item.get(field).and_then(Json::as_str).unwrap_or_default().to_owned();
    value.as_array().into_iter().flatten().map(|item| columns.iter().map(|(f, _)| cell(item, f)).collect()).collect()
}

fn write_records(rows: Vec<Vec<String>>, columns: &[Column], _: &Json) -> Json {
    Json::Array(
        rows.into_iter()
            .map(|row| {
                let record: Map<String, Json> =
                    columns.iter().zip(row).map(|((field, _), v)| ((*field).to_owned(), Json::String(v))).collect();
                Json::Object(record)
            })
            .collect(),
    )
}

/// As [`RECORDS`], and a row still showing a record writes that record whole: the fields no column shows
/// (an external tool's description, a switch) stay.
pub const KEEPING_RECORDS: Codec = Codec { read: read_records, write: write_keeping };

fn write_keeping(rows: Vec<Vec<String>>, columns: &[Column], current: &Json) -> Json {
    let mut old: Vec<Option<&Json>> = current.as_array().into_iter().flatten().map(Some).collect();
    let cells = |item: &Json| read_records(&Json::Array(vec![item.clone()]), columns).pop().unwrap_or_default();
    let fresh = write_records(rows.clone(), columns, current);
    let fresh = fresh.as_array().cloned().unwrap_or_default();
    let kept = rows.iter().zip(fresh).map(|(row, new)| {
        let same = old.iter_mut().find(|o| o.is_some_and(|o| &cells(o) == row)).and_then(Option::take);
        same.cloned().unwrap_or(new)
    });
    Json::Array(kept.collect())
}

/// An option editing the array setting `key` whose items have the string fields `columns`.
pub fn rows(label: &'static str, key: &'static str, columns: &'static [Column], keywords: &[&'static str]) -> Opt {
    rows_with(label, key, columns, keywords, RECORDS)
}

/// As [`rows`], for a value `codec` turns into rows.
pub fn rows_with(
    label: &'static str,
    key: &'static str,
    columns: &'static [Column],
    keywords: &[&'static str],
    codec: Codec,
) -> Opt {
    Opt::custom(label, keywords, move |draft, scope, window, cx| {
        let draft = draft.clone();
        let view = window.use_keyed_state(SharedString::from(format!("settings-rows-{key}")), cx, |window, cx| {
            RowsView::new(draft.clone(), key, columns, codec, scope, window, cx)
        });
        view.update(cx, |v, _| v.scope = scope);
        view.into_any_element()
    })
}

pub struct RowsView {
    draft: Entity<Draft>,
    key: &'static str,
    columns: &'static [Column],
    codec: Codec,
    scope: PageScope,
    inputs: Vec<Entity<InputState>>,
    focus: FocusHandle,
    selected: usize,
    /// Type-to-search: what was typed on the focused rows.
    query: String,
    _subs: Vec<Subscription>,
}

impl RowsView {
    pub fn new(
        draft: Entity<Draft>,
        key: &'static str,
        columns: &'static [Column],
        codec: Codec,
        scope: PageScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let inputs: Vec<Entity<InputState>> =
            columns.iter().map(|(_, hint)| cx.new(|cx| InputState::new(window, cx).placeholder(tr(hint)))).collect();
        let mut subs = vec![cx.observe(&draft, |_, _, cx| cx.notify())];
        for input in &inputs {
            subs.push(cx.subscribe_in(input, window, |this, _, e: &InputEvent, window, cx| match e {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => this.add(window, cx),
                _ => {}
            }));
        }
        let focus = cx.focus_handle();
        subs.push(cx.on_blur(&focus, window, |this, _, cx| {
            this.query.clear();
            cx.notify();
        }));
        Self { draft, key, columns, codec, scope, inputs, focus, selected: 0, query: String::new(), _subs: subs }
    }

    fn value(&self, cx: &App) -> Json {
        self.draft.read(cx).get(self.key, self.scope)
    }

    /// The rows the setting holds now (applied or not).
    pub fn items(&self, cx: &App) -> Vec<Vec<String>> {
        (self.codec.read)(&self.value(cx), self.columns)
    }

    fn write(&self, items: Vec<Vec<String>>, cx: &mut App) {
        let value = (self.codec.write)(items, self.columns, &self.value(cx));
        let (key, scope) = (self.key, self.scope);
        self.draft.update(cx, |d, cx| d.set(key, value, scope, cx));
    }

    /// Adds the record typed in the fields (the first field must not be empty).
    pub fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let values: Vec<String> = self.inputs.iter().map(|i| i.read(cx).value().trim().to_owned()).collect();
        if values.first().is_none_or(|v| v.is_empty()) {
            return;
        }
        let mut items = self.items(cx);
        items.push(values);
        self.write(items, cx);
        for input in &self.inputs {
            input.update(cx, |i, cx| i.set_value("", window, cx));
        }
    }

    pub fn remove(&mut self, index: usize, cx: &mut Context<Self>) {
        let mut items = self.items(cx);
        if index < items.len() {
            items.remove(index);
            self.write(items, cx);
        }
    }

    /// The rows, focusable: typing on them searches.
    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    /// Whether each row has a cell that matches what was typed.
    fn matches(&self, items: &[Vec<String>], cx: &App) -> Vec<bool> {
        let queries: Vec<String> = [Some(self.query.clone()), crate::ui::typedlayout::alternative(&self.query, cx)]
            .into_iter()
            .flatten()
            .collect();
        let hit = |cell: &String| queries.iter().any(|q| match_text(cell, q).is_some());
        items.iter().map(|row| row.iter().any(hit)).collect()
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        if key.modifiers.control || key.modifiers.alt || key.modifiers.platform || !self.focus.is_focused(window) {
            return;
        }
        let items = self.items(cx);
        if items.is_empty() {
            return;
        }
        let last = items.len() - 1;
        let at = self.selected.min(last);
        let typed = key.key_char.as_ref().filter(|t| t.chars().count() == 1 && !t.chars().any(char::is_control));
        match key.key.as_str() {
            "up" | "down" if self.query.is_empty() => {
                self.selected = if key.key == "up" { at.saturating_sub(1) } else { (at + 1).min(last) };
            }
            "up" | "down" => {
                let (hits, step) = (self.matches(&items, cx), if key.key == "up" { last } else { 1 });
                let next = (1..=items.len()).map(|n| (at + n * step) % items.len()).find(|&i| hits[i]);
                self.selected = next.unwrap_or(at);
            }
            "home" => self.selected = 0,
            "end" => self.selected = last,
            "enter" if !self.query.is_empty() => self.query.clear(),
            "backspace" if !self.query.is_empty() => {
                self.query.pop();
                self.find_from(at, &items, cx);
            }
            _ => match typed {
                Some(text) if text != " " || !self.query.is_empty() => {
                    self.query.push_str(text);
                    self.find_from(at, &items, cx);
                }
                _ => return,
            },
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn find_from(&mut self, at: usize, items: &[Vec<String>], cx: &App) {
        if self.query.is_empty() {
            return;
        }
        let hits = self.matches(items, cx);
        if let Some(i) = (0..items.len()).map(|n| (at + n) % items.len()).find(|&i| hits[i]) {
            self.selected = i;
        }
    }

    /// Escape ends the search; without one it stays the dialog's.
    fn end_search(&mut self, _: &Cancel, _: &mut Window, cx: &mut Context<Self>) {
        if self.query.is_empty() {
            return cx.propagate();
        }
        self.query.clear();
        cx.notify();
    }

    /// For tests: types `values` into the add fields.
    pub fn fill(&mut self, values: &[&str], window: &mut Window, cx: &mut Context<Self>) {
        for (input, value) in self.inputs.iter().zip(values) {
            input.update(cx, |i, cx| i.set_value(value.to_string(), window, cx));
        }
    }
}

impl Render for RowsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (border, muted, ring) = (theme.border, theme.muted_foreground, theme.ring);
        let (chosen, matched, danger) = (theme.list_active, theme.primary, theme.danger);
        let focused = self.focus.is_focused(window);
        let items = self.items(cx);
        let key = self.key;
        let hits = self.matches(&items, cx);
        let searching = !self.query.is_empty();
        let selected = self.selected.min(items.len().saturating_sub(1));
        let mut list = div()
            .id(SharedString::from(format!("rows-{key}")))
            .debug_selector(move || format!("rows-{key}"))
            .relative()
            .flex()
            .flex_col()
            .w_full()
            .border_1()
            .border_color(if focused && !items.is_empty() { ring } else { border })
            .rounded(px(6.))
            .when(!items.is_empty(), |d| {
                d.track_focus(&self.focus.clone().tab_stop(true))
                    .on_key_down(cx.listener(Self::on_key))
                    .on_action(cx.listener(Self::end_search))
            });
        if items.is_empty() {
            list = list
                .child(div().px_2().py_1().text_color(muted).text_size(metrics::fs_small()).child(tr("Nothing added")));
        }
        for (i, item) in items.iter().enumerate() {
            let on = focused && i == selected;
            let cells = item.iter().enumerate().map(|(n, text)| {
                let cell = div().flex_1().min_w_0().truncate().child(text.clone());
                cell.when(on && n == 0, |d| d.debug_selector(move || format!("rows-selected-{key}-{i}")))
            });
            list = list.child(
                div()
                    .id(SharedString::from(format!("rows-{key}-{i}")))
                    .debug_selector(move || format!("rows-{key}-{i}"))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .when(on, |d| d.bg(chosen))
                    .when(searching && hits[i], |d| d.text_color(matched))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.selected = i;
                            window.focus(&this.focus, cx);
                            cx.notify();
                        }),
                    )
                    .children(cells)
                    .child(
                        Button::new(SharedString::from(format!("rows-remove-{key}-{i}")))
                            .icon(IconName::Close)
                            .xsmall()
                            .ghost()
                            .tooltip(tr("Remove"))
                            .on_click(cx.listener(move |this, _, _, cx| this.remove(i, cx))),
                    ),
            );
        }
        if searching {
            // Over the last row's corner, so the rows stay in place.
            list = list.child(
                div()
                    .debug_selector(move || format!("rows-search-{key}"))
                    .absolute()
                    .right_2()
                    .bottom_0()
                    .px_2()
                    .rounded(px(3.))
                    .border_1()
                    .border_color(ring)
                    .bg(theme.popover)
                    .text_size(metrics::fs_small())
                    .when(!hits.contains(&true), |d| d.text_color(danger))
                    .child(self.query.clone()),
            );
        }
        let filled = self.inputs.first().is_some_and(|i| !i.read(cx).value().trim().is_empty());
        div().flex().flex_col().gap_2().w_full().child(list).child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .children(self.inputs.iter().map(|i| div().flex_1().child(Input::new(i).small())))
                .child(
                    Button::new(SharedString::from(format!("rows-add-{key}")))
                        .label(tr("Add"))
                        .small()
                        .disabled(!filled)
                        .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn a_row_still_showing_a_record_keeps_its_hidden_fields() {
        const COLUMNS: &[Column] = &[("name", ""), ("program", "")];
        let current = serde_json::json!([
            {"name": "lint", "program": "eslint", "enabled": false, "description": "Fix"},
            {"name": "fmt", "program": "prettier", "enabled": true},
        ]);
        let mut rows = (KEEPING_RECORDS.read)(&current, COLUMNS);
        rows.remove(1);
        rows.push(vec!["new".into(), "tool".into()]);
        let written = (KEEPING_RECORDS.write)(rows, COLUMNS, &current);
        assert_eq!(written, serde_json::json!([current[0], {"name": "new", "program": "tool"}]));
    }
}
