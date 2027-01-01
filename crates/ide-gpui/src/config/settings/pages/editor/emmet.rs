//! Editor › General › Emmet: whether abbreviations expand, on which key, and what happens to unknown CSS properties.
//! Kept in `emmet.json` in the config directory, staged in the dialog's [`Draft`] until Apply.

use crate::app::locale::text as tr;
use crate::config::settings::{Draft, Opt, PageSpec, Section, groups};
use crate::edit::typing::emmet::{FILE, Key, Options};
use crate::ui::theme::metrics;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::radio::{Radio, RadioGroup};
use gpui_kit::*;

const KEYWORDS: &[&str] = &["emmet", "abbreviation", "zen coding", "html", "css", "jsx", "markup", "stylesheet", "tab"];
const KEYS: [Key; 2] = [Key::Tab, Key::Enter];

pub(in crate::config::settings::pages) fn pages() -> Vec<PageSpec> {
    let custom = Opt::custom(
        "Emmet",
        &["enable emmet", "expand abbreviation with", "enable emmet for unknown css properties"],
        |draft, _, _, cx| view(draft, cx).into_any_element(),
    );
    vec![
        PageSpec::new("editor.general.emmet", groups::EDITOR, "Emmet")
            .order(67)
            .keywords(KEYWORDS)
            .section(Section::plain(vec![custom])),
    ]
}

fn change(draft: &Entity<Draft>, cx: &mut App, f: impl FnOnce(&mut Options)) {
    draft.update(cx, |d, cx| {
        let mut options = Options::parse(d.file(FILE).as_deref());
        f(&mut options);
        d.set_file(FILE, options.text(), cx);
    });
}

fn view(draft: &Entity<Draft>, cx: &App) -> impl IntoElement + use<> {
    let p = *crate::ui::theme::palette(cx);
    let options = Options::parse(draft.read(cx).file(FILE).as_deref());
    let switch = |id: &'static str, label: &str, on: bool, set: fn(&mut Options, bool)| {
        let draft = draft.clone();
        Checkbox::new(id)
            .debug_selector(move || id.to_owned())
            .label(tr(label))
            .checked(on)
            .on_click(move |on: &bool, _, cx| change(&draft, cx, |o| set(o, *on)))
    };
    let hint = |text: SharedString| div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(text);
    let keys = {
        let draft = draft.clone();
        RadioGroup::horizontal("emmet-key")
            .child(Radio::new("emmet-key-tab").label("Tab"))
            .child(Radio::new("emmet-key-enter").label("Enter"))
            .selected_index(KEYS.iter().position(|k| *k == options.expand_key))
            .disabled(!options.enabled)
            .on_click(move |i: &usize, _, cx| change(&draft, cx, |o| o.expand_key = KEYS[(*i).min(1)]))
    };
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(switch("emmet-on", "Enable Emmet", options.enabled, |o, on| o.enabled = on))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().text_size(metrics::fs_small()).child(tr("Expand abbreviation with")))
                .child(keys),
        )
        .child(hint(tr("For example, ul>li*3 in a markup file or m10 in a stylesheet rule.")))
        .child(
            switch("emmet-unknown", "Enable Emmet for unknown CSS properties", options.expand_unknown, |o, on| {
                o.expand_unknown = on
            })
            .disabled(!options.enabled),
        )
        .child(hint(tr("CSS properties Emmet does not know expand as written instead of being ignored.")))
}
