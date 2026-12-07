//! Colours, metrics and fonts of the window, taken from `src/styles/tokens.css` (Islands Dark and Islands Light).
//!
//! Views read colours through [`palette`] and sizes from [`metrics`]; the kit's own widgets read the same
//! values because both palettes are installed into gpui-component's `Theme` (see [`config`]).

use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::component::input::{GutterColumn, GutterStyle};
use gpui_kit::component::{Theme, ThemeConfig, ThemeMode};
use gpui_kit::{App, FontFeatures, Global, Hsla, Rgba, Styled as _, Window, rgb, rgba};
use ide_core::settings::AppearanceSettings;
use std::rc::Rc;

/// The family the UI text uses.
pub const UI_FONT: &str = "Inter";
/// The family of the bundled italic face of Inter (the static Inter files have none, and the text system draws no slant of its own).
pub const UI_ITALIC_FONT: &str = "Inter Variable";
/// The family the editor and terminal use.
pub const CODE_FONT: &str = "JetBrains Mono";

/// OpenType features of the code font: `->`, `::` and `..` stay separate glyphs unless the user turned ligatures on.
pub fn code_features(ligatures: bool) -> FontFeatures {
    let value = u32::from(ligatures);
    FontFeatures(std::sync::Arc::new(["liga", "clig", "calt"].map(|tag| (tag.to_owned(), value)).to_vec()))
}

/// Gutter columns from the text outward: fold chevrons, change lane, icons, then the numbers at the far left.
pub const GUTTER_ORDER: [GutterColumn; 4] =
    [GutterColumn::FoldIcons, GutterColumn::Decorations, GutterColumn::Icons, GutterColumn::LineNumbers];

/// Line numbers one pixel smaller than the code, in `--fg-line-number` and `--fg-line-number-current`.
pub fn gutter_style(p: &Palette) -> GutterStyle {
    GutterStyle::default()
        .with_line_number_color(p.line_number)
        .with_active_line_number_color(p.line_number_current)
        .with_line_number_font_size(crate::viewopts::code_size() - gpui_kit::px(1.))
}

thread_local! {
    static COMPACT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static ZOOM: std::cell::Cell<u32> = const { std::cell::Cell::new(100) };
}

/// The IDE zoom range in percent, as the web's `ZOOM_STEPS`.
pub const MIN_ZOOM: u32 = 50;
pub const MAX_ZOOM: u32 = 300;

/// The IDE zoom in percent (`appearance.zoom`); read by the UI thread only.
pub fn zoom() -> u32 {
    ZOOM.get()
}

/// Whether compact mode (`appearance.compactMode`) is on; read by the UI thread only.
pub fn compact() -> bool {
    COMPACT.get()
}

/// Sizes of the default density; the heights that differ follow compact mode (`tokens.css` `:root[data-compact]`).
pub mod metrics {
    use gpui_kit::{Pixels, px};

    fn dense(normal: f32, compact: f32) -> Pixels {
        px(if super::compact() { compact } else { normal })
    }

    /// Title bar height.
    pub fn titlebar() -> Pixels {
        dense(40., 32.)
    }
    /// Change lane beside the diff viewer (`cm.ts` overview, 12 px).
    pub const OVERVIEW_LANE: Pixels = px(12.);
    /// Dropdown widgets in the title bar.
    pub fn toolbar_widget() -> Pixels {
        dense(30., 26.)
    }
    /// Icon buttons of the title bar.
    pub fn titlebar_button() -> Pixels {
        dense(30., 26.)
    }
    /// Tool window stripe button.
    pub fn stripe_button() -> Pixels {
        dense(30., 24.)
    }
    /// Padding around the stripe buttons.
    pub const STRIPE_PAD: Pixels = px(4.);
    /// Tool window and editor tab strip header.
    pub fn header() -> Pixels {
        dense(40., 32.)
    }
    /// One editor tab.
    pub fn tab() -> Pixels {
        dense(28., 24.)
    }
    /// Tree and list rows.
    pub fn row() -> Pixels {
        dense(24., 22.)
    }
    /// Status bar.
    pub fn statusbar() -> Pixels {
        dense(30., 24.)
    }
    /// Text fields and buttons.
    pub fn control() -> Pixels {
        dense(28., 24.)
    }
    /// Gap between the islands.
    pub fn island_gap() -> Pixels {
        dense(6., 4.)
    }
    /// Corner radius of the islands.
    pub fn island_radius() -> Pixels {
        dense(10., 8.)
    }
    /// Corner radius of popups and menus.
    pub const POPUP_RADIUS: Pixels = px(8.);
    /// Corner radius of dialogs.
    pub const DIALOG_RADIUS: Pixels = px(10.);
    /// Corner radius of tabs; compact mode keeps it.
    pub const TAB_RADIUS: Pixels = px(6.);
    /// Corner radius of toolbar and title bar buttons.
    pub fn toolbar_button_radius() -> Pixels {
        dense(6., 4.)
    }
    /// Corner radius of controls.
    pub fn control_radius() -> Pixels {
        dense(4., 3.)
    }
    /// Corner radius of tooltips.
    pub const TOOLTIP_RADIUS: Pixels = px(6.);
    /// Indent per tree level.
    pub const TREE_INDENT: Pixels = px(20.);
    /// Base text size.
    pub const FS_UI: Pixels = px(13.);
    /// Small text (stripe labels, secondary text).
    pub const FS_SMALL: Pixels = px(12.);
    /// Tiny text.
    pub const FS_TINY: Pixels = px(11.);
    /// Editor text size.
    pub const FS_CODE: Pixels = px(13.);
    /// Editor line height.
    pub const LH_CODE: Pixels = px(22.);
    /// Icon edge in rows, tabs and buttons.
    pub const ICON: Pixels = px(16.);
    /// Icon edge on the stripes.
    pub const ICON_STRIPE: Pixels = px(20.);
}

