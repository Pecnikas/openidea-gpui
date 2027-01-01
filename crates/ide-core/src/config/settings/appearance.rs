//! Settings › Appearance & Behavior, notifications and the colours of files.

use super::*;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct FileColorSettings {
    pub enabled: bool,
    pub editor_tabs: bool,
    pub project_view: bool,
    /// Scope → colour; the first scope that holds a file gives its colour.
    pub colors: Vec<FileColor>,
}

impl Default for FileColorSettings {
    fn default() -> Self {
        let color = |scope: &str, color: &str| FileColor { scope: scope.into(), color: color.into() };
        Self {
            enabled: true,
            editor_tabs: true,
            project_view: true,
            colors: vec![color("Non-Project Files", "yellow"), color("Tests", "green")],
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct FileColor {
    /// A built-in scope (`Tests`, `Production`, `Project Files`, `Non-Project Files`) or a
    /// `scopes` entry, by name.
    pub scope: String,
    /// A palette name (`blue`, `green`, `orange`, `rose`, `violet`, `yellow`, `gray`) or `#rrggbb`.
    pub color: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct GeneralSettings {
    pub reopen_last_project: bool,
    pub confirm_exit: bool,
    /// When on, the last window closes instead of showing the Welcome screen.
    pub close_without_welcome: bool,
    /// When on, closing a window drops its saved editor tabs, so they are not restored next time.
    pub close_tabs_with_window: bool,
    /// Where Open… puts a project while one is open: `ask` | `new` | `same` | `attach`.
    pub open_project_in: String,
    /// What closing a remote development window does with its backend: `ask` | `keep` | `stop`.
    pub close_remote_window: String,
    /// Initial folder of the Open / Clone dialogs; empty = the OS default.
    pub default_project_directory: String,
    /// Save all files after `idle_seconds` without input.
    pub save_on_idle: bool,
    pub idle_seconds: u32,
    pub date_format: DateFormatSettings,
    /// File › Power Save Mode: no automatic popups (completion, parameter info,
    /// quick documentation) or background highlighting (usages, code vision).
    pub power_save_mode: bool,
    /// File › Rename Project… (project layer): the name shown for the project; empty = its folder name.
    pub project_name: String,
    /// Keep at most this many recent projects (grouped ones stay); 0 uses the default of 30.
    pub recent_projects_limit: u32,
    /// Where updates come from: `auto` (the CNB mirror for the Chinese UI, else GitHub) | `github` | `cnb`.
    pub update_source: String,
    pub auto_check_updates: bool,
    /// System Settings › Updates › Plugins: announce the marketplace's newer versions of installed
    /// plugins. The daily marketplace read (revocations) happens either way.
    pub auto_check_plugin_updates: bool,
    /// Download those updates without asking; they are installed the next time OpenIDEA starts.
    pub auto_download_plugin_updates: bool,
    /// System Settings › Block background network requests: OpenIDEA itself connects only for what
    /// the user opened or started. The settings of the individual checks keep their values.
    pub block_background_requests: bool,
    /// System Settings › Updates: open the What's New page after the app starts a new version.
    pub show_whats_new_after_update: bool,
    /// The version the app last started with, so the first start after an update is recognisable.
    pub last_run_version: String,
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            reopen_last_project: true,
            confirm_exit: true,
            close_without_welcome: false,
            close_tabs_with_window: false,
            open_project_in: "ask".into(),
            close_remote_window: "ask".into(),
            default_project_directory: String::new(),
            save_on_idle: false,
            idle_seconds: 15,
            date_format: DateFormatSettings::default(),
            power_save_mode: false,
            project_name: String::new(),
            recent_projects_limit: 0,
            update_source: "auto".into(),
            auto_check_updates: true,
            auto_check_plugin_updates: true,
            auto_download_plugin_updates: false,
            block_background_requests: false,
            show_whats_new_after_update: true,
            last_run_version: String::new(),
        }
    }
}

/// System Settings › Date Formats (Git log, Local History, blame).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct DateFormatSettings {
    /// Use `pattern` / `use24_hour` instead of the system locale's format.
    pub override_system: bool,
    /// `dd`, `MM`, `MMM`, `yy`, `yyyy` placeholders.
    pub pattern: String,
    pub use24_hour: bool,
    /// "Today", "Yesterday", "5 min ago".
    pub pretty: bool,
}

impl Default for DateFormatSettings {
    fn default() -> Self {
        Self { override_system: false, pattern: "dd.MM.yyyy".into(), use24_hour: true, pretty: true }
    }
}

/// Notifications page: global switches and the per-group display type.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct NotificationSettings {
    pub balloons: bool,
    pub sound: bool,
    /// Mirror balloon notifications to the OS when no OpenIDEA window is focused.
    #[serde(default = "default_true")]
    pub system_notifications: bool,
    /// Terminal command completions (#3712): `off` | `longRunning` | `all`.
    pub terminal_completion: String,
    /// `longRunning`: the run time a finished command must reach, in seconds.
    pub terminal_threshold_seconds: u32,
    /// Group id → display; groups not listed use their default.
    pub groups: BTreeMap<String, NotificationGroupSettings>,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            balloons: true,
            sound: false,
            system_notifications: true,
            terminal_completion: default_terminal_completion(),
            terminal_threshold_seconds: default_terminal_threshold_seconds(),
            groups: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct NotificationGroupSettings {
    /// `balloon` | `sticky` | `none`
    pub display: String,
    /// Also list it in the Notifications tool window.
    pub log: bool,
}

impl Default for NotificationGroupSettings {
    fn default() -> Self {
        Self { display: "balloon".into(), log: true }
    }
}

/// Where the Navigation Bar (the file path breadcrumbs) is shown. Mirrors
/// IDEA's `View | Appearance | Navigation Bar` (Top / Status Bar / Don't show).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum NavigationBarPosition {
    /// Above the editor, below the main menu / toolbar.
    Top,
    /// In the footer, next to the status bar widgets — the default, matching
    /// where the bar lived before the three-state choice existed.
    #[default]
    StatusBar,
    /// Not shown at all.
    Hidden,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct AppearanceSettings {
    /// A built-in theme id (`light`, `dark`, `dark-hc`, …), `system` (legacy
    /// "Sync with OS"), or a plugin's theme: `plugin:<plugin-id>/<theme-id>`.
    #[serde(deserialize_with = "theme_id")]
    #[specta(type = String)]
    pub theme: String,
    pub accent: String,
    pub ui_font_size: f32,
    pub locale: String,
    /// Follow the OS light/dark mode with the preferred themes below.
    pub sync_with_os: bool,
    #[serde(deserialize_with = "theme_id")]
    #[specta(type = String)]
    pub preferred_light_theme: String,
    #[serde(deserialize_with = "theme_id")]
    #[specta(type = String)]
    pub preferred_dark_theme: String,
    /// A plugin's file icon theme (`<plugin-id>/<theme-id>`); empty = the built-in icons.
    pub file_icon_theme: String,
    pub file_icon_theme_options: BTreeMap<String, FileIconThemeOptions>,
    /// IDE zoom in percent (50–300).
    pub zoom: u32,
    /// Apply `ui_font_family` / `ui_font_size` (otherwise the theme's).
    pub use_custom_font: bool,
    pub ui_font_family: String,
    /// Font tried when `ui_font_family` lacks a glyph; empty = none.
    pub ui_font_fallback: String,
    pub contrast_scrollbars: bool,
    /// Adjust colours for red-green vision deficiency.
    pub red_green_vision: bool,
    /// Turn off animations and transitions (also on when the OS asks for reduced motion).
    pub reduce_motion: bool,
    pub different_tool_window_background: bool,
    pub compact_mode: bool,
    /// IDEA "Use smaller indents in trees": tool window trees indent less per level.
    pub small_tree_indents: bool,
    /// Trees that opt in (the Project view) keep the folders containing the top row pinned while scrolling.
    pub tree_sticky_scroll: bool,
    /// Most folders the sticky stack holds (1-20).
    pub tree_sticky_scroll_max_rows: u8,
    /// Linux: WebKit animates each mouse wheel step
    pub smooth_scrolling: bool,
    pub full_path_in_title: bool,
    pub project_colors_in_toolbar: bool,
    /// Strength of the project colour tint in the window header, in percent (10–70).
    pub project_color_strength: u8,
    /// Spread the project colour across the toolbar instead of fading it out from the left.
    pub project_color_full_width: bool,
    pub dnd_with_alt_only: bool,
    pub menu_icons: bool,
    /// `hamburger` | `merged` | `toolbar` (a separate row): main menu presentation in the frameless title bar.
    pub main_menu_style: String,
    /// A lone Alt press focuses or opens the main menu (IDEA `ide.windows.main.menu.focus.on.alt`).
    pub main_menu_alt: bool,
    /// Settings open in a native window of their own (IDEA parity); off opens them
    /// as a dialog inside the project window, which needs no new webview.
    pub settings_in_separate_window: bool,
    /// `subpixel` | `greyscale` | `none`
    pub ide_antialiasing: String,
    pub editor_antialiasing: String,
    pub show_tool_window_bars: bool,
    pub show_tool_window_names: bool,
    pub show_tool_window_badges: bool,
    pub widescreen_tool_windows: bool,
    /// Each tool window keeps its own size; off, the windows of a side share one.
    pub remember_tool_window_sizes: bool,
    /// Tool window shortcuts hide an open unfocused window right away instead of focusing it first.
    pub toggle_tool_windows_on_shortcut: bool,
    /// View › Appearance › Toolbar; hidden leaves IDEA's compact window header.
    pub show_main_toolbar: bool,
    pub show_status_bar: bool,
    /// View › Appearance › Navigation Bar: the file path breadcrumbs, shown in
    /// the status bar by default, above the editor, or not at all.
    pub navigation_bar: NavigationBarPosition,
    /// Status bar widgets shown (`true`) or hidden (`false`) by the user
    /// (status bar context menu); widgets not listed use their default.
    pub status_bar_widgets: BTreeMap<String, bool>,
    /// Customize Main Toolbar; `None` = the default toolbar.
    pub main_toolbar: Option<MainToolbarSettings>,
    /// Appearance › Background Image: an image shown through the IDE window.
    pub background_image: BackgroundImageSettings,
    /// Appearance › Presentation Assistant: the name and shortcut of each action run.
    pub presentation_assistant: PresentationAssistantSettings,
}

/// Appearance › Presentation Assistant: shows the name and shortcut of each action the user runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct PresentationAssistantSettings {
    pub enabled: bool,
    /// `small` | `medium` | `large`.
    pub size: String,
    /// How long each popup stays, in seconds.
    pub duration_seconds: u32,
    /// `top-left`, `top`, `top-right`, `bottom-left`, `bottom` or `bottom-right` of the window.
    pub position: String,
    /// Also show the shortcut of the other platform's keymap (macOS ⇄ Windows/Linux).
    pub alternate_keymap: bool,
}

