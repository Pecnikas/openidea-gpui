//! The Environment Variables dialog of a run configuration (web: `features/run/EnvDialog.tsx`):
//! an editable table of user variables, Copy / Paste, and the inherited system variables.

use crate::backend::Backend;
use crate::run::parse_env;
use crate::theme::{self, metrics};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_host::ops;
use std::collections::BTreeMap;

/// The map of the rows; blank rows are ignored. The message names the first row that cannot be kept.
pub fn env_from_rows(rows: &[(String, String)]) -> Result<BTreeMap<String, String>, String> {
    let mut env = BTreeMap::new();
    for (key, value) in rows {
        let key = key.trim();
        if key.is_empty() && value.is_empty() {
            continue;
        }
        if key.is_empty() {
            return Err("Environment variable names can't be empty".into());
        }
        if env.insert(key.to_owned(), value.clone()).is_some() {
            return Err(format!("Duplicate environment variable: {key}"));
        }
    }
    Ok(env)
}

/// Pasted variables replace rows with the same name and are appended otherwise.
pub fn paste_rows(rows: &[(String, String)], text: &str) -> Vec<(String, String)> {
    let mut out: Vec<_> = rows.iter().filter(|(k, v)| !k.is_empty() || !v.is_empty()).cloned().collect();
    let pasted = text.lines().filter_map(|l| l.split_once('=')).map(|(k, v)| (k.trim().to_owned(), v.to_owned()));
    let pasted: Vec<_> = if text.contains('\n') || text.contains('=') && !text.contains(' ') {
        pasted.collect()
    } else {
        parse_env(text).into_iter().collect()
    };
    for (key, value) in pasted {
        match out.iter_mut().find(|(k, _)| *k == key) {
            Some(row) => row.1 = value,
            None => out.push((key, value)),
        }
    }
    out
}

pub struct EnvEditor {
    rows: Vec<(Entity<InputState>, Entity<InputState>)>,
    selected: Option<usize>,
    pub include: bool,
    system: Option<Vec<(String, String)>>,
    subs: Vec<Subscription>,
}

impl EnvEditor {
    pub fn new(
        env: &BTreeMap<String, String>,
        include: bool,
        backend: &Backend,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self { rows: Vec::new(), selected: None, include, system: None, subs: Vec::new() };
        for (k, v) in env {
            this.add(k, v, window, cx);
        }
        let task = backend.call(cx, |_, _| async { Ok(ops::run::run_system_env()) });
        cx.spawn(async move |this, cx| {
            let vars = task.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                this.system = Some(vars.into_iter().collect());
                cx.notify();
            })
            .ok();
        })
        .detach();
        this
    }

    pub fn add(&mut self, key: &str, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        let make = |text: &str, placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(text.to_owned()))
        };
        let (k, v) = (make(key, "Name", window, cx), make(value, "Value", window, cx));
        let index = self.rows.len();
        for input in [&k, &v] {
            self.subs.push(cx.subscribe(input, move |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Focus) {
                    this.selected = Some(index);
                    cx.notify();
                }
            }));
        }
        self.rows.push((k, v));
        cx.notify();
    }

    fn reload(&mut self, rows: Vec<(String, String)>, window: &mut Window, cx: &mut Context<Self>) {
        self.rows.clear();
        self.subs.clear();
        self.selected = None;
        for (k, v) in rows {
            self.add(&k, &v, window, cx);
        }
    }

    pub fn remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut rows = self.values(cx);
        let Some(i) = self.selected.filter(|i| *i < rows.len()) else { return };
        rows.remove(i);
        self.reload(rows, window, cx);
    }

    pub fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = Some(index);
        cx.notify();
    }

    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    pub fn system(&self) -> Option<&[(String, String)]> {
        self.system.as_deref()
    }

    pub fn set_include(&mut self, include: bool, cx: &mut Context<Self>) {
        self.include = include;
        cx.notify();
    }

    fn values(&self, cx: &App) -> Vec<(String, String)> {
        self.rows.iter().map(|(k, v)| (k.read(cx).value().to_string(), v.read(cx).value().to_string())).collect()
    }

    pub fn env(&self, cx: &App) -> Result<BTreeMap<String, String>, String> {
        env_from_rows(&self.values(cx))
    }

    pub fn copy(&self, cx: &mut Context<Self>) {
        let rows = self.values(cx);
        let rows = match self.selected.and_then(|i| rows.get(i)) {
            Some(row) => vec![row.clone()],
            None => rows,
        };
        let text = rows.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("\n");
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    pub fn paste_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let rows = paste_rows(&self.values(cx), text);
        self.reload(rows, window, cx);
    }

    pub fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
            self.paste_text(&text, window, cx);
        }
    }
}

impl Render for EnvEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let muted = cx.theme().muted_foreground;
        let error = self.env(cx).err();
        let button = |id: &'static str,
                      label: &'static str,
                      cx: &mut Context<Self>,
                      run: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .px(px(8.))
                .py(px(2.))
                .rounded(metrics::control_radius())
                .cursor_pointer()
                .hover(|d| d.bg(p.toolbar_hover))
                .child(label)
                .on_click(cx.listener(move |this, _, window, cx| run(this, window, cx)))
        };
        let overridden: Vec<String> = self.rows.iter().map(|(k, _)| k.read(cx).value().to_string()).collect();
        let user = self.rows.iter().enumerate().map(|(i, (k, v))| {
            div()
                .id(("env-row", i))
                .debug_selector(move || format!("env-row-{i}"))
                .flex()
                .flex_row()
                .gap_2()
                .when(self.selected == Some(i), |d| d.bg(p.tab_selected))
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| this.select(i, cx)))
                .child(div().flex_1().child(Input::new(k)))
                .child(div().flex_1().child(Input::new(v)))
        });
        let user: Vec<_> = user.collect();
        let system = self.system.iter().flatten().map(|(k, v)| {
            div()
                .flex()
                .flex_row()
                .gap_2()
                .text_size(metrics::fs_small())
                .when(overridden.contains(k) || !self.include, |d| d.opacity(0.5))
                .child(div().w(px(200.)).flex_none().overflow_hidden().child(k.clone()))
                .child(div().flex_1().overflow_hidden().child(v.clone()))
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .w(px(520.))
            .child(div().text_color(muted).child("User environment variables:"))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .child(button("env-add", "Add", cx, |this, window, cx| this.add("", "", window, cx)))
                    .child(button("env-remove", "Remove", cx, |this, window, cx| this.remove(window, cx)))
                    .child(button("env-copy", "Copy", cx, |this, _, cx| this.copy(cx)))
                    .child(button("env-paste", "Paste", cx, |this, window, cx| this.paste(window, cx))),
            )
            .child(div().id("env-rows").flex().flex_col().gap_1().max_h(px(180.)).overflow_y_scroll().children(user))
            .children(error.map(|e| {
                div().id("env-error").debug_selector(|| "env-error".into()).text_color(cx.theme().danger).child(e)
            }))
            .child(
                div()
                    .debug_selector(|| "env-include".into())
                    .child(
                        Checkbox::new("env-include-box")
                            .label("Include system environment variables")
                            .checked(self.include),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.set_include(!this.include, cx)),
                    ),
            )
            .child(div().id("env-system").flex().flex_col().max_h(px(180.)).overflow_y_scroll().children(system))
    }
}
