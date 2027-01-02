//! Colours, metrics and fonts of the window, of the Islands Dark and Islands Light themes.
//!
//! Views read colours through [`palette`] and sizes from [`metrics`]; the kit's own widgets read the same
//! values because both palettes are installed into gpui-component's `Theme` (see [`config`]).

use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::component::input::{GutterColumn, GutterStyle};
use gpui_kit::component::{Theme, ThemeConfig, ThemeMode};
use gpui_kit::{
    App, FontFeatures, Global, Hsla, InteractiveElement as _, ParentElement as _, Rgba, Styled as _, Window, rgb, rgba,
};
use ide_core::settings::AppearanceSettings;
use std::rc::Rc;

pub mod imported;
mod palette;
mod syntax;

use palette::{BLUE, CYAN, GREEN, MAGENTA, ORANGE, RED, TOKENS, VIOLET, YELLOW};
pub use palette::{BUILTIN_THEMES, Palette, builtin, contrast, css_color};
pub use syntax::{ATTRIBUTES, LANGUAGE_ATTRIBUTES};
use syntax::{PUNCTUATION, syntax};

/// The family the UI text uses.
pub const UI_FONT: &str = "Inter";
/// The family of the bundled italic face of Inter (the static Inter files have none, and the text system draws no slant of its own).
pub const UI_ITALIC_FONT: &str = "Inter Variable";
/// The family of code unless the user chose another: [`code_family`] has the one in effect.
const CODE_FONT: &str = "JetBrains Mono";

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
        .with_line_number_font_size(crate::shell::viewopts::code_size() - gpui_kit::px(1.))
}

thread_local! {
    static CODE_FONT_IN_USE: std::cell::RefCell<(gpui_kit::SharedString, f32)> =
        const { std::cell::RefCell::new((gpui_kit::SharedString::new_static(CODE_FONT), DEFAULT_CODE_FONT_SIZE)) };
    static UI_FONT_IN_USE: std::cell::RefCell<(gpui_kit::SharedString, f32)> =
        const { std::cell::RefCell::new((gpui_kit::SharedString::new_static(UI_FONT), DEFAULT_UI_FONT_SIZE)) };
    static LINE_RATIO: std::cell::Cell<f32> = const { std::cell::Cell::new(0.) };
    static COMPACT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static ZOOM: std::cell::Cell<u32> = const { std::cell::Cell::new(100) };
    static GENERATION: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static STORING: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static STORED: std::cell::RefCell<Vec<futures::channel::oneshot::Sender<()>>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Counts the palettes installed; views that cache colours compare it to know the theme changed.
pub fn generation() -> u32 {
    GENERATION.get()
}

/// The UI text size of the theme, and the range of `appearance.uiFontSize`.
pub const DEFAULT_UI_FONT_SIZE: f32 = 13.;
pub const UI_FONT_SIZES: std::ops::RangeInclusive<f32> = 10.0..=18.0;

/// The editor text size of the theme, and the range of `editor.fontSize`.
pub const DEFAULT_CODE_FONT_SIZE: f32 = 13.;
pub const CODE_FONT_SIZES: std::ops::RangeInclusive<f32> = 6.0..=72.0;

/// The editor font family and size in effect (`editor.fontFamily`, `editor.fontSize`); UI thread only.
pub fn code_font() -> (gpui_kit::SharedString, f32) {
    CODE_FONT_IN_USE.with_borrow(Clone::clone)
}

/// The font family of code in effect, for code outside the editor too; UI thread only.
pub fn code_family() -> gpui_kit::SharedString {
    code_font().0
}

/// The family that `editor.fontFamily` stands for while it is empty, for the list of fonts in the settings.
pub fn default_code_family() -> &'static str {
    CODE_FONT
}

/// The range of `editor.lineSpacing` above 0.
pub const LINE_SPACINGS: std::ops::RangeInclusive<f32> = 0.5..=5.0;

/// The editor's line height for one point of font size, when `editor.lineSpacing` sets one; UI thread only.
pub fn line_ratio() -> Option<f32> {
    Some(LINE_RATIO.get()).filter(|r| *r > 0.)
}

/// The UI font family and size in effect; read by the UI thread only.
pub fn ui_font() -> (gpui_kit::SharedString, f32) {
    UI_FONT_IN_USE.with_borrow(Clone::clone)
}

/// The IDE zoom range in percent.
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

/// Sizes of the default density; the heights that differ follow compact mode.
pub mod metrics {
    use gpui_kit::{Pixels, px};

    fn dense(normal: f32, compact: f32) -> Pixels {
        px(if super::compact() { compact } else { normal })
    }