fn h(v: u32) -> Hsla {
    rgb(v).into()
}

fn ha(v: u32) -> Hsla {
    rgba(v).into()
}

macro_rules! palette {
    ($($(#[$doc:meta])* $f:ident: $d:expr, $l:expr;)*) => {
        /// Every colour of one theme; [`palette`] returns the one in effect.
        #[derive(Clone, Copy, Debug)]
        pub struct Palette {
            $($(#[$doc])* pub $f: Hsla,)*
        }

        impl Palette {
            /// The Islands Dark (`true`) or Islands Light palette.
            pub fn of(dark: bool) -> Palette {
                if dark { Palette { $($f: $d,)* } } else { Palette { $($f: $l,)* } }
            }
        }
    };
}

palette! {
    /// Window, stripes and status bar background (`--bg-frame`).
    frame: h(0x26282c), h(0xe9eaee);
    /// Editor, tree and tool window background (`--bg-island`).
    island: h(0x191a1c), h(0xffffff);
    /// Raised surfaces (`--bg-elev`).
    elev: h(0x212326), h(0xf7f8f9);
    /// Menus and popups (`--bg-popup`).
    popup: h(0x26282c), h(0xffffff);
    /// Dialogs (`--bg-dialog`).
    dialog: h(0x191a1c), h(0xf7f8f9);
    /// Dimming behind dialogs (`--bg-scrim`).
    scrim: ha(0x00000073), ha(0x00000029);
    /// Hovered rows and buttons (`--bg-hover`).
    hover: h(0x2e2f30), h(0xededed);
    /// Selected tree and list row (`--bg-tree-selected`).
    selected: h(0x2a4371), h(0xd0dffe);
    /// Selected row of a tree without focus (`--bg-tree-selected-inactive`).
    selected_inactive: h(0x33353b), h(0xe9eaee);
    /// Active editor tab (`--bg-tab-selected`).
    tab_selected: h(0x233558), h(0xe3ebfe);
    /// Border of the active editor tab.
    tab_selected_border: h(0x2e4d89), h(0xa7c5ff);
    /// Hovered editor tab and tool button (`--bg-tab-hover`).
    tab_hover: ha(0xffffff17), ha(0x00000012);
    /// Control surface (`--bg-control`).
    control: h(0x26282c), h(0xffffff);
    /// Hovered control surface (`--bg-control-hover`).
    control_hover: h(0x33353b), h(0xf7f8f9);
    /// Hovered stripe button (`--bg-stripe-hover`).
    stripe_hover: ha(0xffffff17), ha(0x00000012);
    /// Open tool window stripe button (`--bg-stripe-selected`).
    stripe_selected: ha(0xffffff29), ha(0x00000020);
    /// Hovered toolbar button (`--bg-toolbar-hover`).
    toolbar_hover: ha(0xffffff17), ha(0x00000012);
    /// Tooltip background (`--bg-tooltip`).
    tooltip_bg: h(0x33353b), h(0xffffff);
    /// Tooltip text (`--fg-tooltip`).
    tooltip_fg: h(0xd1d3d9), h(0x000000);
    /// Tooltip border (`--border-tooltip`).
    tooltip_border: h(0x33353b), h(0xd1d3d9);
    /// Counter badge background (`--bg-counter`).
    counter_bg: h(0x73767c), h(0x8b8e94);
    /// Counter badge text (`--fg-counter`).
    counter_fg: h(0x000000), h(0xffffff);
    /// Dividers (`--border`).
    border: h(0x26282c), h(0xe9eaee);
    /// Border of popups and fields (`--border-popup`).
    border_popup: h(0x33353b), h(0xd1d3d9);
    /// Border of buttons and windows (`--border-strong`).
    border_strong: h(0x40434a), h(0xd1d3d9);
    /// Headings (`--fg-strong`).
    fg_strong: h(0xdfe1e5), h(0x000000);
    /// Primary text (`--fg`).
    fg: h(0xd1d3d9), h(0x000000);
    /// Secondary text (`--fg-secondary`).
    fg_secondary: h(0x9fa2a8), h(0x5f6269);
    /// Status bar text (`--fg-muted`).
    fg_muted: h(0x8c8f95), h(0x6c707e);
    /// Hints (`--fg-subtle`).
    fg_subtle: h(0x73767c), h(0x73767c);
    /// Disabled text (`--fg-faint`).
    fg_faint: h(0x5f6269), h(0x9fa2a8);
    /// Monochrome icons (`--fg-icon`).
    fg_icon: h(0xced0d6), h(0x6c707e);
    /// Stripe labels (`--fg-stripe-label`).
    fg_stripe_label: h(0x9fa2a8), h(0x5f6269);
    /// Accent (`--accent`).
    accent: h(0x3871e1), h(0x3871e1);
    /// Text on the accent colour (`--fg-stripe-selected-active`).
    on_accent: h(0xffffff), h(0xffffff);
    /// Links (`--link`).
    link: h(0x71a1fe), h(0x2f5eb9);
    /// Matched letters of the completion list (`--fg-completion-match`).
    completion_match: h(0x538af9), h(0x2f5eb9);
    /// Errors (`--danger`).
    danger: h(0xf57e84), h(0xc54e58);
    /// Warnings (`--warning`).
    warning: h(0xd59637), h(0xa56906);
    /// Success (`--success`).
    success: h(0x6db083), h(0x338555);
    /// Information (`--info`).
    info: h(0x548af7), h(0x3871e1);
    /// Info balloon background.
    feedback_info: h(0x233558), h(0xf7f8ff);
    /// Error balloon background.
    feedback_error: h(0x56272b), h(0xfff6f5);
    /// Warning balloon background.
    feedback_warning: h(0x44321d), h(0xfff6e9);
    /// Success balloon background.
    feedback_success: h(0x203b2a), h(0xf5faf3);
    /// Info balloon border.
    feedback_info_border: h(0x2e4d89), h(0xbdd3ff);
    /// Error balloon border.
    feedback_error_border: h(0x80383e), h(0xffc4c5);
    /// Warning balloon border.
    feedback_warning_border: h(0x694820), h(0xf4cd9a);
    /// Success balloon border.
    feedback_success_border: h(0x29583c), h(0xbbdbc2);
    /// Modified files (`--vcs-modified`).
    vcs_modified: h(0x70aeff), h(0x0033b3);
    /// Added files (`--vcs-added`).
    vcs_added: h(0x73bd79), h(0x067d17);
    /// Deleted files (`--vcs-deleted`).
    vcs_deleted: h(0x6f737a), h(0x6c707e);
    /// Changed lines on the diff lane (`--diff-modified-stripe`).
    diff_modified_stripe: h(0x43698d), h(0xb6d2f2);
    /// Added lines on the diff lane (`--diff-inserted-stripe`).
    diff_inserted_stripe: h(0x447152), h(0xaadeaa);
    /// Removed lines on the diff lane (`--diff-deleted-stripe`).
    diff_deleted_stripe: h(0x656e76), h(0xc8c8c8);
    /// Untracked files (`--vcs-untracked`).
    vcs_untracked: h(0xe88f89), h(0xb23247);
    /// Ignored files (`--vcs-ignored`).
    vcs_ignored: h(0xd69a6b), h(0x8c4f00);
    /// Files in conflict (`--vcs-conflict`).
    vcs_conflict: h(0xde6a66), h(0xde1b2e);
    /// Editor text (`--fg-editor`).
    editor_fg: h(0xbcbec4), h(0x080808);
    /// Caret (`--caret`).
    caret: h(0xced0d6), h(0x000000);
    /// Line of the caret (`--bg-current-line`).
    current_line: h(0x1f2024), h(0xf5f8fe);
    /// Line numbers (`--fg-line-number`).
    line_number: h(0x4b5059), h(0xaeb3c2);
    /// Number of the caret line (`--fg-line-number-current`).
    line_number_current: h(0xa1a3ab), h(0x767a8a);
    /// Gutter border (`--border-gutter`).
    border_gutter: h(0x26282c), h(0xebecf0);
    /// Indent guides (`--border-indent-guide`).
    indent_guide: h(0x323438), h(0xebecf0);
    /// Selection in the focused editor (`--bg-editor-selection`).
    selection: h(0x214283), h(0xa6d2ff);
    /// Selection in an editor without focus.
    selection_inactive: h(0x1d3460), h(0xc9e3ff);
    /// Matching brace (`--bg-matched-brace`).
    matched_brace: h(0x43454a), h(0x93d9d9);
    /// Identifier under the caret, read access.
    identifier_read: h(0x373b39), h(0xedebfc);
    /// Identifier under the caret, write access.
    identifier_write: h(0x402f33), h(0xfce8f4);
    /// Text search result (`--bg-text-search-result`).
    search_result: h(0x114957), h(0xfcd47e);
    /// Find match (`--bg-search-match`).
    search_match: h(0xba9752), h(0xfee6b1);
    /// Current find match.
    search_match_current: h(0xf2c55c), h(0xfcd47e);
    /// Folded code placeholder (`--bg-fold-placeholder`).
    fold_placeholder: h(0x393b40), h(0xe9f5e6);
    /// Inlay hint text (`--fg-inlay`).
    inlay_fg: h(0x868a91), h(0x73767c);
    /// Inlay hint background (`--bg-inlay`).
    inlay_bg: h(0x393b40), ha(0x00000012);
    /// Line the debugger stopped at (`--bg-debug-line`).
    debug_line: h(0x2a5091), h(0xd4e2ff);
    /// Line with a breakpoint (`--bg-breakpoint-line`).
    breakpoint_line: h(0x40252b), h(0xfaeae6);
    /// Error underline (`--wave-error`).
    wave_error: h(0xfa6675), h(0xf50000);
    /// Warning underline (`--wave-warning`).
    wave_warning: h(0xf2c55c), h(0xf2bf57);
    /// Changed lines in the gutter.
    gutter_modified: h(0x375fad), h(0x88adf7);
    /// Added lines in the gutter.
    gutter_added: h(0x549159), h(0x7fc784);
    /// Deleted lines in the gutter.
    gutter_deleted: h(0x868a91), h(0x767a8a);
    /// Scrollbar thumb (`--scrollbar-thumb`).
    scrollbar: ha(0xffffff33), ha(0x00000033);
    /// Hovered scrollbar thumb.
    scrollbar_hover: ha(0xffffff59), ha(0x00000080);
    /// Red of the run console.
    ansi_red: h(0xf0524f), h(0xe5372a);
    /// Green of the run console.
    ansi_green: h(0x5c962c), h(0x367a29);
    /// Blue of the run console.
    ansi_blue: h(0x3993d4), h(0x3866d1);
}

impl Global for Palette {}

type Field = fn(&mut Palette) -> &mut Hsla;

/// The palette colour each design token of `src/styles/tokens.css` sets, for themes from plugins.
static TOKENS: &[(&str, Field)] = &[
    ("--bg-frame", |p| &mut p.frame),
    ("--bg-island", |p| &mut p.island),
    ("--bg-elev", |p| &mut p.elev),
    ("--bg-popup", |p| &mut p.popup),
    ("--bg-dialog", |p| &mut p.dialog),
    ("--bg-scrim", |p| &mut p.scrim),
    ("--bg-hover", |p| &mut p.hover),
    ("--bg-tree-selected", |p| &mut p.selected),
    ("--bg-tree-selected-inactive", |p| &mut p.selected_inactive),
    ("--bg-tab-selected", |p| &mut p.tab_selected),
    ("--border-tab-selected", |p| &mut p.tab_selected_border),
    ("--bg-tab-hover", |p| &mut p.tab_hover),
    ("--bg-control", |p| &mut p.control),
    ("--bg-control-hover", |p| &mut p.control_hover),
    ("--bg-stripe-hover", |p| &mut p.stripe_hover),
    ("--bg-stripe-selected", |p| &mut p.stripe_selected),
    ("--bg-toolbar-hover", |p| &mut p.toolbar_hover),
    ("--bg-tooltip", |p| &mut p.tooltip_bg),
    ("--fg-tooltip", |p| &mut p.tooltip_fg),
    ("--border-tooltip", |p| &mut p.tooltip_border),
    ("--bg-counter", |p| &mut p.counter_bg),
    ("--fg-counter", |p| &mut p.counter_fg),
    ("--border", |p| &mut p.border),
    ("--border-popup", |p| &mut p.border_popup),
    ("--border-strong", |p| &mut p.border_strong),
    ("--fg-strong", |p| &mut p.fg_strong),
    ("--fg", |p| &mut p.fg),
    ("--fg-secondary", |p| &mut p.fg_secondary),
    ("--fg-muted", |p| &mut p.fg_muted),
    ("--fg-subtle", |p| &mut p.fg_subtle),
    ("--fg-faint", |p| &mut p.fg_faint),
    ("--fg-icon", |p| &mut p.fg_icon),
    ("--fg-stripe-label", |p| &mut p.fg_stripe_label),
    ("--accent", |p| &mut p.accent),
    ("--fg-stripe-selected-active", |p| &mut p.on_accent),
    ("--link", |p| &mut p.link),
    ("--fg-completion-match", |p| &mut p.completion_match),
    ("--danger", |p| &mut p.danger),
    ("--warning", |p| &mut p.warning),
    ("--success", |p| &mut p.success),
    ("--info", |p| &mut p.info),
    ("--bg-feedback-info", |p| &mut p.feedback_info),
    ("--bg-feedback-error", |p| &mut p.feedback_error),
    ("--bg-feedback-warning", |p| &mut p.feedback_warning),
    ("--bg-feedback-success", |p| &mut p.feedback_success),
    ("--border-feedback-info", |p| &mut p.feedback_info_border),
    ("--border-feedback-error", |p| &mut p.feedback_error_border),
    ("--border-feedback-warning", |p| &mut p.feedback_warning_border),
    ("--border-feedback-success", |p| &mut p.feedback_success_border),
    ("--vcs-modified", |p| &mut p.vcs_modified),
    ("--vcs-added", |p| &mut p.vcs_added),
    ("--vcs-deleted", |p| &mut p.vcs_deleted),
    ("--diff-modified-stripe", |p| &mut p.diff_modified_stripe),
    ("--diff-inserted-stripe", |p| &mut p.diff_inserted_stripe),
    ("--diff-deleted-stripe", |p| &mut p.diff_deleted_stripe),
    ("--vcs-untracked", |p| &mut p.vcs_untracked),
    ("--vcs-ignored", |p| &mut p.vcs_ignored),
    ("--vcs-conflict", |p| &mut p.vcs_conflict),
    ("--fg-editor", |p| &mut p.editor_fg),
    ("--caret", |p| &mut p.caret),
    ("--bg-current-line", |p| &mut p.current_line),
    ("--fg-line-number", |p| &mut p.line_number),
    ("--fg-line-number-current", |p| &mut p.line_number_current),
    ("--border-gutter", |p| &mut p.border_gutter),
    ("--border-indent-guide", |p| &mut p.indent_guide),
    ("--bg-editor-selection", |p| &mut p.selection),
    ("--bg-matched-brace", |p| &mut p.matched_brace),
    ("--bg-text-search-result", |p| &mut p.search_result),
    ("--bg-search-match", |p| &mut p.search_match),
    ("--bg-fold-placeholder", |p| &mut p.fold_placeholder),
    ("--fg-inlay", |p| &mut p.inlay_fg),
    ("--bg-inlay", |p| &mut p.inlay_bg),
    ("--bg-debug-line", |p| &mut p.debug_line),
    ("--bg-breakpoint-line", |p| &mut p.breakpoint_line),
    ("--wave-error", |p| &mut p.wave_error),
    ("--wave-warning", |p| &mut p.wave_warning),
    ("--gutter-modified", |p| &mut p.gutter_modified),
    ("--gutter-added", |p| &mut p.gutter_added),
    ("--gutter-deleted", |p| &mut p.gutter_deleted),
    ("--scrollbar-thumb", |p| &mut p.scrollbar),
    ("--scrollbar-thumb-hover", |p| &mut p.scrollbar_hover),
    ("--fg-on-accent", |p| &mut p.on_accent),
];

/// A CSS colour of a theme file: `#rgb`, `#rgba`, `#rrggbb` or `#rrggbbaa`.
pub fn css_color(value: &str) -> Option<Hsla> {
    let hex = value.trim().strip_prefix('#')?;
    if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let long: String = match hex.len() {
        3 | 4 => hex.chars().flat_map(|c| [c, c]).collect(),
        6 | 8 => hex.to_owned(),
        _ => return None,
    };
    let v = u32::from_str_radix(&long, 16).ok()?;
    Some(if long.len() == 6 { h(v) } else { ha(v) })
}

impl Palette {
    /// This palette with the colours `tokens` set; unknown tokens and values that are not colours are left out.
    pub fn with_tokens<'a>(mut self, tokens: impl IntoIterator<Item = (&'a String, &'a String)>) -> Palette {
        for (token, value) in tokens {
            let Some(color) = css_color(value) else { continue };
            for (_, field) in TOKENS.iter().filter(|(t, _)| *t == token.as_str()) {
                *field(&mut self) = color;
            }
        }
        self
    }
}

/// The user's choice of theme, as the web version reads it from `appearance` in the settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Setting {
    /// A built-in id (`light`, `dark`, ...), `system`, or a plugin theme.
    pub theme: String,
    /// Follow the OS appearance with the two preferred themes.
    pub sync_with_os: bool,
    /// Theme used while the OS is light.
    pub preferred_light: String,
    /// Theme used while the OS is dark.
    pub preferred_dark: String,
    pub compact_mode: bool,
    /// `appearance.zoom` in percent.
    pub zoom: u32,
    /// `appearance.showMainToolbar`.
    pub show_main_toolbar: bool,
    /// `appearance.mainToolbar`; unset is the default toolbar.
    pub main_toolbar: Option<ide_core::settings::MainToolbarSettings>,
}

impl Default for Setting {
    fn default() -> Self {
        Self::from(&AppearanceSettings::default())
    }
}

impl From<&AppearanceSettings> for Setting {
    fn from(a: &AppearanceSettings) -> Self {
        Setting {
            theme: a.theme.clone(),
            sync_with_os: a.sync_with_os,
            preferred_light: a.preferred_light_theme.clone(),
            preferred_dark: a.preferred_dark_theme.clone(),
            compact_mode: a.compact_mode,
            zoom: a.zoom.clamp(MIN_ZOOM, MAX_ZOOM),
            show_main_toolbar: a.show_main_toolbar,
            main_toolbar: a.main_toolbar.clone(),
        }
    }
}

impl Setting {
    /// The theme in effect, given the OS appearance (`resolveThemeId` of the web version).
    pub fn selected(&self, system_dark: bool) -> &str {
        if self.sync_with_os || self.theme == "system" {
            if system_dark { &self.preferred_dark } else { &self.preferred_light }
        } else {
            &self.theme
        }
    }

    /// Whether the dark palette is in effect, given the OS appearance (`resolveThemeId` of the web version).
    pub fn is_dark(&self, system_dark: bool) -> bool {
        let id = self.selected(system_dark);
        id.starts_with("dark") || (id.starts_with("plugin:") && self.sync_with_os && system_dark)
    }
}

impl Global for Setting {}

fn hex(c: Hsla) -> String {
    let c = Rgba::from(c);
    let b = |v: f32| (v * 255.).round() as u8;
    format!("#{:02x}{:02x}{:02x}{:02x}", b(c.r), b(c.g), b(c.b), b(c.a))
}

fn style(c: Hsla) -> serde_json::Value {
    serde_json::json!({ "color": hex(c) })
}

fn italic(c: Hsla) -> serde_json::Value {
    serde_json::json!({ "color": hex(c), "font_style": "italic" })
}

/// Editor syntax colours of the default scheme (`--syn-*`), dark then light.
fn syntax(dark: bool) -> serde_json::Value {
    let p = |d: u32, l: u32| h(if dark { d } else { l });
    let keyword = style(p(0xcf8e6d, 0x0033b3));
    let string = style(p(0x6aab73, 0x067d17));
    let ty = style(p(0xbcbec4, 0x000000));
    let plain = style(p(0xbcbec4, 0x080808));
    let property = style(p(0xc77dbb, 0x871094));
    let link = style(p(0x548af7, 0x006dcc));
    let number = style(p(0x2aacb8, 0x1750eb));
    let comment = style(p(0x7a7e85, 0x8c8c8c));
    serde_json::json!({
        "attribute": style(p(0xb3ae60, 0x9e880d)),
        "boolean": number,
        "comment": comment,
        "comment.doc": style(p(0x5f826b, 0x8c8c8c)),
        "constant": property,
        "constructor": ty,
        "embedded": plain,
        "emphasis": { "font_style": "italic" },
        "emphasis.strong": { "font_weight": 700 },
        "enum": ty,
        "function": style(p(0x56a8f5, 0x00627a)),
        "hint": style(p(0x868a91, 0x73767c)),
        "keyword": keyword,
        "label": plain,
        "link_text": link,
        "link_uri": link,
        "number": number,
        "operator": plain,
        "predictive": style(p(0x868a91, 0x73767c)),
        "preproc": keyword,
        "primary": plain,
        "property": property,
        "punctuation": plain,
        "punctuation.bracket": plain,
        "punctuation.delimiter": plain,
        "punctuation.list_marker": plain,
        "punctuation.special": plain,
        "string": string,
        "string.escape": style(p(0xcf8e6d, 0x0037a6)),
        "string.regex": style(p(0x42c3d4, 0x264eff)),
        "string.special": string,
        "string.special.symbol": string,
        "tag": style(p(0xd5b778, 0x0033b3)),
        "tag.doctype": comment,
        "text.literal": string,
        "title": italic(p(0xcf8e6d, 0x871094)),
        "type": ty,
        "variable": plain,
        "variable.special": plain,
        "variant": ty,
    })
}

/// The theme file of one palette for gpui-component: UI colours, fonts, radii and the editor's highlight theme.
pub fn config(dark: bool) -> ThemeConfig {
    config_of(Palette::of(dark), dark)
}

/// The kit's theme file for palette `p`.
fn config_of(p: Palette, dark: bool) -> ThemeConfig {
    let c = |v: Hsla| serde_json::Value::String(hex(v));
    let mix = |v: Hsla, with: u32, by: f32| {
        let (a, b) = (Rgba::from(v), Rgba::from(h(with)));
        Rgba { r: a.r + (b.r - a.r) * by, g: a.g + (b.g - a.g) * by, b: a.b + (b.b - a.b) * by, a: a.a }.into()
    };
    let toward = if dark { 0xffffff } else { 0x000000 };
    let transparent = "#00000000";
    let colors = [
        ("background", c(p.frame)),
        ("foreground", c(p.fg)),
        ("border", c(p.border)),
        ("accent.background", c(p.hover)),
        ("accent.foreground", c(p.fg)),
        ("caret", c(p.caret)),
        ("danger.background", c(p.danger)),
        ("danger.hover.background", c(mix(p.danger, toward, 0.12))),
        ("danger.active.background", c(mix(p.danger, toward, 0.2))),
        ("danger.foreground", c(p.island)),
        ("drag.border", c(p.accent)),
        ("info.background", c(p.info)),
        ("info.foreground", c(p.on_accent)),
        ("input.border", c(p.border_strong)),
        ("link", c(p.link)),
        ("link.hover", c(p.link)),
        ("link.active", c(p.link)),
        ("list.background", c(p.island)),
        ("list.active.background", c(p.selected)),
        ("list.even.background", c(p.island)),
        ("list.head.background", c(p.island)),
        ("list.hover.background", c(p.hover)),
        ("muted.background", c(p.elev)),
        ("muted.foreground", c(p.fg_secondary)),
        ("popover.background", c(p.popup)),
        ("popover.foreground", c(p.fg)),
        ("primary.background", c(p.accent)),
        ("primary.hover.background", c(mix(p.accent, 0xffffff, 0.12))),
        ("primary.active.background", c(mix(p.accent, 0x000000, 0.12))),
        ("primary.foreground", c(p.on_accent)),
        ("progress.bar.background", c(p.accent)),
        ("ring", c(p.accent)),
        ("scrollbar.background", transparent.into()),
        ("scrollbar.thumb.background", c(p.scrollbar)),
        ("scrollbar.thumb.hover.background", c(p.scrollbar_hover)),
        ("secondary.background", c(p.control)),
        ("secondary.hover.background", c(p.control_hover)),
        ("secondary.active.background", c(p.control_hover)),
        ("secondary.foreground", c(p.fg)),
        ("selection.background", c(p.selection)),
        ("sidebar.background", c(p.island)),
        ("sidebar.foreground", c(p.fg)),
        ("sidebar.border", c(p.border)),
        ("sidebar.accent.background", c(p.stripe_hover)),
        ("sidebar.accent.foreground", c(p.fg)),
        ("sidebar.primary.background", c(p.accent)),
        ("sidebar.primary.foreground", c(p.on_accent)),
        ("success.background", c(p.success)),
        ("success.foreground", c(p.island)),
        ("tab.background", transparent.into()),
        ("tab.foreground", c(p.fg_secondary)),
        ("tab.active.background", c(p.tab_selected)),
        ("tab.active.foreground", c(p.fg_strong)),
        ("tab_bar.background", c(p.island)),
        ("table.background", c(p.island)),
        ("table.head.background", c(p.elev)),
        ("table.hover.background", c(p.hover)),
        ("table.active.background", c(p.selected)),
        ("title_bar.background", c(p.frame)),
        ("title_bar.border", c(p.frame)),
        ("status_bar.background", c(p.frame)),
        ("status_bar.border", c(p.frame)),
        ("warning.background", c(p.warning)),
        ("warning.foreground", c(p.island)),
        ("overlay", c(p.scrim)),
        ("window.border", c(p.border_strong)),
        ("base.red", c(p.ansi_red)),
        ("base.green", c(p.ansi_green)),
        ("base.blue", c(p.ansi_blue)),
    ];
    let mut highlight = serde_json::Map::new();
    for (key, value) in [
        ("editor.foreground", c(p.editor_fg)),
        ("editor.background", c(p.island)),
        ("editor.active_line.background", c(p.current_line)),
        ("editor.line_number", c(p.line_number)),
        ("editor.active_line_number", c(p.line_number_current)),
        ("editor.invisible", c(p.line_number)),
        ("editor.gutter.background", c(p.island)),
        ("editor.gutter.border", c(p.border_gutter)),
        ("error", c(p.danger)),
        ("error.background", c(p.feedback_error)),
        ("error.border", c(p.feedback_error_border)),
        ("warning", c(p.warning)),
        ("warning.background", c(p.feedback_warning)),
        ("warning.border", c(p.feedback_warning_border)),
        ("info", c(p.info)),
        ("info.background", c(p.feedback_info)),
        ("info.border", c(p.feedback_info_border)),
        ("success", c(p.success)),
        ("success.background", c(p.feedback_success)),
        ("success.border", c(p.feedback_success_border)),
        ("hint", c(p.inlay_fg)),
        ("hint.background", c(p.inlay_bg)),
        ("created", c(p.vcs_added)),
        ("modified", c(p.vcs_modified)),
        ("deleted", c(p.vcs_deleted)),
        ("conflict", c(p.vcs_conflict)),
    ] {
        highlight.insert(key.into(), value);
    }
    highlight.insert("syntax".into(), syntax(dark));
    let mut value = serde_json::Map::new();
    value.insert("name".into(), (if dark { "Islands Dark" } else { "Islands Light" }).into());
    value.insert("mode".into(), (if dark { "dark" } else { "light" }).into());
    value.insert("font.family".into(), UI_FONT.into());
    value.insert("font.size".into(), 13.into());
    value.insert("mono_font.family".into(), CODE_FONT.into());
    value.insert("mono_font.size".into(), 13.into());
    value.insert("radius".into(), 4.into());
    value.insert("radius.lg".into(), 10.into());
    value.insert("shadow".into(), true.into());
    value.insert(
        "colors".into(),
        colors.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<serde_json::Map<_, _>>().into(),
    );
    value.insert("highlight".into(), highlight.into());
    serde_json::from_value(value.into()).expect("the theme file matches the kit's schema")
}

/// A theme a plugin contributes, as the appearance setting names it (`plugin:<plugin id>/<theme id>`).
#[derive(Clone, Debug, PartialEq)]
pub struct PluginTheme {
    pub reference: String,
    pub dark: bool,
    pub tokens: std::collections::BTreeMap<String, String>,
}

/// The plugin theme the plugin host has selected, if any.
#[derive(Default)]
struct SelectedPluginTheme(Option<PluginTheme>);

impl Global for SelectedPluginTheme {}

/// The plugin theme in effect: the selected one, when the setting names it.
fn plugin_theme(cx: &App) -> Option<PluginTheme> {
    let setting = cx.try_global::<Setting>()?;
    let system_dark = cx.window_appearance() == gpui_kit::WindowAppearance::Dark;
    let wanted = setting.selected(system_dark);
    cx.try_global::<SelectedPluginTheme>()?.0.clone().filter(|t| t.reference == wanted)
}

/// Sets the plugin theme the host selected (or none); every window repaints when it is in effect.
pub fn set_plugin_theme(theme: Option<PluginTheme>, cx: &mut App) {
    if cx.try_global::<SelectedPluginTheme>().is_some_and(|t| t.0 == theme) {
        return;
    }
    cx.set_global(SelectedPluginTheme(theme));
    if let Some(setting) = cx.try_global::<Setting>().cloned() {
        let system_dark = cx.window_appearance() == gpui_kit::WindowAppearance::Dark;
        set_setting(setting, system_dark, cx);
    }
}

fn install(dark: bool, cx: &mut App) {
    let plugin = plugin_theme(cx);
    let dark = plugin.as_ref().map_or(dark, |t| t.dark);
    let palette = match &plugin {
        Some(t) => Palette::of(t.dark).with_tokens(&t.tokens),
        None => Palette::of(dark),
    };
    cx.set_global(palette);
    let mine = Rc::new(config_of(palette, dark));
    let (light, night) = if dark { (Rc::new(config(false)), mine) } else { (mine, Rc::new(config(true))) };
    let current = if dark { night.clone() } else { light.clone() };
    Theme::update(cx, |theme| {
        theme.light_theme = light;
        theme.dark_theme = night;
        theme.apply_config(&current);
    });
}

/// Registers the bundled fonts and installs the palette the saved setting asks for; safe to call again.
pub fn init(cx: &mut App) {
    if cx.has_global::<Setting>() {
        return;
    }
    crate::icons::register_fonts(cx);
    let setting = saved(cx);
    let dark = setting.is_dark(cx.window_appearance() == gpui_kit::WindowAppearance::Dark);
    COMPACT.set(setting.compact_mode);
    ZOOM.set(setting.zoom);
    cx.set_global(setting);
    install(dark, cx);
    Theme::update(cx, |theme| theme.cursor_blink = crate::gfx::caret_policy(crate::gfx::config()));
    crate::icons::load(cx);
}

fn saved(cx: &App) -> Setting {
    crate::backend::Backend::appearance(cx).map(|a| Setting::from(&a)).unwrap_or_default()
}

/// Switches to another setting at run time; every window repaints.
pub fn set_setting(setting: Setting, system_dark: bool, cx: &mut App) {
    let dark = setting.is_dark(system_dark);
    COMPACT.set(setting.compact_mode);
    ZOOM.set(setting.zoom);
    cx.set_global(setting);
    install(dark, cx);
    for handle in cx.windows() {
        // A window that is being updated right now applies the zoom itself (`apply_zoom`).
        handle.update(cx, |_, window, _| apply_zoom(window)).ok();
    }
}

/// Zooms the whole window to the IDE zoom (`appearance.zoom`). The macOS traffic lights keep their size and
/// x in OS points; their y follows the middle of the zoomed title bar.
pub fn apply_zoom(window: &mut Window) {
    window.set_ui_zoom(zoom() as f32 / 100.);
    #[cfg(target_os = "macos")]
    {
        let z = window.ui_zoom();
        let y = 9. + (f32::from(metrics::titlebar()) * (z - 1.)) / 2.;
        // `set_traffic_light_position` takes logical points and multiplies by the zoom.
        window.set_traffic_light_position(gpui_kit::point(gpui_kit::px(9. / z), gpui_kit::px(y / z)));
    }
}

/// Prepares the app for `window` and keeps the palette in step with the OS appearance while the setting follows it.
pub fn attach(window: &mut Window, cx: &mut App) {
    init(cx);
    apply_zoom(window);
    let system = |window: &Window| window.appearance() == gpui_kit::WindowAppearance::Dark;
    window
        .observe_window_appearance(move |window, cx| {
            let setting = cx.global::<Setting>().clone();
            if setting.sync_with_os || setting.theme == "system" {
                set_setting(setting, system(window), cx);
            }
        })
        .detach();
    let setting = cx.global::<Setting>().clone();
    if setting.sync_with_os || setting.theme == "system" {
        set_setting(setting, system(window), cx);
    }
}

/// A tooltip builder for `.tooltip(..)`, drawn with the tooltip tokens.
pub fn tooltip(
    text: impl Into<gpui_kit::SharedString>,
) -> impl Fn(&mut Window, &mut App) -> gpui_kit::AnyView + 'static {
    let text = text.into();
    move |window, cx| {
        let p = *palette(cx);
        gpui_kit::component::tooltip::Tooltip::new(text.clone())
            .bg(p.tooltip_bg)
            .text_color(p.tooltip_fg)
            .border_1()
            .border_color(p.tooltip_border)
            .rounded(metrics::TOOLTIP_RADIUS)
            .build(window, cx)
    }
}

/// The colours in effect.
pub fn palette(cx: &App) -> &Palette {
    cx.global::<Palette>()
}

/// Whether the dark palette is in effect.
pub fn is_dark(cx: &App) -> bool {
    cx.global::<Theme>().mode == ThemeMode::Dark
}

/// `--shadow-popup`: `0 6px 20px` at 45% black in the dark theme, 12% in the light one.
pub fn popup_shadow(dark: bool) -> Vec<gpui_kit::BoxShadow> {
    vec![gpui_kit::BoxShadow {
        color: gpui_kit::black().opacity(if dark { 0.45 } else { 0.12 }),
        offset: gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(6.)),
        blur_radius: gpui_kit::px(20.),
        spread_radius: gpui_kit::px(0.),
        inset: false,
    }]
}

