//! The colours of each theme, by role.

use super::*;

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
    /// Line under the active editor tab (`--tab-underline-selected`), for themes that show it instead of the pill.
    tab_underline: ha(0x00000000), ha(0x00000000);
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
    /// Outline of the editor and tool window islands (`--border-island`); the built-in themes draw none.
    border_island: ha(0), ha(0);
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
    /// Current rows of a striped data grid (`--bg-grid-row-hover`).
    grid_row_hover: h(0x26282c), h(0xedf5fc);
    /// Strongest Table Color Mapping wash of the lowest value (`--db-heatmap-low`).
    heatmap_low: ha(0x57965c70), ha(0x36965099);
    /// Strongest Table Color Mapping wash of the highest value (`--db-heatmap-high`).
    heatmap_high: ha(0xbd575770), ha(0xe46c7899);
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
    /// Rainbow brackets by depth (`--syn-bracket-1..5`).
    bracket_1: h(0xe8c25b), h(0x0431fa);
    bracket_2: h(0xd78bd6), h(0x319331);
    bracket_3: h(0x4ea7f0), h(0x7b3814);
    bracket_4: h(0x6fc28b), h(0xa3157f);
    bracket_5: h(0xe5906f), h(0x00737d);
    /// Rainbow indent guides by level (`--syn-rainbow-1..5`).
    rainbow_1: h(0x6fafbd), h(0x9b3b6a);
    rainbow_2: h(0xd79b6e), h(0x114d77);
    rainbow_3: h(0x9fbf6b), h(0x9c6a2c);
    rainbow_4: h(0xc98bc6), h(0x005910);
    rainbow_5: h(0x8e9cf0), h(0xbc5150);
}

impl Global for Palette {}

/// The built-in themes as the web's `BUILTIN_THEMES`: id, label and whether it is dark.
pub const BUILTIN_THEMES: [(&str, &str, bool); 5] = [
    ("light", "Islands Light", false),
    ("dark", "Islands Dark", true),
    ("dark-hc", "High Contrast", true),
    ("solarized-light", "Solarized Light", false),
    ("solarized-dark", "Solarized Dark", true),
];

/// The built-in theme `id` names, or the Islands theme of its kind for an unknown id (a plugin theme
/// falls back to its base, as on the web).
pub fn builtin(id: &str) -> (&'static str, &'static str, bool) {
    BUILTIN_THEMES.iter().copied().find(|t| t.0 == id).unwrap_or(if id.starts_with("dark") {
        BUILTIN_THEMES[1]
    } else {
        BUILTIN_THEMES[0]
    })
}

/// Mixes `by` (0–1) of `with` into `base`, as CSS `color-mix(in srgb, with by%, base)`.
pub(super) fn mix(base: Hsla, with: Hsla, by: f32) -> Hsla {
    let (a, b) = (Rgba::from(base), Rgba::from(with));
    Rgba { r: a.r + (b.r - a.r) * by, g: a.g + (b.g - a.g) * by, b: a.b + (b.b - a.b) * by, a: 1. }.into()
}

/// The roles of a Solarized palette.
struct Solarized {
    bg: u32,
    panel: u32,
    popup: u32,
    fg: u32,
    hover: u32,
    selection: u32,
    editor_selection: u32,
}

pub(super) const YELLOW: u32 = 0xb58900;

pub(super) const ORANGE: u32 = 0xcb4b16;

pub(super) const RED: u32 = 0xdc322f;

pub(super) const MAGENTA: u32 = 0xd33682;

pub(super) const VIOLET: u32 = 0x6c71c4;

pub(super) const BLUE: u32 = 0x268bd2;

pub(super) const CYAN: u32 = 0x2aa198;

pub(super) const GREEN: u32 = 0x859900;