    /// Title bar height.
    pub fn titlebar() -> Pixels {
        dense(40., 32.)
    }
    /// Change lane beside the diff viewer (12 px).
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
    /// Base text size: `appearance.uiFontSize` while "Use custom font" is on, else 13.
    pub fn fs_ui() -> Pixels {
        px(super::ui_font().1)
    }
    /// Small text (stripe labels, secondary text), one point under [`fs_ui`].
    pub fn fs_small() -> Pixels {
        px(super::ui_font().1 - 1.)
    }
    /// Tiny text, two points under [`fs_ui`].
    pub fn fs_tiny() -> Pixels {
        px(super::ui_font().1 - 2.)
    }
    /// A title inside a page, two points over [`fs_ui`].
    pub fn fs_title() -> Pixels {
        px(super::ui_font().1 + 2.)
    }
    /// The headline of a page, nine points over [`fs_ui`].
    pub fn fs_headline() -> Pixels {
        px(super::ui_font().1 + 9.)
    }
    /// The width of a column of text that needs `default` at the default interface size.
    pub fn column(default: f32) -> Pixels {
        px(default * super::ui_font().1 / super::DEFAULT_UI_FONT_SIZE)
    }
    /// Editor text size (`editor.fontSize`), before the editor zoom.
    pub fn fs_code() -> Pixels {
        px(super::code_font().1)
    }
    /// Editor line height.
    pub const LH_CODE: Pixels = px(22.);
    /// Icon edge in rows, tabs and buttons.
    pub const ICON: Pixels = px(16.);
    /// The line a theme draws under the active editor tab (`EditorTabs.underlineHeight`).
    pub const TAB_UNDERLINE: Pixels = px(3.);
    /// The square where two gaps between tool windows meet, dragged to resize both.
    pub const CORNER_HANDLE: Pixels = px(12.);
    /// Icon edge on the stripes.
    pub const ICON_STRIPE: Pixels = px(20.);
}

fn h(v: u32) -> Hsla {
    rgb(v).into()
}

fn ha(v: u32) -> Hsla {
    rgba(v).into()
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

/// The user's choice of theme: `appearance` in the settings.
#[derive(Clone, Debug, PartialEq)]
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
    /// `appearance.showStatusBar`.
    pub show_status_bar: bool,
    /// `appearance.mainToolbar`; unset is the default toolbar.
    pub main_toolbar: Option<ide_core::settings::MainToolbarSettings>,
    /// `appearance.redGreenVision`: colours adjusted for red-green vision deficiency.
    pub red_green: bool,
    /// `appearance.backgroundImage`: an image shown through the window.
    pub background: ide_core::settings::BackgroundImageSettings,
    /// `appearance.projectColorsInToolbar` and `projectColorStrength` (percent): the project colour washes
    /// into the title bar.
    pub project_colors: bool,
    pub project_color_strength: u8,
    /// `appearance.projectColorFullWidth`: the colour keeps its strength over the whole title bar.
    pub project_color_full_width: bool,
    /// `appearance.uiFontFamily` and `uiFontSize` while `useCustomFont` is on, else the theme's.
    pub ui_font: (String, f32),
    /// `editor.fontFamily` and `editor.fontSize`.
    pub code_font: (String, f32),
    /// `editor.lineSpacing`: the line height as a multiple of the font height; 0 for the usual one.
    pub line_spacing: f32,
    /// `editor.colorScheme`: a built-in scheme id, or `theme-default` for the theme's own.
    pub color_scheme: String,
    /// `editor.colorOverrides`: scheme id → attribute id → its colour and font style.
    pub color_overrides: ColorOverrides,
}

/// Editor › Color Scheme edits, by scheme id and attribute id.
pub type ColorOverrides = std::collections::BTreeMap<
    String,
    std::collections::BTreeMap<String, ide_core::editor_settings::TextAttributesOverride>,
>;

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
            show_status_bar: a.show_status_bar,
            main_toolbar: a.main_toolbar.clone(),
            red_green: a.red_green_vision,
            background: a.background_image.clone(),
            project_colors: a.project_colors_in_toolbar,
            project_color_strength: a.project_color_strength.clamp(10, 70),
            project_color_full_width: a.project_color_full_width,
            ui_font: if a.use_custom_font {
                let family = a.ui_font_family.trim();
                (
                    if family.is_empty() { UI_FONT.to_owned() } else { family.to_owned() },
                    if a.ui_font_size.is_finite() {
                        a.ui_font_size.clamp(*UI_FONT_SIZES.start(), *UI_FONT_SIZES.end())
                    } else {
                        DEFAULT_UI_FONT_SIZE
                    },
                )
            } else {
                (UI_FONT.to_owned(), DEFAULT_UI_FONT_SIZE)
            },
            code_font: (CODE_FONT.to_owned(), DEFAULT_CODE_FONT_SIZE),
            line_spacing: 0.,
            color_scheme: THEME_SCHEME.to_owned(),
            color_overrides: ColorOverrides::new(),
        }
    }
}

impl Setting {
    /// The appearance settings with the editor font of `settings`.
    pub fn from_settings(settings: &ide_core::settings::Settings) -> Self {
        let mut setting = Self::from(&settings.appearance);
        let family = settings.editor.font_family.trim();
        let size = settings.editor.font_size;
        setting.code_font = (
            if family.is_empty() { CODE_FONT.to_owned() } else { family.to_owned() },
            if size.is_finite() {
                size.clamp(*CODE_FONT_SIZES.start(), *CODE_FONT_SIZES.end())
            } else {
                DEFAULT_CODE_FONT_SIZE
            },
        );
        let spacing = settings.editor.line_spacing;
        setting.line_spacing = if spacing.is_finite() && spacing > 0. {
            spacing.clamp(*LINE_SPACINGS.start(), *LINE_SPACINGS.end())
        } else {
            0.
        };
        setting.color_scheme = settings.editor.color_scheme.clone();
        setting.color_overrides = settings.editor.color_overrides.clone();
        setting
    }

    /// The editor scheme in effect for the theme `theme_id`: the chosen built-in one, else the theme's.
    pub fn scheme_id(&self, theme_id: &'static str) -> &'static str {
        BUILTIN_THEMES.iter().find(|t| t.0 == self.color_scheme).map_or(theme_id, |t| t.0)
    }
}

impl Setting {
    /// The theme id in effect, given the OS appearance.
    fn chosen(&self, system_dark: bool) -> &str {
        if self.sync_with_os || self.theme == "system" {
            if system_dark { &self.preferred_dark } else { &self.preferred_light }
        } else {
            &self.theme
        }
    }

