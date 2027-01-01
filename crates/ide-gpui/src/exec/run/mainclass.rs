//! The project's classes offered under the Main class field of a JVM configuration.

use super::*;
use gpui_kit::component::input::InputEvent;
use ide_core::IdeResult;
use ide_index::{SymbolFilter, SymbolMatch};

const SHOWN: usize = 8;
const FOUND: u32 = 50;
const DELAY: Duration = Duration::from_millis(150);

/// The classes the field offers for what was typed.
#[derive(Default)]
pub struct MainClasses {
    pub names: Vec<String>,
    task: Option<Task<()>>,
    _typed: Option<Subscription>,
}

/// The qualified name of an indexed class, `source` being its file: `com.acme.App`, `com.acme.App$Tool`.
fn qualified(symbol: &SymbolMatch, source: &str) -> String {
    let package = crate::lang::jvm::jvmimports::package_of(source);
    let outer = symbol.container.as_deref().unwrap_or_default();
    let outer = outer.strip_prefix(package).unwrap_or(outer).trim_start_matches('.').replace('.', "$");
    let name = if outer.is_empty() { symbol.name.clone() } else { format!("{outer}${}", symbol.name) };
    if package.is_empty() { name } else { format!("{package}.{name}") }
}

/// The JVM classes whose name `typed` is part of, those with a `main` first.
async fn find(host: &ide_host::Host, window: &str, typed: String) -> IdeResult<Vec<String>> {
    // The index knows classes by their simple names; what is before the last dot narrows them.
    let simple = typed.rsplit(['.', '$']).next().unwrap_or(&typed).to_owned();
    let query = if simple.is_empty() { typed.trim_end_matches(['.', '$']).to_owned() } else { simple };
    let found = ops::nav::find_symbols(host, window, query, SymbolFilter::Types, FOUND).await?;
    host.blocking(move || {
        let mut names: Vec<(bool, String)> = Vec::new();
        for symbol in &found {
            let kotlin = symbol.path.extension().is_some_and(|e| e == "kt");
            if !kotlin && symbol.path.extension().is_none_or(|e| e != "java" && e != "groovy" && e != "scala") {
                continue;
            }
            let Ok(source) = ide_vfs::load_text(&symbol.path) else { continue };
            let name = qualified(symbol, &source.text);
            if !name.to_lowercase().contains(&typed.to_lowercase()) || names.iter().any(|(_, n)| *n == name) {
                continue;
            }
            let main = source.text.contains(if kotlin { "fun main(" } else { " main(" });
            names.push((!main, name));
        }
        names.sort_by_key(|(without_main, _)| *without_main);
        Ok(names.into_iter().map(|(_, name)| name).collect())
    })
    .await
}

impl ConfigForm {
    /// Offers classes while the Main class field is typed in.
    pub(super) fn offer_main_classes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.main_classes = MainClasses::default();
        let Some(input) = self.texts.get("mainClass").cloned() else { return };
        self.main_classes._typed = Some(cx.subscribe_in(&input, window, |this, input, event: &InputEvent, _, cx| {
            if !matches!(event, InputEvent::Change) {
                return;
            }
            let typed = input.read(cx).value().trim().to_owned();
            this.main_classes.names.clear();
            this.main_classes.task = None;
            cx.notify();
            // Set by choosing one of them, or by a click on another configuration.
            if typed.is_empty() || this.params.get("mainClass").is_some_and(|set| *set == typed) {
                return;
            }
            let backend = this.backend.clone();
            this.main_classes.task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(DELAY).await;
                let asked = typed.clone();
                let Ok(found) =
                    cx.update(|cx| backend.call(cx, move |host, w| async move { find(&host, &w, asked).await })).await
                else {
                    return;
                };
                this.update(cx, |this, cx| {
                    // One typed in full needs no offer.
                    let known = found.first().is_some_and(|name| *name == typed);
                    this.main_classes.names = if known { Vec::new() } else { found };
                    cx.notify();
                })
                .ok();
            }));
        }));
    }

    pub fn choose_main_class(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.params.insert("mainClass".into(), name.to_owned());
        self.main_classes.names.clear();
        self.set_param("mainClass", name, window, cx);
        if let Some(input) = self.texts.get("mainClass") {
            input.update(cx, |s, cx| s.focus(window, cx));
        }
    }

    /// The offered classes, below the field.
    pub(super) fn main_class_rows(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.main_classes.names.is_empty() {
            return None;
        }
        let p = *theme::palette(cx);
        let rows = self.main_classes.names.iter().take(SHOWN).cloned().enumerate().map(|(i, name)| {
            div()
                .id(("cfg-main-class", i))
                .debug_selector(move || format!("cfg-main-class-{i}"))
                .tab_index(0)
                .h(metrics::row())
                .px(px(6.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .rounded(metrics::control_radius())
                .cursor_pointer()
                .hover(|d| d.bg(p.hover))
                .focus_visible(|d| d.bg(p.hover))
                .child(icons::icon("symbol-class", px(14.), cx))
                .child(div().min_w_0().truncate().child(name.clone()))
                .on_click(cx.listener(move |this, _, window, cx| this.choose_main_class(&name, window, cx)))
        });
        let list = div().flex_1().min_w_0().flex().flex_col().children(rows);
        Some(div().flex().flex_row().gap_2().child(div().w(px(130.)).flex_none()).child(list).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_class_is_named_by_its_file_package_and_the_classes_around_it() {
        let symbol = |name: &str, container: Option<&str>| SymbolMatch {
            name: name.into(),
            kind: ide_core::SymbolKind::Class,
            container: container.map(str::to_owned),
            path: PathBuf::from("/p/App.java").into(),
            rel_path: "App.java".into(),
            range: ide_core::Range::new(Pos::new(0, 0), Pos::new(0, 0)),
            definition: true,
            score: 0,
            indices: Default::default(),
        };
        let source = "package com.acme;\nclass App { static class Tool {} }";
        assert_eq!(qualified(&symbol("App", None), source), "com.acme.App");
        assert_eq!(qualified(&symbol("App", Some("com.acme")), source), "com.acme.App");
        assert_eq!(qualified(&symbol("Tool", Some("App")), source), "com.acme.App$Tool");
        assert_eq!(qualified(&symbol("App", None), "class App {}"), "App");
    }
}
