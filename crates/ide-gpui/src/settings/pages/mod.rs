//! The built-in pages, registered the first time the Settings window opens. Each module mirrors a
//! page group of the web version (`features/settings/pages/`) and lists the options the native app
//! acts on.

mod appearance;
mod code_style;
mod editor;
mod files;

use super::Registry;
use gpui_kit::*;

#[derive(Default)]
struct Loaded;

impl Global for Loaded {}

/// Registers the built-in pages once; a feature's own [`register`](super::register) call of the
/// same id, before or after, wins.
pub(super) fn ensure_builtins(cx: &mut App) {
    if cx.has_global::<Loaded>() {
        return;
    }
    cx.set_global(Loaded);
    super::on_applied(cx, |_, _, cx| super::keymap::sync(cx));
    let mut builtins = Vec::new();
    builtins.extend(appearance::pages(cx));
    builtins.push(super::keymap::page());
    builtins.extend(editor::pages(cx));
    builtins.extend(code_style::pages());
    builtins.extend(files::pages());
    let registry = cx.default_global::<Registry>();
    for page in builtins {
        if !registry.pages.iter().any(|p| p.id == page.id) {
            registry.pages.push(page);
        }
    }
}

/// The font families the text system knows, sorted, with `current` kept even if it is not installed.
pub(crate) fn font_families(cx: &App, current: &[&str]) -> Vec<(gpui_kit::SharedString, gpui_kit::SharedString)> {
    let mut names = cx.text_system().all_font_names();
    names.extend(current.iter().filter(|c| !c.is_empty()).map(|c| (*c).to_owned()));
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();
    names.into_iter().filter(|n| !n.starts_with('.')).map(|n| (n.clone().into(), n.into())).collect()
}