    /// Whether the dark palette is in effect, given the OS appearance.
    pub fn is_dark(&self, system_dark: bool) -> bool {
        let id = self.chosen(system_dark);
        if id.starts_with("plugin:") { self.sync_with_os && system_dark } else { builtin(id).2 }
    }

    /// The built-in theme in effect: a plugin theme shows the Islands theme of its kind.
    pub fn theme_id(&self, system_dark: bool) -> &'static str {
        let id = self.chosen(system_dark);
        if id.starts_with("plugin:") { if self.is_dark(system_dark) { "dark" } else { "light" } } else { builtin(id).0 }
    }
}

impl Global for Setting {}

fn hex(c: Hsla) -> String {
    let c = Rgba::from(c);
    let b = |v: f32| (v * 255.).round() as u8;
    format!("#{:02x}{:02x}{:02x}{:02x}", b(c.r), b(c.g), b(c.b), b(c.a))
}

/// `editor.colorScheme` that follows the IDE theme.
pub const THEME_SCHEME: &str = "theme-default";

/// Lays the Color Scheme overrides of one scheme over its highlight styles: foreground, bold and italic
/// of the syntax attributes; foreground and background of Default text.
fn apply_overrides(
    highlight: &mut serde_json::Map<String, serde_json::Value>,
    syntax: &mut serde_json::Value,
    overrides: &std::collections::BTreeMap<String, ide_core::editor_settings::TextAttributesOverride>,
) {
    let color = |v: &Option<String>| v.as_deref().and_then(css_color).map(hex);
    let common = |id: &str| ATTRIBUTES.iter().find(|a| a.0 == id).map(|a| a.2);
    // The attributes of one language go last: they are laid over the common ones.
    for (id, o) in overrides {
        let Some(names) = common(id) else { continue };
        if *id == "text" {
            if let Some(fg) = color(&o.foreground) {
                highlight.insert("editor.foreground".into(), fg.into());
            }
            if let Some(bg) = color(&o.background) {
                highlight.insert("editor.background".into(), bg.clone().into());
                highlight.insert("editor.gutter.background".into(), bg.into());
            }
            continue;
        }
        for name in names {
            let Some(style) = syntax.get_mut(*name).and_then(serde_json::Value::as_object_mut) else { continue };
            override_style(style, o);
        }
        // What the user chose for every language goes before the scheme's own colours of one.
        for styles in syntax["languages"].as_object_mut().into_iter().flat_map(|l| l.values_mut()) {
            for name in names {
                if let Some(style) = styles.get_mut(*name).and_then(serde_json::Value::as_object_mut) {
                    override_style(style, o);
                }
            }
        }
    }
    for (id, o) in overrides {
        let own = LANGUAGE_ATTRIBUTES.iter().find(|a| a.0 == id).map(|a| (a.2.to_vec(), a.3));
        // `python.keyword` is the Keyword of Python editors.
        let scoped = || {
            let (language, id) = id.split_once('.')?;
            Some((grammars(language), common(id)?))
        };
        let Some((languages, names)) = own.or_else(scoped) else { continue };
        let Some(all) = syntax["languages"].as_object_mut() else { continue };
        for language in languages {
            let styles = all.entry(language).or_insert_with(|| serde_json::json!({}));
            for name in names {
                if styles[*name].is_null() {
                    styles[*name] = serde_json::json!({});
                }
                if let Some(style) = styles[*name].as_object_mut() {
                    override_style(style, o);
                }
            }
        }
    }
}

/// The syntax colours of a theme file and the highlight names they paint.
const SYNTAX_TOKENS: &[(&str, &[&str])] = &[
    ("--fg-editor", &["embedded", "primary", "label"]),
    ("--syn-keyword", &["keyword", "preproc", "boolean", "type.builtin"]),
    ("--syn-string", &["string", "string.special", "string.special.symbol", "text.literal"]),
    ("--syn-type", &["type", "constructor", "enum", "variant"]),
    ("--syn-function", &["function"]),
    ("--syn-function-call", &["function.call"]),
    ("--syn-builtin", &["function.builtin"]),
    ("--syn-comment", &["comment", "tag.doctype"]),
    ("--syn-doc-comment", &["comment.doc"]),
    ("--syn-annotation", &["attribute"]),
    ("--syn-number", &["number"]),
    ("--syn-punct", PUNCTUATION),
    ("--syn-variable", &["variable", "variable.special"]),
    ("--syn-param", &["variable.parameter"]),
    ("--syn-self", &["variable.self"]),
    ("--syn-property", &["property"]),
    ("--syn-constant", &["constant"]),
    ("--syn-escape", &["string.escape"]),
    ("--syn-regexp", &["string.regex"]),
    ("--syn-tag", &["tag"]),
    // A theme without these has the colours of what they are like (`DSL_LIKE`).
    ("--syn-dsl-style1", &["dsl.style1"]),
    ("--syn-dsl-style2", &["dsl.style2"]),
    ("--syn-dsl-style3", &["dsl.style3"]),
    ("--syn-dsl-style4", &["dsl.style4"]),
    ("--syn-dsl-parameter", &["dsl.parameter"]),
    ("--syn-link", &["link_text", "link_uri"]),
    ("--syn-markup-heading", &["title"]),
    ("--fg-unused", &["comment.inactive"]),
    ("--fg-inlay", &["hint", "predictive"]),
];

