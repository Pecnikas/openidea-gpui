//! The image diff (`ImageDiff.tsx`): a changed PNG, JPEG, GIF, WebP, BMP or SVG shows as the two pictures, side by
//! side, as a swipe between them, or as an onion skin of the new one over the old. An added or deleted image has
//! one side only.

use crate::theme::{self, metrics};
use base64::Engine as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::Path;
use std::sync::Arc;

/// The largest box the pictures are shown in; smaller pictures keep their size.
const MAX_W: f32 = 640.;
const MAX_H: f32 = 420.;
/// A picture whose size cannot be read from its header (SVG) is shown in a box of this size.
const FALLBACK: (u32, u32) = (256, 256);

pub fn is_image(path: &Path) -> bool {
    ide_vfs::image_mime(path).is_some()
}

/// The bytes of a `data:` URL and the format its type names.
pub fn decode_data_url(url: &str) -> Option<(ImageFormat, Vec<u8>)> {
    let (head, body) = url.strip_prefix("data:")?.split_once(',')?;
    let mime = head.strip_suffix(";base64")?;
    let format = ImageFormat::from_mime_type(mime)?;
    Some((format, base64::engine::general_purpose::STANDARD.decode(body).ok()?))
}

/// One side of the diff: the picture, its size in pixels and in bytes.
#[derive(Clone)]
pub struct Picture {
    pub image: Arc<Image>,
    pub size: (u32, u32),
    pub bytes: usize,
}

impl Picture {
    pub fn new(format: ImageFormat, bytes: Vec<u8>) -> Self {
        let size = imagesize::blob_size(&bytes)
            .ok()
            .map(|s| (s.width as u32, s.height as u32))
            .filter(|(w, h)| *w > 0 && *h > 0)
            .unwrap_or(FALLBACK);
        let len = bytes.len();
        Self { image: Arc::new(Image::from_bytes(format, bytes)), size, bytes: len }
    }