pub(super) fn solarized(dark: bool) -> Palette {
    let s = if dark {
        Solarized {
            bg: 0x002b36,
            panel: 0x073642,
            popup: 0x073642,
            fg: 0x839496,
            hover: 0x0b4053,
            selection: 0x10506d,
            editor_selection: 0x073642,
        }
    } else {
        Solarized {
            bg: 0xfdf6e3,
            panel: 0xeee8d5,
            popup: 0xfdf6e3,
            fg: 0x657b83,
            hover: 0xe4ddc8,
            selection: 0xc2d3d4,
            editor_selection: 0xeee8d5,
        }
    };
    let (bg, panel, fg, muted) = (h(s.bg), h(s.panel), h(s.fg), h(s.fg));
    let (hover, selection, border) = (h(s.hover), h(s.selection), h(s.panel));
    let tint = |c: u32, by: f32| mix(bg, h(c), by);
    let alpha = |c: Hsla, a: f32| Hsla { a, ..c };
    Palette {
        frame: panel,
        island: bg,
        elev: panel,
        popup: h(s.popup),
        dialog: bg,
        scrim: alpha(bg, 0.68),
        hover,
        selected: selection,
        selected_inactive: hover,
        tab_selected: selection,
        tab_selected_border: h(BLUE),
        tab_underline: ha(0x00000000),
        tab_hover: hover,
        control: bg,
        control_hover: hover,
        stripe_hover: hover,
        stripe_selected: selection,
        toolbar_hover: hover,
        tooltip_bg: h(s.popup),
        tooltip_fg: fg,
        tooltip_border: border,
        counter_bg: h(BLUE),
        counter_fg: h(0x002b36),
        border,
        border_popup: border,
        border_strong: muted,
        border_island: ha(0),
        fg_strong: fg,
        fg,
        fg_secondary: muted,
        fg_muted: muted,
        fg_subtle: muted,
        fg_faint: muted,
        fg_icon: fg,
        fg_stripe_label: fg,
        accent: h(BLUE),
        on_accent: h(0x002b36),
        link: h(BLUE),
        completion_match: h(BLUE),
        danger: h(RED),
        warning: h(YELLOW),
        success: h(GREEN),
        info: h(BLUE),
        feedback_info: tint(BLUE, 0.12),
        feedback_error: tint(RED, 0.12),
        feedback_warning: tint(YELLOW, 0.12),
        feedback_success: tint(GREEN, 0.12),
        feedback_info_border: tint(BLUE, 0.55),
        feedback_error_border: tint(RED, 0.55),
        feedback_warning_border: tint(YELLOW, 0.55),
        feedback_success_border: tint(GREEN, 0.55),
        vcs_modified: h(BLUE),
        vcs_added: h(GREEN),
        vcs_deleted: muted,
        diff_modified_stripe: tint(BLUE, 0.5),
        diff_inserted_stripe: tint(GREEN, 0.5),
        diff_deleted_stripe: tint(s.fg, 0.35),
        vcs_untracked: h(RED),
        vcs_ignored: h(YELLOW),
        vcs_conflict: h(RED),
        editor_fg: fg,
        caret: h(BLUE),
        current_line: panel,
        grid_row_hover: hover,
        heatmap_low: tint(GREEN, 0.18),
        heatmap_high: tint(RED, 0.18),
        line_number: muted,
        line_number_current: fg,
        border_gutter: border,
        indent_guide: border,
        selection: h(s.editor_selection),
        selection_inactive: h(s.editor_selection),
        matched_brace: selection,
        identifier_read: selection,
        identifier_write: tint(RED, 0.12),
        search_result: tint(YELLOW, 0.22),
        search_match: tint(YELLOW, 0.22),
        search_match_current: tint(YELLOW, 0.36),
        fold_placeholder: panel,
        inlay_fg: muted,
        inlay_bg: panel,
        debug_line: tint(BLUE, 0.12),
        breakpoint_line: tint(RED, 0.12),
        wave_error: h(RED),
        wave_warning: h(YELLOW),
        gutter_modified: h(BLUE),
        gutter_added: h(GREEN),
        gutter_deleted: h(RED),
        scrollbar: alpha(fg, 0.24),
        scrollbar_hover: alpha(fg, 0.42),
        ansi_red: h(RED),
        ansi_green: h(GREEN),
        ansi_blue: h(BLUE),
        bracket_1: h(YELLOW),
        bracket_2: h(MAGENTA),
        bracket_3: h(BLUE),
        bracket_4: h(GREEN),
        bracket_5: h(ORANGE),
        rainbow_1: h(CYAN),
        rainbow_2: h(ORANGE),
        rainbow_3: h(GREEN),
        rainbow_4: h(MAGENTA),
        rainbow_5: h(BLUE),
    }
}