/// The syntax colours the words of a DSL take in a theme file that has none for them.
const DSL_LIKE: [(&str, &str); 11] = [
    ("dsl.style1", "keyword"),
    ("dsl.style2", "property"),
    ("dsl.style3", "number"),
    ("dsl.style4", "attribute"),
    ("dsl.parameter", "string.escape"),
    ("function.extension", "function"),
    ("function.package", "function"),
    ("function.suspend", "function"),
    ("function.static", "variable"),
    ("property.package", "property"),
    ("argument.named", "number"),
];

/// Whether a theme file sets colours of the editor, not only of the windows around it.
pub fn paints_editor(tokens: &std::collections::BTreeMap<String, String>) -> bool {
    let editor = |t: &str| t.starts_with("--syn-") || t == "--fg-editor" || t == "--bg-editor";
    tokens.keys().any(|t| editor(t) && token_color(tokens, t).is_some())
}

/// The colour `tokens` give `name`, through `var(--other)` references between them.
fn token_color(tokens: &std::collections::BTreeMap<String, String>, name: &str) -> Option<Hsla> {
    let mut value = tokens.get(name)?.trim();
    // A theme may name a token that leads back to itself.
    for _ in 0..8 {
        let Some(other) = value.strip_prefix("var(").and_then(|v| v.strip_suffix(')')) else { break };
        value = tokens.get(other.trim())?.trim();
    }
    css_color(value)
}

/// Lays the syntax colours of a theme file over those of a built-in scheme.
fn apply_syntax_tokens(syntax: &mut serde_json::Value, tokens: &std::collections::BTreeMap<String, String>) {
    let mut painted = false;
    for (token, names) in SYNTAX_TOKENS {
        let Some(color) = token_color(tokens, token) else { continue };
        painted |= token.starts_with("--syn-");
        for name in *names {
            if syntax[*name].is_null() {
                syntax[*name] = serde_json::json!({});
            }
            syntax[*name]["color"] = hex(color).into();
        }
    }
    for (token, name) in [("--syn-comment-style", "comment"), ("--syn-comment-style", "comment.doc")] {
        if let Some(style @ ("italic" | "normal")) = tokens.get(token).map(|s| s.trim()) {
            syntax[name]["font_style"] = style.into();
        }
    }
    // The scheme's own colours for C# or Rust belong to the colours just replaced.
    if painted {
        for (name, like) in DSL_LIKE {
            if token_color(tokens, &format!("--syn-{}", name.replace('.', "-"))).is_none() {
                syntax[name] = syntax[like].clone();
            }
        }
        syntax["languages"] = serde_json::json!({});
    }
}

/// The editor grammars of the language a scheme names.
fn grammars(language: &str) -> Vec<&str> {
    match language {
        "typescript" => vec!["typescript", "tsx"],
        "cpp" => vec!["cpp", "c"],
        _ => vec![language],
    }
}

fn override_style(
    style: &mut serde_json::Map<String, serde_json::Value>,
    o: &ide_core::editor_settings::TextAttributesOverride,
) {
    if let Some(fg) = o.foreground.as_deref().and_then(css_color).map(hex) {
        style.insert("color".into(), fg.into());
    }
    if let Some(bold) = o.bold {
        style.insert("font_weight".into(), (if bold { 700 } else { 400 }).into());
    }
    if let Some(italic) = o.italic {
        style.insert("font_style".into(), (if italic { "italic" } else { "normal" }).into());
    }
    match o.effect.as_deref() {
        Some("underline") => _ = style.insert("underline".into(), true.into()),
        Some("none") => _ = style.insert("underline".into(), false.into()),
        _ => {}
    }
}

/// The theme file of one palette for gpui-component: UI colours, fonts, radii and the editor's highlight theme.
pub fn config(dark: bool) -> ThemeConfig {
    config_of(if dark { "dark" } else { "light" }, false)
}

/// The theme file of a built-in theme id, with or without the red-green adjustment.
pub fn config_of(id: &str, red_green: bool) -> ThemeConfig {
    let (id, label, dark) = builtin(id);
    config_with(Palette::named(id, red_green), id, label, dark, red_green, None)
}

/// The editor part of a theme file: the scheme whose colours the editor takes, and the overrides of it.
struct EditorScheme<'a> {
    id: &'static str,
    /// The colours a theme plugin sets on top of the scheme `id`.
    tokens: Option<&'a std::collections::BTreeMap<String, String>>,
    overrides: Option<&'a std::collections::BTreeMap<String, ide_core::editor_settings::TextAttributesOverride>>,
}