    fn label(&self) -> String {
        let kb = self.bytes as f64 / 1024.;
        let amount = if kb < 1. { format!("{} B", self.bytes) } else { format!("{kb:.1} KB") };
        format!("{} \u{d7} {} px \u{b7} {amount}", self.size.0, self.size.1)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ImageMode {
    SideBySide,
    Swipe,
    Onion,
}

pub struct ImageDiff {
    pub old: Option<Picture>,
    pub new: Option<Picture>,
    labels: (String, String),
    mode: ImageMode,
    /// The swipe line, or the opacity of the new picture, from 0 to 1.
    split: f32,
    slider: Entity<SliderState>,
    _slider: Subscription,
}

impl ImageDiff {
    pub fn new(old: Option<Picture>, new: Option<Picture>, labels: (String, String), cx: &mut Context<Self>) -> Self {
        let slider = cx.new(|_| SliderState::new().min(0.).max(100.).step(1.).default_value(50.));
        let sub = cx.subscribe(&slider, |this, _, e: &SliderEvent, cx| {
            let (SliderEvent::Change(v) | SliderEvent::Release(v)) = e;
            this.split = v.start() / 100.;
            cx.notify();
        });
        Self { old, new, labels, mode: ImageMode::SideBySide, split: 0.5, slider, _slider: sub }
    }

    pub fn mode(&self) -> ImageMode {
        self.mode
    }

    pub fn split(&self) -> f32 {
        self.split
    }

    /// Whether both sides have a picture: swipe and onion skin need two.
    pub fn both(&self) -> bool {
        self.old.is_some() && self.new.is_some()
    }

    pub fn set_mode(&mut self, mode: ImageMode, cx: &mut Context<Self>) {
        if mode == ImageMode::SideBySide || self.both() {
            self.mode = mode;
            cx.notify();
        }
    }

    pub fn set_split(&mut self, split: f32, window: &mut Window, cx: &mut Context<Self>) {
        self.split = split.clamp(0., 1.);
        let value = self.split * 100.;
        self.slider.update(cx, |s, cx| s.set_value(value, window, cx));
        cx.notify();
    }

    /// The size both pictures are shown at: the larger one fitted into the box, never enlarged.
    pub fn frame(&self) -> (f32, f32) {
        let sizes = [&self.old, &self.new].into_iter().flatten().map(|p| p.size);
        let (w, h) = sizes.fold((1u32, 1u32), |(w, h), (pw, ph)| (w.max(pw), h.max(ph)));
        let scale = (MAX_W / w as f32).min(MAX_H / h as f32).min(1.);
        (w as f32 * scale, h as f32 * scale)
    }

    fn picture(pic: &Picture, id: &'static str) -> Stateful<Img> {
        img(pic.image.clone()).id(id).size_full().object_fit(ObjectFit::Contain)
    }

    fn framed(&self, p: theme::Palette) -> Div {
        let (w, h) = self.frame();
        div().relative().flex_none().w(px(w)).h(px(h)).bg(p.island).border_1().border_color(p.border)
    }

    fn side(&self, pic: Option<&Picture>, label: &str, missing: &str, id: &'static str, p: theme::Palette) -> Div {
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .child(div().text_color(p.fg_secondary).child(label.to_owned()))
            .child(match pic {
                Some(pic) => self
                    .framed(p)
                    .debug_selector(move || id.to_owned())
                    .child(Self::picture(pic, id))
                    .into_any_element(),
                None => div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(self.frame().0))
                    .h(px(self.frame().1))
                    .border_1()
                    .border_dashed()
                    .border_color(p.border)
                    .text_color(p.fg_muted)
                    .debug_selector(move || format!("{id}-missing"))
                    .child(missing.to_owned())
                    .into_any_element(),
            })
            .children(pic.map(|pic| div().text_color(p.fg_muted).child(pic.label())))
    }

    fn mode_button(&self, id: &'static str, label: &'static str, mode: ImageMode, cx: &mut Context<Self>) -> Div {
        let disabled = mode != ImageMode::SideBySide && !self.both();
        div().debug_selector(move || id.to_owned()).child(
            Button::new(id)
                .ghost()
                .small()
                .label(label)
                .selected(self.mode == mode)
                .disabled(disabled)
                .on_click(cx.listener(move |this, _, _, cx| this.set_mode(mode, cx))),
        )
    }
}

impl Render for ImageDiff {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let (w, h) = self.frame();
        let mode = if self.both() { self.mode } else { ImageMode::SideBySide };
        let body = match (mode, &self.old, &self.new) {
            (ImageMode::Swipe, Some(old), Some(new)) => {
                let cut = w * self.split;
                self.framed(p)
                    .debug_selector(|| "image-swipe".to_owned())
                    .child(Self::picture(old, "image-swipe-old"))
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left(px(cut))
                            .w(px(w - cut))
                            .h_full()
                            .overflow_hidden()
                            .debug_selector(|| "image-swipe-new".to_owned())
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .left(px(-cut))
                                    .w(px(w))
                                    .h(px(h))
                                    .child(Self::picture(new, "image-swipe-new-picture")),
                            ),
                    )
                    .child(div().absolute().top_0().left(px(cut)).w(px(1.)).h_full().bg(p.accent))
                    .into_any_element()
            }
            (ImageMode::Onion, Some(old), Some(new)) => self
                .framed(p)
                .debug_selector(|| "image-onion".to_owned())
                .child(Self::picture(old, "image-onion-old"))
                .child(div().absolute().inset_0().opacity(self.split).child(Self::picture(new, "image-onion-new")))
                .into_any_element(),
            _ => div()
                .w_full()
                .flex()
                .flex_row()
                .gap_4()
                .child(self.side(self.old.as_ref(), &self.labels.0, "No image (added)", "image-old", p))
                .child(self.side(self.new.as_ref(), &self.labels.1, "No image (deleted)", "image-new", p))
                .into_any_element(),
        };
        let overlaid = matches!(mode, ImageMode::Swipe | ImageMode::Onion);
        let legend = overlaid.then(|| {
            let (left, right) = (&self.labels.0, &self.labels.1);
            let text = if mode == ImageMode::Swipe {
                format!("{left} on the left of the line, {right} on the right")
            } else {
                format!("{right} over {left}")
            };
            div().text_color(p.fg_muted).child(text)
        });
        div()
            .id("image-diff")
            .size_full()
            .overflow_y_scroll()
            .p_3()
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .text_size(metrics::fs_ui())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(self.mode_button("image-mode-side", "Side by Side", ImageMode::SideBySide, cx))
                    .child(self.mode_button("image-mode-swipe", "Swipe", ImageMode::Swipe, cx))
                    .child(self.mode_button("image-mode-onion", "Onion Skin", ImageMode::Onion, cx))
                    .when(overlaid, |d| {
                        d.child(div().w(px(160.)).ml_2().debug_selector(|| "image-slider".to_owned()).child(
                            Slider::new(&self.slider).accessibility_label(if mode == ImageMode::Swipe {
                                "Swipe position"
                            } else {
                                "Opacity of the new image"
                            }),
                        ))
                    }),
            )
            .child(body)
            .children(legend)
    }
}

#[cfg(test)]
mod tests {
    use super::decode_data_url;
    use gpui_kit::ImageFormat;

    #[test]
    fn a_data_url_gives_its_format_and_bytes() {
        let (format, bytes) = decode_data_url("data:image/png;base64,AAEC").unwrap();
        assert_eq!(format, ImageFormat::Png);
        assert_eq!(bytes, [0, 1, 2]);
        assert!(decode_data_url("data:text/plain;base64,AAEC").is_none());
        assert!(decode_data_url("image/png;base64,AAEC").is_none());
    }
}
