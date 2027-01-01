use crate::shell::workspace::Workspace;
use gpui_kit::{Context, Task, Window, WindowVisibility};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// A window that is inactive or hidden and has drawn nothing for this long gives its spare buffers back.
const QUIET: Duration = Duration::from_secs(2);
const BLINK: Duration = Duration::from_millis(500);

/// The graphics switches, read from the environment once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub drawables: usize,
    pub trim: bool,
    /// How long the caret blinks after the last input; `None` blinks for ever.
    pub caret_idle: Option<Duration>,
}

impl Default for Config {
    fn default() -> Self {
        Self { drawables: 2, trim: true, caret_idle: Some(Duration::from_secs(10)) }
    }
}

impl Config {
    pub fn parse(get: impl Fn(&str) -> Option<String>) -> Self {
        let mut config = Self::default();
        if get("OPENIDEA_GPUI_DRAWABLES").as_deref() == Some("3") {
            config.drawables = 3;
        }
        if get("OPENIDEA_GPUI_TRIM").as_deref() == Some("0") {
            config.trim = false;
        }
        if let Some(secs) = get("OPENIDEA_GPUI_CARET_IDLE").and_then(|v| v.trim().parse::<f64>().ok())
            && secs.is_finite()
            && secs >= 0.0
        {
            config.caret_idle = (secs > 0.0).then(|| Duration::from_secs_f64(secs));
        }
        config
    }
}

pub fn config() -> Config {
    static CONFIG: OnceLock<Config> = OnceLock::new();
    *CONFIG.get_or_init(|| Config::parse(|name| std::env::var(name).ok()))
}

/// The kit's caret policy for `config`.
pub fn caret_policy(config: Config) -> gpui_kit::component::input::CursorBlink {
    let blink = gpui_kit::component::input::CursorBlink::blinking(BLINK);
    match config.caret_idle {
        Some(idle) => blink.with_idle_timeout(idle),
        None => blink,
    }
}

#[cfg(target_os = "macos")]
mod layer {
    use gpui_kit::Window;
    use objc2::rc::Retained;
    use objc2_app_kit::NSView;
    use objc2_quartz_core::CAMetalLayer;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    /// The window's Metal layer; `None` on the test platform or when the view's layer is of another kind.
    pub fn of(window: &Window) -> Option<Retained<CAMetalLayer>> {
        let RawWindowHandle::AppKit(handle) = HasWindowHandle::window_handle(window).ok()?.as_raw() else {
            return None;
        };
        // SAFETY: the handle comes from a live window and is used on the main thread, inside the turn that has `window`.
        let view: &NSView = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
        view.layer()?.downcast::<CAMetalLayer>().ok()
    }

    pub fn set_drawables(window: &Window, count: usize) {
        if let Some(layer) = of(window) {
            layer.setMaximumDrawableCount(count);
        }
    }

    pub fn trim(window: &Window) {
        if let Some(layer) = of(window) {
            shrink(&layer);
        }
    }

    // A changed drawableSize frees every buffer but the one on screen; the next frame allocates again (about 1 ms).
    pub fn shrink(layer: &CAMetalLayer) {
        let size = layer.drawableSize();
        let mut tiny = size;
        tiny.width = 1.0;
        tiny.height = 1.0;
        layer.setDrawableSize(tiny);
        layer.setDrawableSize(size);
    }
}

#[cfg(target_os = "macos")]
pub use layer::{of as layer, shrink};

/// Two drawables are enough for a window that is drawn on demand.
pub fn set_drawables(window: &Window) {
    #[cfg(target_os = "macos")]
    layer::set_drawables(window, config().drawables);
    #[cfg(not(target_os = "macos"))]
    let _ = window;
}

fn trim(window: &Window) {
    #[cfg(target_os = "macos")]
    layer::trim(window);
    #[cfg(not(target_os = "macos"))]
    let _ = window;
}

/// Tracks when a window last drew while nobody looks at it, and trims it once it has been quiet.
pub struct Quiet {
    pub enabled: bool,
    pub trims: usize,
    pub frames: usize,
    last: Instant,
    pending: bool,
    task: Option<Task<()>>,
}

impl Default for Quiet {
    fn default() -> Self {
        Self { enabled: config().trim, trims: 0, frames: 0, last: Instant::now(), pending: false, task: None }
    }
}

impl Quiet {
    fn idle(window: &Window) -> bool {
        !window.is_window_active() || !window.is_visible()
    }

    /// Called from the root view's render, which runs for every frame in which a child view is dirty.
    pub fn drawn(&mut self, window: &Window, cx: &mut Context<Workspace>) {
        self.frames += 1;
        if Self::idle(window) {
            self.arm(window, cx);
        }
    }

    pub fn activation(&mut self, window: &Window, cx: &mut Context<Workspace>) {
        if Self::idle(window) {
            self.arm(window, cx);
        }
    }

    pub fn visibility(&mut self, visibility: WindowVisibility, window: &Window, cx: &mut Context<Workspace>) {
        if visibility == WindowVisibility::Hidden {
            self.arm(window, cx);
        }
    }

    fn arm(&mut self, window: &Window, cx: &mut Context<Workspace>) {
        if !self.enabled {
            return;
        }
        self.last = cx.background_executor().now();
        if self.pending {
            return;
        }
        self.pending = true;
        self.task = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                let executor = cx.background_executor().clone();
                let Ok(left) = this.update(cx, |this, _| {
                    (QUIET).saturating_sub(executor.now().saturating_duration_since(this.gfx.last))
                }) else {
                    return;
                };
                if !left.is_zero() {
                    executor.timer(left).await;
                    continue;
                }
                let _ = this.update_in(cx, |this, window, _| {
                    let quiet = &mut this.gfx;
                    quiet.pending = false;
                    if Self::idle(window) {
                        quiet.trims += 1;
                        trim(window);
                    }
                });
                return;
            }
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_is_parsed() {
        let get = |pairs: &'static [(&str, &str)]| {
            Config::parse(move |name| pairs.iter().find(|(k, _)| *k == name).map(|(_, v)| v.to_string()))
        };
        assert_eq!(get(&[]), Config::default());
        assert_eq!(get(&[("OPENIDEA_GPUI_DRAWABLES", "3")]).drawables, 3);
        assert_eq!(get(&[("OPENIDEA_GPUI_DRAWABLES", "4")]).drawables, 2);
        assert_eq!(get(&[("OPENIDEA_GPUI_DRAWABLES", "1")]).drawables, 2);
        assert!(!get(&[("OPENIDEA_GPUI_TRIM", "0")]).trim);
        assert!(get(&[("OPENIDEA_GPUI_TRIM", "1")]).trim);
        assert_eq!(get(&[("OPENIDEA_GPUI_CARET_IDLE", "0")]).caret_idle, None);
        assert_eq!(get(&[("OPENIDEA_GPUI_CARET_IDLE", "3")]).caret_idle, Some(Duration::from_secs(3)));
        assert_eq!(get(&[("OPENIDEA_GPUI_CARET_IDLE", "x")]).caret_idle, Config::default().caret_idle);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn trim_leaves_the_drawable_size() {
        use objc2_quartz_core::CAMetalLayer;
        let layer = CAMetalLayer::new();
        let mut size = layer.drawableSize();
        size.width = 640.0;
        size.height = 480.0;
        layer.setDrawableSize(size);
        shrink(&layer);
        let after = layer.drawableSize();
        assert_eq!((after.width, after.height), (640.0, 480.0));
    }
}