/// High Contrast (`[data-theme="dark-hc"]`): brighter text and lines on a deeper background.
fn high_contrast() -> Palette {
    Palette {
        frame: h(0x1a1b1e),
        island: h(0x000000),
        elev: h(0x0e0f11),
        popup: h(0x111214),
        dialog: h(0x0e0f11),
        scrim: ha(0x00000099),
        hover: h(0x1c1e22),
        selected: h(0x1f3a73),
        selected_inactive: h(0x33353b),
        tab_selected: h(0x1f3a73),
        tab_selected_border: h(0x8fb3ff),
        tab_underline: ha(0x00000000),
        tab_hover: ha(0xffffff24),
        control: h(0x1c1e22),
        control_hover: h(0x26292e),
        stripe_hover: ha(0xffffff24),
        stripe_selected: ha(0xffffff38),
        toolbar_hover: ha(0xffffff24),
        tooltip_bg: h(0x24262b),
        tooltip_fg: h(0xffffff),
        tooltip_border: h(0x6f737a),
        counter_bg: h(0xb6b8be),
        counter_fg: h(0x000000),
        border: h(0x45474d),
        border_popup: h(0x55585f),
        border_strong: h(0x6f737a),
        border_island: ha(0),
        fg_strong: h(0xffffff),
        fg: h(0xe3e4e8),
        fg_secondary: h(0xccced3),
        fg_muted: h(0xb6b8be),
        fg_subtle: h(0x9fa2a9),
        fg_faint: h(0x8b8e95),
        fg_icon: h(0xe3e4e8),
        fg_stripe_label: h(0xccced3),
        accent: h(0x8fb3ff),
        on_accent: h(0x000000),
        link: h(0xa7c5ff),
        completion_match: h(0x8fb3ff),
        danger: h(0xff9b9f),
        warning: h(0xf2c55c),
        success: h(0x8ec39d),
        info: h(0x92b7ff),
        feedback_info: h(0x1b2c52),
        feedback_error: h(0x4d1f24),
        feedback_warning: h(0x3d2c17),
        feedback_success: h(0x1a3323),
        feedback_info_border: h(0x4a6fb8),
        feedback_error_border: h(0xa0464e),
        feedback_warning_border: h(0x8c6227),
        feedback_success_border: h(0x3d7a52),
        vcs_modified: h(0x92c3ff),
        vcs_added: h(0x8ed694),
        vcs_deleted: h(0xa5a8ae),
        diff_modified_stripe: h(0x1aabff),
        diff_inserted_stripe: h(0x009924),
        diff_deleted_stripe: h(0xa66a32),
        vcs_untracked: h(0xffaaa5),
        vcs_ignored: h(0xe5b48c),
        vcs_conflict: h(0xff8f8a),
        editor_fg: h(0xe3e4e8),
        caret: h(0xffffff),
        current_line: h(0x131418),
        grid_row_hover: h(0x26282c),
        heatmap_low: ha(0x57965c99),
        heatmap_high: ha(0xbd575799),
        line_number: h(0x8b8e95),
        line_number_current: h(0xe3e4e8),
        border_gutter: h(0x45474d),
        indent_guide: h(0x45474d),
        selection: h(0x2a5bb8),
        selection_inactive: h(0x1f3f7a),
        matched_brace: h(0x55585f),
        identifier_read: h(0x3f4a44),
        identifier_write: h(0x553840),
        search_result: h(0x146a7d),
        // The editor text keeps its colour on a find match, so the web's bright fill is darkened to stay readable.
        search_match: h(0x7a6420),
        search_match_current: h(0x9c7f1f),
        fold_placeholder: h(0x33353b),
        inlay_fg: h(0xccced3),
        inlay_bg: h(0x33353b),
        debug_line: h(0x002673),
        breakpoint_line: h(0x4d1f28),
        wave_error: h(0xff6b78),
        wave_warning: h(0xffd36b),
        gutter_modified: h(0x6e95e8),
        gutter_added: h(0x6fb875),
        gutter_deleted: h(0xa5a8ae),
        scrollbar: ha(0xffffff4d),
        scrollbar_hover: ha(0xffffff80),
        ansi_red: h(0xff6b68),
        ansi_green: h(0x7ac74f),
        ansi_blue: h(0x5aaaf0),
        bracket_1: h(0xffd700),
        bracket_2: h(0xee90ee),
        bracket_3: h(0x87cefa),
        bracket_4: h(0x8fef8f),
        bracket_5: h(0xffa07a),
        rainbow_1: h(0x8fd0de),
        rainbow_2: h(0xf0b88a),
        rainbow_3: h(0xbedc8a),
        rainbow_4: h(0xe8a8e4),
        rainbow_5: h(0xb0bcff),
    }
}