impl Default for PresentationAssistantSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            size: "medium".into(),
            duration_seconds: 4,
            position: "bottom".into(),
            alternate_keymap: false,
        }
    }
}

/// Appearance › Background Image. An empty `path` shows no image.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct BackgroundImageSettings {
    pub path: String,
    /// Percent, 0–100.
    pub opacity: u8,
    /// `scale` (cover the window) | `plain` (original size) | `tile`.
    pub fill: String,
    /// Where the image is anchored: `center`, `top-left`, `top`, `top-right`, `left`, `right`,
    /// `bottom-left`, `bottom`, `bottom-right`.
    pub anchor: String,
}

impl Default for BackgroundImageSettings {
    fn default() -> Self {
        Self { path: String::new(), opacity: 15, fill: "scale".into(), anchor: "center".into() }
    }
}

/// Main toolbar entries per side, in order: title widget ids (`project`,
/// `vcs.branch`…) or `action:<id>`. Widgets in neither list nor `hidden`
/// (registered later) keep their default place.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct FileIconThemeOptions {
    pub groups: BTreeMap<String, bool>,
    pub choices: BTreeMap<String, String>,
    pub hide_files: bool,
    pub hide_folders: bool,
    pub hollow_folders: bool,
    pub hide_ui_icons: bool,
    pub hide_psi_icons: bool,
    pub monochrome: Option<String>,
    pub saturation: Option<u8>,
    pub opacity: Option<u8>,
    pub icon_size: Option<u8>,
    pub row_height: Option<u8>,
    pub accent: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct MainToolbarSettings {
    pub left: Vec<String>,
    /// Centred in the toolbar (between the other two groups when they leave too little room).
    pub center: Vec<String>,
    pub right: Vec<String>,
    /// Widgets the user removed.
    pub hidden: Vec<String>,
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            theme: "light".into(),
            accent: "#3871e1".into(),
            ui_font_size: 13.0,
            locale: "en".into(),
            sync_with_os: false,
            preferred_light_theme: "light".into(),
            preferred_dark_theme: "dark".into(),
            file_icon_theme: String::new(),
            file_icon_theme_options: BTreeMap::new(),
            zoom: 100,
            use_custom_font: false,
            ui_font_family: "Inter".into(),
            ui_font_fallback: String::new(),
            contrast_scrollbars: false,
            red_green_vision: false,
            reduce_motion: false,
            different_tool_window_background: false,
            compact_mode: false,
            small_tree_indents: false,
            tree_sticky_scroll: false,
            tree_sticky_scroll_max_rows: 5,
            smooth_scrolling: true,
            full_path_in_title: false,
            project_colors_in_toolbar: true,
            project_color_strength: 22,
            project_color_full_width: false,
            dnd_with_alt_only: false,
            menu_icons: true,
            main_menu_style: "hamburger".into(),
            main_menu_alt: true,
            settings_in_separate_window: true,
            ide_antialiasing: "greyscale".into(),
            editor_antialiasing: "greyscale".into(),
            show_tool_window_bars: true,
            show_tool_window_names: false,
            show_tool_window_badges: true,
            widescreen_tool_windows: false,
            remember_tool_window_sizes: false,
            toggle_tool_windows_on_shortcut: false,
            show_main_toolbar: true,
            show_status_bar: true,
            navigation_bar: NavigationBarPosition::StatusBar,
            status_bar_widgets: BTreeMap::new(),
            main_toolbar: None,
            background_image: BackgroundImageSettings::default(),
            presentation_assistant: PresentationAssistantSettings::default(),
        }
    }
}

/// Imported editor colour scheme on top of a built-in base.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CustomColorScheme {
    pub name: String,
    pub parent: String,
    pub attributes: BTreeMap<String, TextAttributesOverride>,
}

/// The built-in themes that were removed (#2981; the One Dark Pro plugin
/// maintains their look) and the built-in that stands in for each: read by
/// [`theme_id`], and the removal notice looks for them in settings files.
pub const REMOVED_THEMES: [(&str, &str); 2] = [("one-light", "light"), ("one-dark", "dark")];

/// A theme id, with the built-in themes that were removed read as the Islands theme of their kind.
fn theme_id<'de, D>(d: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let id = String::deserialize(d)?;
    Ok(match REMOVED_THEMES.iter().find(|(removed, _)| *removed == id.as_str()) {
        Some((_, stand_in)) => (*stand_in).to_owned(),
        None => id,
    })
}