/// Background of the editor, the diff and the consoles (`--bg-island`), not the frame grey of the kit's `background`.
pub fn code_background(cx: &App) -> Hsla {
    let theme = gpui_kit::component::ActiveTheme::theme(cx);
    theme.highlight_theme.style.editor_background.unwrap_or(theme.background)
}

/// The editor's highlight theme in effect (syntax colours, gutter and status colours).
pub fn highlight(cx: &App) -> Rc<HighlightTheme> {
    Rc::new((*cx.global::<Theme>().highlight_theme).clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_popup_shadow_is_fainter_in_the_light_theme() {
        let (dark, light) = (popup_shadow(true), popup_shadow(false));
        assert_eq!((dark[0].offset.y, dark[0].blur_radius), (gpui_kit::px(6.), gpui_kit::px(20.)));
        assert!(dark[0].color.a > light[0].color.a);
    }

    #[test]
    fn compact_mode_shrinks_the_chrome_heights() {
        use gpui_kit::px;
        assert_eq!((metrics::header(), metrics::row(), metrics::tab()), (px(40.), px(24.), px(28.)));
        assert_eq!((metrics::titlebar(), metrics::statusbar()), (px(40.), px(30.)));
        assert_eq!(metrics::titlebar_button(), px(30.));
        COMPACT.set(true);
        assert_eq!((metrics::header(), metrics::row(), metrics::tab()), (px(32.), px(22.), px(24.)));
        assert_eq!((metrics::titlebar(), metrics::statusbar()), (px(32.), px(24.)));
        assert_eq!((metrics::island_radius(), metrics::TAB_RADIUS, metrics::control_radius()), (px(8.), px(6.), px(3.)));
        assert_eq!(metrics::toolbar_button_radius(), px(4.));
        assert_eq!((metrics::toolbar_widget(), metrics::control(), metrics::stripe_button()), (px(26.), px(24.), px(24.)));
        assert_eq!(metrics::titlebar_button(), px(26.));
        COMPACT.set(false);
        assert!(!Setting::default().compact_mode);
    }

    #[test]
    fn setting_follows_the_system_only_when_asked() {
        let mut s = Setting::default();
        assert!(!s.is_dark(true));
        s.theme = "dark".into();
        assert!(s.is_dark(false));
        s.theme = "light".into();
        s.sync_with_os = true;
        assert!(s.is_dark(true) && !s.is_dark(false));
        s.sync_with_os = false;
        s.theme = "system".into();
        assert!(s.is_dark(true));
    }

    #[test]
    fn completion_match_has_the_web_colours() {
        assert_eq!(hex(Palette::of(true).completion_match), "#538af9ff");
        assert_eq!(hex(Palette::of(false).completion_match), "#2f5eb9ff");
    }

    #[test]
    fn hex_round_trips_the_tokens() {
        assert_eq!(hex(h(0x26282c)), "#26282cff");
        assert_eq!(hex(ha(0xffffff17)), "#ffffff17");
        assert_eq!(hex(h(0xe9eaee)), "#e9eaeeff");
    }

    #[test]
    fn both_theme_files_load() {
        assert_eq!(config(true).mode, ThemeMode::Dark);
        assert!(config(false).highlight.is_some());
    }

    #[test]
    fn ligatures_are_off_by_default() {
        let off = code_features(false);
        assert!(["liga", "clig", "calt"].iter().all(|tag| off.0.contains(&((*tag).to_owned(), 0))));
        assert!(code_features(true).0.iter().all(|(_, v)| *v == 1));
    }

    #[test]
    fn gutter_has_the_web_colours_border_and_order() {
        for dark in [true, false] {
            let p = Palette::of(dark);
            let style = gutter_style(&p);
            assert_eq!(style.line_number_color(), Some(p.line_number));
            assert_eq!(style.active_line_number_color(), Some(p.line_number_current));
            assert_eq!(config(dark).highlight.expect("highlight").editor_gutter_border, Some(p.border_gutter));
        }
        assert_eq!(GUTTER_ORDER.last(), Some(&GutterColumn::LineNumbers));
        assert_eq!(GUTTER_ORDER[2], GutterColumn::Icons);
    }

    #[test]
    fn syntax_roles_follow_the_web_scheme() {
        for (dark, number, plain) in [(true, 0x2aacb8, 0xbcbec4), (false, 0x1750eb, 0x080808)] {
            let syntax = config(dark).highlight.expect("highlight").syntax;
            let color = |name: &str| syntax.style(name).and_then(|s| s.color);
            assert_eq!(color("constant.builtin"), Some(h(number)), "literals are numbers");
            for call in ["function.call", "function.macro", "function.method", "operator"] {
                assert_eq!(color(call), Some(h(plain)), "{call} has the default colour");
            }
        }
    }
}