impl Palette {
    /// The palette of a built-in theme id (an unknown id gets the Islands theme of its kind), with the
    /// red-green vision adjustment when `red_green` is on.
    pub fn named(id: &str, red_green: bool) -> Palette {
        let (id, _, dark) = builtin(id);
        let mut p = match id {
            "dark-hc" => high_contrast(),
            "solarized-light" => solarized(false),
            "solarized-dark" => solarized(true),
            _ => Palette::of(dark),
        };
        if red_green {
            // Additions in blue, modifications in amber instead of green / blue.
            if dark {
                (p.vcs_added, p.vcs_modified, p.gutter_added, p.gutter_modified) =
                    (h(0x5ea4f2), h(0xd6a24a), h(0x3f7fd0), h(0xa37a2c));
                p.success = h(0x6aa6f0);
            } else {
                (p.vcs_added, p.vcs_modified, p.gutter_added, p.gutter_modified) =
                    (h(0x0a5bd1), h(0x8c5a00), h(0x7aaaf2), h(0xe0b45a));
                p.success = h(0x1f66cc);
            }
            p.diff_inserted_stripe = p.gutter_added;
            p.diff_modified_stripe = p.gutter_modified;
            // The Islands schemes' own red-green variants; other themes keep their editor colours.
            if id == "dark" {
                p.wave_error = h(0xe57132);
                (p.identifier_read, p.identifier_write) = (h(0x32394c), h(0x253873));
                (p.search_result, p.breakpoint_line) = (h(0x363827), h(0x42372b));
            } else if id == "light" {
                (p.identifier_read, p.identifier_write) = (h(0xd9e6ff), h(0xe0e0cc));
            }
        }
        p
    }

    /// The five rainbow bracket colours, outermost first.
    pub fn brackets(&self) -> [Hsla; 5] {
        [self.bracket_1, self.bracket_2, self.bracket_3, self.bracket_4, self.bracket_5]
    }

    /// The five rainbow indent guide colours, outermost first.
    pub fn rainbow(&self) -> [Hsla; 5] {
        [self.rainbow_1, self.rainbow_2, self.rainbow_3, self.rainbow_4, self.rainbow_5]
    }
}

/// WCAG 2.x contrast ratio of two colours (1–21), as the web's `contrast.ts`.
pub fn contrast(a: Hsla, b: Hsla) -> f32 {
    let lum = |c: Hsla| {
        let c = Rgba::from(c);
        let lin = |v: f32| if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
    };
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

type Field = fn(&mut Palette) -> &mut Hsla;

/// The palette colour each design token sets, for themes from plugins.
pub(super) static TOKENS: &[(&str, Field)] = &[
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
    ("--tab-underline-selected", |p| &mut p.tab_underline),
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
    ("--border-island", |p| &mut p.border_island),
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
    ("--bg-grid-row-hover", |p| &mut p.grid_row_hover),
    ("--db-heatmap-low", |p| &mut p.heatmap_low),
    ("--db-heatmap-high", |p| &mut p.heatmap_high),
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
    if value.trim() == "transparent" {
        return Some(ha(0));
    }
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