/// The theme file of palette `p`, labelled `label`.
fn config_with(
    p: Palette,
    id: &str,
    label: &str,
    dark: bool,
    red_green: bool,
    editor: Option<EditorScheme>,
) -> ThemeConfig {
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
        ("button.background", c(p.control)),
        ("button.hover.background", c(p.control_hover)),
        ("button.active.background", c(p.control_hover)),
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
        // Also what a ghost button shows while it is toggled on.
        ("secondary.active.background", c(p.selected)),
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
    // Another scheme than the theme's brings its own editor surfaces along with its syntax colours.
    let scheme = editor.as_ref().map_or(id, |e| e.id);
    let tokens = editor.as_ref().and_then(|e| e.tokens);
    let e = match tokens {
        Some(tokens) => Palette::named(scheme, red_green).with_tokens(tokens),
        None if scheme == id => p,
        None => Palette::named(scheme, red_green),
    };
    let editor_bg = tokens.and_then(|t| token_color(t, "--bg-editor")).unwrap_or(e.island);
    let gutter_bg = tokens.and_then(|t| token_color(t, "--bg-editor-gutter")).unwrap_or(editor_bg);
    let mut highlight = serde_json::Map::new();
    for (key, value) in [
        ("editor.foreground", c(e.editor_fg)),
        ("editor.background", c(editor_bg)),
        ("editor.active_line.background", c(e.current_line)),
        ("editor.line_number", c(e.line_number)),
        ("editor.active_line_number", c(e.line_number_current)),
        ("editor.invisible", c(e.line_number)),
        ("editor.gutter.background", c(gutter_bg)),
        ("editor.gutter.border", c(e.border_gutter)),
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
    let mut syntax = syntax(scheme, red_green);
    if let Some(tokens) = tokens {
        apply_syntax_tokens(&mut syntax, tokens);
    }
    if let Some(overrides) = editor.and_then(|e| e.overrides) {
        apply_overrides(&mut highlight, &mut syntax, overrides);
    }
    highlight.insert("syntax".into(), syntax);
    let mut value = serde_json::Map::new();
    value.insert("name".into(), label.into());
    value.insert("mode".into(), (if dark { "dark" } else { "light" }).into());
    let (family, size) = ui_font();
    value.insert("font.family".into(), family.to_string().into());
    value.insert("font.size".into(), size.into());
    let (family, size) = code_font();
    value.insert("mono_font.family".into(), family.to_string().into());
    value.insert("mono_font.size".into(), size.into());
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
    pub name: String,
    pub dark: bool,
    pub tokens: std::collections::BTreeMap<String, String>,
    /// The image the theme shows through the window while the user has chosen none.
    pub background: Option<ide_core::settings::BackgroundImageSettings>,
}

/// The plugin theme the plugin host has selected, if any.
#[derive(Default)]
struct SelectedPluginTheme(Option<PluginTheme>);

impl Global for SelectedPluginTheme {}

/// The themes of the live plugins that paint the editor: each is a colour scheme of its own too.
#[derive(Default)]
struct PluginSchemes(Vec<PluginTheme>);

impl Global for PluginSchemes {}

/// How `editor.colorScheme` names the editor colours of the plugin theme `reference` (`plugin:<plugin>/<theme>`).
fn scheme_ref(reference: &str) -> String {
    format!("plugin-scheme:{}", reference.trim_start_matches("plugin:"))
}

/// The colour schemes theme plugins bring: the value of `editor.colorScheme` and the name.
pub fn plugin_schemes(cx: &App) -> Vec<(String, String)> {
    let list = cx.try_global::<PluginSchemes>().map(|s| s.0.as_slice()).unwrap_or_default();
    list.iter().map(|t| (scheme_ref(&t.reference), t.name.clone())).collect()
}

/// Sets the themes of the live plugins; those that paint the editor are offered as colour schemes.
pub fn set_plugin_schemes(themes: Vec<PluginTheme>, cx: &mut App) {
    let list: Vec<_> = themes.into_iter().filter(|t| paints_editor(&t.tokens)).collect();
    if cx.try_global::<PluginSchemes>().map_or(list.is_empty(), |s| s.0 == list) {
        return;
    }
    cx.set_global(PluginSchemes(list));
    reapply(cx);
}

/// Installs the colours of the setting in effect again.
fn reapply(cx: &mut App) {
    if let Some(setting) = cx.try_global::<Setting>().cloned() {
        let system_dark = cx.window_appearance() == gpui_kit::WindowAppearance::Dark;
        set_setting(setting, system_dark, cx);
    }
}

/// The plugin or imported theme in effect: the one the setting names.
fn plugin_theme(cx: &App) -> Option<PluginTheme> {
    let setting = cx.try_global::<Setting>()?;
    let system_dark = cx.window_appearance() == gpui_kit::WindowAppearance::Dark;
    let wanted = setting.chosen(system_dark);
    let selected = cx.try_global::<SelectedPluginTheme>().and_then(|t| t.0.clone());
    selected.filter(|t| t.reference == wanted).or_else(|| imported::in_effect(wanted, cx))
}

/// The background image in effect: the user's, else the one of the plugin theme.
pub fn background_image(cx: &App) -> ide_core::settings::BackgroundImageSettings {
    let own = cx.global::<Setting>().background.clone();
    if !own.path.is_empty() {
        return own;
    }
    plugin_theme(cx).and_then(|t| t.background).unwrap_or(own)
}

/// Sets the plugin theme the host selected (or none); every window repaints when it is in effect.
pub fn set_plugin_theme(theme: Option<PluginTheme>, cx: &mut App) {
    if cx.try_global::<SelectedPluginTheme>().is_some_and(|t| t.0 == theme) {
        return;
    }
    cx.set_global(SelectedPluginTheme(theme));
    reapply(cx);
}

fn install(id: &str, red_green: bool, cx: &mut App) {
    let plugin = plugin_theme(cx);
    let id = plugin.as_ref().map_or(id, |t| if t.dark { "dark" } else { "light" });
    let (id, label, dark) = builtin(id);
    GENERATION.set(GENERATION.get().wrapping_add(1));
    let palette = match &plugin {
        Some(t) => Palette::named(if t.dark { "dark" } else { "light" }, red_green).with_tokens(&t.tokens),
        None => Palette::named(id, red_green),
    };
    cx.set_global(palette);
    let setting = cx.try_global::<Setting>();
    let chosen = setting.map_or(THEME_SCHEME, |s| s.color_scheme.as_str());
    let schemes = cx.try_global::<PluginSchemes>().map(|s| s.0.as_slice()).unwrap_or_default();
    let scheme = setting.map_or(id, |s| s.scheme_id(id));
    // The scheme of a plugin that is off or gone shows the theme's own colours until it is back.
    let from_plugin = match schemes.iter().find(|t| scheme_ref(&t.reference) == chosen) {
        Some(t) => Some(t),
        None if BUILTIN_THEMES.iter().any(|t| t.0 == chosen) => None,
        None => plugin.as_ref(),
    };
    let overrides = setting.map(|s| &s.color_overrides);
    let editor = match from_plugin {
        Some(t) => {
            let base = if t.dark { "dark" } else { "light" };
            let own = overrides.and_then(|o| o.get(&scheme_ref(&t.reference)).or_else(|| o.get(base)));
            EditorScheme { id: base, tokens: Some(&t.tokens), overrides: own }
        }
        None => EditorScheme { id: scheme, tokens: None, overrides: overrides.and_then(|o| o.get(scheme)) },
    };
    let current = Rc::new(config_with(palette, id, label, dark, red_green, Some(editor)));
    // The kit's slot of the other kind keeps the Islands theme of that kind.
    let (light, night) = if dark {
        (Rc::new(config_of("light", red_green)), current.clone())
    } else {
        (current.clone(), Rc::new(config_of("dark", red_green)))
    };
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
    crate::ui::icons::register_fonts(cx);
    let locale = crate::backend::Backend::appearance(cx).map(|a| a.locale).unwrap_or_default();
    crate::app::locale::set(&locale);
    let setting = saved(cx);
    let (id, red_green) =
        (setting.theme_id(cx.window_appearance() == gpui_kit::WindowAppearance::Dark), setting.red_green);
    COMPACT.set(setting.compact_mode);
    ZOOM.set(setting.zoom);
    set_ui_font(&setting, cx);
    imported::follow(&setting, cx.window_appearance() == gpui_kit::WindowAppearance::Dark, cx);
    cx.set_global(setting);
    install(id, red_green, cx);
    Theme::update(cx, |theme| theme.cursor_blink = crate::ui::gfx::caret_policy(crate::ui::gfx::config()));
    crate::ui::icons::load(cx);
}

fn saved(cx: &App) -> Setting {
    crate::backend::Backend::settings(cx).map(|s| Setting::from_settings(&s)).unwrap_or_default()
}

fn set_ui_font(setting: &Setting, cx: &App) {
    LINE_RATIO.set(if setting.line_spacing > 0. {
        // Measured large, so that rounding to pixels does not count.
        let (text, size) = (cx.text_system(), gpui_kit::px(1000.));
        let font = text.resolve_font(&gpui_kit::font(setting.code_font.0.clone()));
        let height = f32::from(text.ascent(font, size)) + f32::from(text.descent(font, size)).abs();
        height / 1000. * setting.line_spacing
    } else {
        0.
    });
    let (family, size) = &setting.ui_font;
    UI_FONT_IN_USE.set((gpui_kit::SharedString::from(family.clone()), *size));
    let (family, size) = &setting.code_font;
    CODE_FONT_IN_USE.set((gpui_kit::SharedString::from(family.clone()), *size));
}

/// Stores appearance values the windows show already (`set_setting` applied them). Until `write` has ended
/// the settings files hold the previous values: [`storing`] tells a re-read of them not to put those back.
pub fn store<Fut>(
    backend: &crate::backend::Backend,
    cx: &mut App,
    write: impl FnOnce(std::sync::Arc<ide_host::Host>, std::sync::Arc<str>) -> Fut + Send + 'static,
) where
    Fut: std::future::Future<Output = ide_core::IdeResult<()>> + Send + 'static,
{
    STORING.set(STORING.get() + 1);
    let written = backend.call(cx, write);
    let (ended, result) = futures::channel::oneshot::channel();
    cx.spawn(async move |_| {
        ended.send(written.await).ok();
        STORING.set(STORING.get() - 1);
        if !storing() {
            for tx in STORED.take() {
                tx.send(()).ok();
            }
        }
    })
    .detach();
    let result = cx.spawn(async move |_| result.await.unwrap_or(Ok(())));
    backend.report(crate::backend::SETTING_NOT_SAVED, result, cx);
}

/// Whether a [`store`] has not ended yet: the settings files are older than what the windows show.
pub fn storing() -> bool {
    STORING.get() > 0
}

/// Resolves when no [`store`] is running any more (at once when none is).
pub fn stored() -> futures::channel::oneshot::Receiver<()> {
    let (tx, rx) = futures::channel::oneshot::channel();
    if storing() {
        STORED.with_borrow_mut(|waiting| waiting.push(tx));
    } else {
        tx.send(()).ok();
    }
    rx
}

/// Switches to another setting at run time; every window repaints.
pub fn set_setting(setting: Setting, system_dark: bool, cx: &mut App) {
    let (id, red_green) = (setting.theme_id(system_dark), setting.red_green);
    COMPACT.set(setting.compact_mode);
    ZOOM.set(setting.zoom);
    set_ui_font(&setting, cx);
    imported::follow(&setting, system_dark, cx);
    cx.set_global(setting);
    install(id, red_green, cx);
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
    tooltip_raw(crate::ui::ctxpop::key_names(&crate::app::locale::text(&text.into())))
}

/// [`tooltip`] for text that is data (a variable's value), shown as it is.
pub fn tooltip_raw(
    text: impl Into<gpui_kit::SharedString>,
) -> impl Fn(&mut Window, &mut App) -> gpui_kit::AnyView + 'static {
    let text = text.into();
    move |window, cx| {
        let p = *palette(cx);
        let text = text.clone();
        gpui_kit::component::tooltip::Tooltip::element(move |_, _| {
            gpui_kit::div().debug_selector(|| "tooltip".into()).child(text.clone())
        })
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
        assert_eq!(
            (metrics::island_radius(), metrics::TAB_RADIUS, metrics::control_radius()),
            (px(8.), px(6.), px(3.))
        );
        assert_eq!(metrics::toolbar_button_radius(), px(4.));
        assert_eq!(
            (metrics::toolbar_widget(), metrics::control(), metrics::stripe_button()),
            (px(26.), px(24.), px(24.))
        );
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
    fn every_built_in_theme_loads_with_its_kind_and_name() {
        for (id, label, dark) in BUILTIN_THEMES {
            for red_green in [false, true] {
                let config = config_of(id, red_green);
                assert_eq!(config.mode, if dark { ThemeMode::Dark } else { ThemeMode::Light }, "{id}");
                assert_eq!(config.name.as_ref(), label);
                assert!(config.highlight.is_some());
            }
            let mut s = Setting { theme: id.into(), ..Setting::default() };
            assert_eq!((s.is_dark(!dark), s.theme_id(!dark)), (dark, id));
            s.sync_with_os = true;
            s.preferred_dark = id.into();
            assert_eq!(s.theme_id(true), id);
        }
        assert_eq!(builtin("plugin:x/y").0, "light");
        assert_eq!(builtin("dark-unknown").0, "dark");
    }

    #[test]
    fn solarized_takes_the_solarized_palette_in_chrome_and_editor() {
        let p = Palette::named("solarized-dark", false);
        assert_eq!((hex(p.island), hex(p.frame)), ("#002b36ff".into(), "#073642ff".into()));
        assert_eq!((hex(p.editor_fg), hex(p.accent)), ("#839496ff".into(), "#268bd2ff".into()));
        let syntax = config_of("solarized-dark", false).highlight.expect("highlight").syntax;
        assert_eq!(syntax.style("keyword").and_then(|s| s.color), Some(h(GREEN)));
        assert_eq!(syntax.style("string").and_then(|s| s.color), Some(h(CYAN)));
        assert_eq!(hex(Palette::named("solarized-light", false).island), "#fdf6e3ff");
    }

    #[test]
    fn high_contrast_keeps_text_readable_in_the_editor_and_tool_windows() {
        let p = Palette::named("dark-hc", false);
        for (what, fg, bg, min) in [
            ("editor text", p.editor_fg, p.island, 7.),
            ("tool window text", p.fg, p.island, 7.),
            ("secondary text", p.fg_secondary, p.island, 7.),
            ("status bar text", p.fg_muted, p.frame, 4.5),
            ("hints", p.fg_subtle, p.island, 4.5),
            ("line numbers", p.line_number, p.island, 4.5),
            ("selected rows", p.fg, p.selected, 4.5),
            ("text on a find match", p.editor_fg, p.search_match, 4.5),
            ("text in the selection", p.editor_fg, p.selection, 4.5),
            ("tooltips", p.tooltip_fg, p.tooltip_bg, 7.),
            ("buttons", p.on_accent, p.accent, 7.),
        ] {
            assert!(contrast(fg, bg) >= min, "{what}: {:.2}", contrast(fg, bg));
        }
        for name in ["keyword", "string", "comment", "function", "number", "property"] {
            let syntax = config_of("dark-hc", false).highlight.expect("highlight").syntax;
            let color = syntax.style(name).and_then(|s| s.color).expect(name);
            assert!(contrast(color, p.island) >= 7., "{name}");
        }
    }

    fn overridden(id: &'static str, overrides: &[(&str, &str)]) -> gpui_kit::component::highlighter::SyntaxColors {
        let overrides = overrides
            .iter()
            .map(|(id, fg)| {
                let o = ide_core::editor_settings::TextAttributesOverride {
                    foreground: Some((*fg).to_owned()),
                    ..Default::default()
                };
                ((*id).to_owned(), o)
            })
            .collect();
        let editor = EditorScheme { id, tokens: None, overrides: Some(&overrides) };
        let (id, label, dark) = builtin(id);
        config_with(Palette::named(id, false), id, label, dark, false, Some(editor))
            .highlight
            .expect("highlight")
            .syntax
    }

    #[test]
    fn a_language_attribute_colours_that_language_only() {
        let red = Some(h(0xff0000));
        let syntax = overridden("dark-hc", &[("java.typeParameter", "#ff0000"), ("python.keyword", "#ff0000")]);
        let color = |lang: &str, name: &str| syntax.style_in(lang, name).and_then(|s| s.color);
        assert_eq!((color("java", "type.parameter"), color("kotlin", "type.parameter")), (red, red));
        assert_eq!(color("rust", "type.parameter"), color("rust", "type"));
        assert_eq!(color("python", "keyword"), red);
        assert_eq!(color("python", "keyword.control"), red, "and what is part of it");
        assert_ne!(color("go", "keyword"), red);
        let syntax = overridden("dark-hc", &[("jsonBraces", "#ff0000")]);
        let color = |name: &str| syntax.style_in("json", name).and_then(|s| s.color);
        assert_eq!(color("punctuation.brace"), red);
        assert_eq!(color("punctuation.square"), color("punctuation"));
    }

    #[test]
    fn c_sharp_and_rust_have_the_colours_of_their_ides_until_the_user_chooses() {
        let color = |s: &gpui_kit::component::highlighter::SyntaxColors, lang: &str, name: &str| {
            s.style_in(lang, name).and_then(|s| s.color)
        };
        let dark = overridden("dark", &[]);
        assert_eq!(color(&dark, "csharp", "keyword.control"), Some(h(0x6c95eb)));
        assert_eq!(color(&dark, "csharp", "type.struct"), Some(h(0xe1bfff)));
        assert_eq!(color(&dark, "rust", "function.macro"), Some(h(0x4eade5)));
        assert_eq!(color(&dark, "go", "keyword"), Some(h(0xcf8e6d)));
        let light = overridden("light", &[]);
        assert_eq!(color(&light, "rust", "type.trait"), Some(h(0x835dda)));
        let chosen = overridden("dark", &[("keyword", "#ff0000")]);
        assert_eq!(color(&chosen, "csharp", "keyword"), Some(h(0xff0000)));
        let both = overridden("dark", &[("keyword", "#ff0000"), ("csharp.keyword", "#00ff00")]);
        assert_eq!(color(&both, "csharp", "keyword"), Some(h(0x00ff00)));
        assert_eq!(color(&both, "go", "keyword"), Some(h(0xff0000)));
    }

    #[test]
    fn java_tells_type_parameters_static_fields_and_reassigned_variables_apart() {
        for (id, want) in [("dark", 0x16baac), ("light", 0x007e8a), ("dark-hc", 0x37cccc), ("solarized-dark", YELLOW)] {
            let syntax = overridden(id, &[]);
            for lang in ["java", "kotlin"] {
                assert_eq!(syntax.style_in(lang, "type.parameter").and_then(|s| s.color), Some(h(want)), "{id} {lang}");
            }
            let field = syntax.style_in("java", "property.static.final").expect("a style");
            assert_eq!(field.color, syntax.style("property").and_then(|s| s.color));
            assert_eq!(field.font_style, Some(gpui_kit::FontStyle::Italic));
            let local = syntax.style_in("java", "variable.reassigned").expect("a style");
            assert_eq!(local.color, syntax.style("variable").and_then(|s| s.color));
            assert!(local.underline.is_some());
        }
    }

    #[test]
    fn a_theme_file_paints_the_syntax_and_leaves_the_rest_to_the_islands_scheme() {
        let tokens = [
            ("--syn-keyword", "#112233"),
            ("--syn-variable", "#445566"),
            ("--syn-param", "var(--syn-variable)"),
            ("--syn-self", "var(--syn-self)"),
            ("--syn-comment-style", "italic"),
            ("--bg-editor", "#010203"),
        ];
        let tokens = tokens.map(|(k, v)| (k.to_owned(), v.to_owned())).into();
        assert!(paints_editor(&tokens));
        assert!(!paints_editor(&[("--bg-frame".to_owned(), "#112233".to_owned())].into()));
        let editor = EditorScheme { id: "dark", tokens: Some(&tokens), overrides: None };
        let own = config_with(Palette::of(true), "dark", "T", true, false, Some(editor)).highlight.unwrap();
        let plain = config(true).highlight.unwrap();
        let color = |c: &gpui_kit::component::highlighter::HighlightThemeStyle, language, name| {
            c.syntax.style_in(language, name).and_then(|s| s.color)
        };
        assert_eq!(color(&own, "java", "keyword"), css_color("#112233"));
        assert_eq!(color(&own, "java", "variable.parameter"), css_color("#445566"));
        assert_eq!(color(&own, "java", "variable.self"), css_color("#445566"), "a token naming itself is left out");
        assert_eq!(color(&own, "java", "string"), color(&plain, "java", "string"));
        assert_eq!(color(&own, "csharp", "keyword"), css_color("#112233"), "not Rider's keyword");
        assert_eq!(own.editor_background, css_color("#010203"));
        let comment = own.syntax.style_in("java", "comment").unwrap();
        assert_eq!(comment.font_style, Some(gpui_kit::FontStyle::Italic));
    }

    #[test]
    fn red_green_vision_moves_additions_to_blue() {
        for id in ["light", "dark", "dark-hc", "solarized-dark"] {
            let (plain, adjusted) = (Palette::named(id, false), Palette::named(id, true));
            assert_ne!(plain.vcs_added, adjusted.vcs_added, "{id}");
            let b = Rgba::from(adjusted.vcs_added);
            assert!(b.b > b.g && b.b > b.r, "{id}: additions are blue");
        }
        let syntax =
            |rg| config_of("dark", rg).highlight.expect("highlight").syntax.style("keyword").and_then(|s| s.color);
        assert_ne!(syntax(false), syntax(true));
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
            assert_eq!(color("constant.builtin"), color("keyword"), "`true` and `null` are keywords");
            assert_eq!(color("number"), Some(h(number)));
            for call in ["function.call", "function.macro", "function.method", "operator"] {
                assert_eq!(color(call), Some(h(plain)), "{call} has the default colour");
            }
        }
    }

    #[gpui_kit::test]
    fn code_outside_the_editor_has_the_font_of_the_settings(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| {
            let mut settings = ide_core::settings::Settings::default();
            settings.editor.font_family = "Fira Code".into();
            set_ui_font(&Setting::from_settings(&settings), cx);
            assert_eq!(code_family().as_ref(), "Fira Code");
            settings.editor.font_family = String::new();
            set_ui_font(&Setting::from_settings(&settings), cx);
            assert_eq!(code_family().as_ref(), default_code_family());
        });
    }
}
