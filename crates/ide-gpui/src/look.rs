//! Appearance extras of the window: the background image (Appearance › Background Image), the project colour
//! in the title bar (`appearance.projectColorsInToolbar`) and the splash screen shown while the app starts.

use crate::theme::{self, Palette, Setting};
use crate::workspace::Workspace;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::settings::BackgroundImageSettings;
use std::path::PathBuf;

/// The layer over the workbench that shows the background image, or `None` when none is set. It takes no
/// mouse events, and popups and dialogs paint above it (`--z-background-image` of the web).
pub fn background(setting: &Setting) -> Option<Div> {
    let bg = &setting.background;
    if bg.path.is_empty() || bg.opacity == 0 {
        return None;
    }
    let fit = match bg.fill.as_str() {
        "plain" | "tile" => ObjectFit::None,
        _ => ObjectFit::Cover,
    };
    let cover = matches!(fit, ObjectFit::Cover);
    let image = img(PathBuf::from(&bg.path)).object_fit(fit).opacity(f32::from(bg.opacity.min(100)) / 100.);
    let (h, v) = anchor(&bg.anchor);
    let layer = div().absolute().top_0().left_0().size_full().flex().overflow_hidden();
    let layer = match h {
        -1 => layer.justify_start(),
        1 => layer.justify_end(),
        _ => layer.justify_center(),
    };
    let layer = match v {
        -1 => layer.items_start(),
        1 => layer.items_end(),
        _ => layer.items_center(),
    };
    Some(layer.debug_selector(|| "background-image".into()).child(image.when(cover, |i| i.size_full())))
}

/// Horizontal and vertical place of an anchor (`top-left` → (-1, -1), `center` → (0, 0)).
pub fn anchor(name: &str) -> (i8, i8) {
    let h = if name.ends_with("left") {
        -1
    } else if name.ends_with("right") {
        1
    } else {
        0
    };
    let v = if name.starts_with("top") {
        -1
    } else if name.starts_with("bottom") {
        1
    } else {
        0
    };
    (h, v)
}

/// The colour of a project (its avatar's first colour).
pub fn project_color(name: &str) -> Hsla {
    crate::titlebar::project_colors(name).0
}

/// The title bar's background: the frame grey with the project colour washing in from the left, as the web's
/// project gradient (`Workbench.module.css` `.framed`); plain grey when the option is off or there is no project.
pub fn title_background(setting: &Setting, project: Option<&str>, p: &Palette) -> Background {
    match project.filter(|_| setting.project_colors) {
        Some(name) => {
            let strength = f32::from(setting.project_color_strength) / 100.;
            let tint = mix(p.frame, project_color(name), strength);
            linear_gradient(90., linear_color_stop(tint, 0.), linear_color_stop(p.frame, 0.5))
        }
        None => p.frame.into(),
    }
}

fn mix(base: Hsla, with: Hsla, by: f32) -> Hsla {
    let (a, b) = (Rgba::from(base), Rgba::from(with));
    Rgba { r: a.r + (b.r - a.r) * by, g: a.g + (b.g - a.g) * by, b: a.b + (b.b - a.b) * by, a: 1. }.into()
}

impl Workspace {
    /// Gear › Background Image › Set: asks for an image and stores `appearance.backgroundImage.path`.
    pub fn choose_background_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Set Background Image".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            this.update_in(cx, |w, window, cx| w.set_background_image(Some(path), window, cx)).ok();
        })
        .detach();
    }

    /// Sets (`Some`) or removes the background image in every window and stores it.
    pub fn set_background_image(&mut self, path: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let mut setting = cx.global::<Setting>().clone();
        setting.background = BackgroundImageSettings {
            path: path.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
            ..setting.background
        };
        // Only the path: other keys of the table (some from a newer build) stay as they are.
        let json = serde_json::Value::String(setting.background.path.clone()).to_string();
        theme::set_setting(setting, window.appearance() == WindowAppearance::Dark, cx);
        self.backend()
            .call(cx, move |host, w| async move {
                use ide_workspace::SettingsScope::Global;
                ide_host::ops::project::settings_set(&host, &w, Global, "appearance.backgroundImage.path".into(), json)
                    .map(drop)
            })
            .detach();
        cx.refresh_windows();
    }
}

/// The splash screen: shown while the app starts, closed once the first project window has painted.
pub struct Splash;

impl Render for Splash {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .bg(p.island)
            .border_1()
            .border_color(p.border_strong)
            .rounded(metrics_radius())
            .text_color(p.fg_strong)
            .child(crate::titlebar::avatar("OpenIDEA", px(56.), cx).text_size(px(22.)))
            .child(div().text_size(px(22.)).font_weight(FontWeight::SEMIBOLD).child("OpenIDEA GPUI"))
            .child(
                div()
                    .text_size(theme::metrics::fs_small())
                    .text_color(p.fg_muted)
                    .child(format!("Version {}", env!("CARGO_PKG_VERSION"))),
            )
    }
}

fn metrics_radius() -> Pixels {
    theme::metrics::DIALOG_RADIUS
}

struct SplashWindow(Option<AnyWindowHandle>);

impl Global for SplashWindow {}

/// Opens the splash screen in the middle of the main display.
pub fn show_splash(cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(420.), px(240.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        focus: false,
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    let handle = open_window(options, cx, |_, cx| cx.new(|_| Splash)).ok().map(|(h, _)| h);
    cx.set_global(SplashWindow(handle));
}

/// Whether the splash screen is open.
pub fn splash_open(cx: &App) -> bool {
    cx.try_global::<SplashWindow>().is_some_and(|s| s.0.is_some())
}

/// A project window painted: the splash screen closes.
pub fn close_splash(window: &mut Window, cx: &mut App) {
    if !splash_open(cx) {
        return;
    }
    let Some(handle) = cx.global_mut::<SplashWindow>().0.take() else { return };
    window.defer(cx, move |_, cx| {
        handle.update(cx, |_, window, _| window.remove_window()).ok();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn anchors_place_the_image() {
        assert_eq!(anchor("center"), (0, 0));
        assert_eq!(anchor("top-left"), (-1, -1));
        assert_eq!(anchor("bottom-right"), (1, 1));
        assert_eq!(anchor("top"), (0, -1));
        assert_eq!(anchor("left"), (-1, 0));
    }

    #[test]
    fn the_project_colour_tints_the_title_bar_only_when_on() {
        let p = Palette::of(false);
        let mut s = Setting::default();
        assert!(s.project_colors, "on by default, as the web");
        let plain: Background = p.frame.into();
        assert_ne!(title_background(&s, Some("demo"), &p), plain);
        assert_eq!(title_background(&s, None, &p), plain);
        s.project_colors = false;
        assert_eq!(title_background(&s, Some("demo"), &p), plain);
    }

    #[test]
    fn no_image_or_no_opacity_shows_no_layer() {
        let mut s = Setting::default();
        assert!(background(&s).is_none());
        s.background.path = "/tmp/a.png".into();
        assert!(background(&s).is_some());
        s.background.opacity = 0;
        assert!(background(&s).is_none());
    }
}
