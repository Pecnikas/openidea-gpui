//! Pictures attached to a message: large ones, and formats agents can't read, are converted.

use crate::ai::agent::AgentPanel;
use base64::Engine as _;
use gpui_kit::*;
use ide_agent::AgentImage;
use ide_host::ops;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageFormat, ImageReader, RgbImage};
use std::io::Cursor;
use std::path::{Path, PathBuf};

/// The largest picture agents take, in bytes and along its longer side.
const MAX_BYTES: usize = 5 * 1024 * 1024;
const MAX_SIDE: u32 = 2048;
/// Decoding a bigger one would take too much memory.
const MAX_PIXELS: u64 = 100_000_000;

/// File types attached as pictures rather than as file references; agents read the first five.
const TYPES: &[(&str, &str)] = &[
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
    ("bmp", "image/bmp"),
    ("tif", "image/tiff"),
    ("tiff", "image/tiff"),
];

/// The type of the picture at `path`; `None` for other files.
fn type_of(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    TYPES.iter().find(|(e, _)| *e == ext).map(|(_, mime)| *mime)
}

fn native(mime: &str) -> bool {
    matches!(mime, "image/png" | "image/jpeg" | "image/gif" | "image/webp")
}

fn size_of(bytes: &[u8]) -> Option<(u32, u32)> {
    ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?.into_dimensions().ok()
}

/// Whether the picture can be sent as it is.
fn fits(mime: &str, bytes: &[u8]) -> bool {
    native(mime)
        && bytes.len() <= MAX_BYTES
        // A small GIF keeps its animation, whatever its size on screen.
        && (mime == "image/gif" || size_of(bytes).is_none_or(|(w, h)| w.max(h) <= MAX_SIDE))
}

/// The picture on white, for a format without transparency.
fn opaque(image: &DynamicImage) -> RgbImage {
    let rgba = image.to_rgba8();
    RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        let over = |c: u8| ((c as u32 * a as u32 + 255 * (255 - a as u32)) / 255) as u8;
        image::Rgb([over(r), over(g), over(b)])
    })
}

/// The picture in a format and size agents take; `None` when it can't be read or stays too large.
fn converted(bytes: &[u8]) -> Option<(&'static str, Vec<u8>)> {
    let (w, h) = size_of(bytes)?;
    if w as u64 * h as u64 > MAX_PIXELS {
        return None;
    }
    let mut image = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?.decode().ok()?;
    if w.max(h) > MAX_SIDE {
        image = image.resize(MAX_SIDE, MAX_SIDE, FilterType::Triangle);
    }
    for _ in 0..4 {
        let mut png = Vec::new();
        image.write_to(&mut Cursor::new(&mut png), ImageFormat::Png).ok()?;
        if png.len() <= MAX_BYTES {
            return Some(("image/png", png));
        }
        let plain = opaque(&image);
        for quality in [88, 75, 60] {
            let mut jpeg = Vec::new();
            JpegEncoder::new_with_quality(&mut jpeg, quality).encode_image(&plain).ok()?;
            if jpeg.len() <= MAX_BYTES {
                return Some(("image/jpeg", jpeg));
            }
        }
        image = image.resize(image.width() * 3 / 4, image.height() * 3 / 4, FilterType::Triangle);
    }
    None
}

fn attachment(mime: &str, bytes: &[u8], name: Option<String>) -> AgentImage {
    AgentImage {
        mime_type: mime.into(),
        data: base64::engine::general_purpose::STANDARD.encode(bytes),
        name,
        inline_number: None,
    }
}

impl AgentPanel {
    /// Attaches files of the project's machine to the next message: pictures as pictures, anything else as a reference.
    pub fn attach_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        for path in paths {
            match type_of(&path) {
                Some(mime) if self.backend.is_remote() => self.attach_picture_there(mime, path, cx),
                Some(mime) => self.attach_picture_here(mime, &path, cx),
                None if !self.files.contains(&path) => self.files.push(path),
                None => {}
            }
        }
        cx.notify();
    }

    /// [`attach_paths`](Self::attach_paths) for files of this computer, dropped or pasted from other applications. The
    /// agent of a project on another machine can't follow a reference to one; a picture goes along with the message.
    pub fn attach_files_here(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if !self.backend.is_remote() {
            return self.attach_paths(paths, cx);
        }
        for path in paths {
            match type_of(&path) {
                Some(mime) => self.attach_picture_here(mime, &path, cx),
                None => self.refuse_files_here(cx),
            }
        }
    }

    /// Says why a project on another machine takes no reference to a file of this one.
    pub(super) fn refuse_files_here(&mut self, cx: &mut Context<Self>) {
        let why = "The agent runs on the project's machine and cannot read files of this computer.";
        self.error = Some(crate::app::locale::text(why).to_string());
        cx.notify();
    }

    fn attach_picture_here(&mut self, mime: &str, path: &Path, cx: &mut Context<Self>) {
        match std::fs::read(path) {
            Ok(bytes) => self.attach_picture(mime.into(), bytes, name_of(path), cx),
            Err(e) => self.error = Some(unreadable(path, &e)),
        }
        cx.notify();
    }

    fn attach_picture_there(&mut self, mime: &str, path: PathBuf, cx: &mut Context<Self>) {
        let (read, name) = (path.clone(), name_of(&path));
        let image = self.backend.call(cx, move |host, _| async move { ops::bytes::fs_read_image(&host, read).await });
        let bytes = async move {
            let url = image.await.map_err(|e| unreadable(&path, &e.message))?;
            let picture = crate::vcs::difftab::decode_data_url(&url);
            picture.map(|(_, bytes)| bytes).ok_or_else(|| unreadable(&path, &"not a picture"))
        };
        self.prepare_picture(mime.into(), bytes, name, cx);
    }

    /// Attaches a picture, converted in the background when agents can't take it as it is.
    pub(super) fn attach_picture(
        &mut self,
        mime: String,
        bytes: Vec<u8>,
        name: Option<String>,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        if fits(&mime, &bytes) {
            self.images.push(attachment(&mime, &bytes, name));
            return;
        }
        self.prepare_picture(mime, std::future::ready(Ok(bytes)), name, cx);
    }

    /// Attaches the picture once `bytes` are there, to the message it was meant for. An error of `bytes` is shown.
    fn prepare_picture(
        &mut self,
        mime: String,
        bytes: impl Future<Output = Result<Vec<u8>, String>> + 'static,
        name: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.preparing += 1;
        let task = self.selected.clone();
        cx.spawn(async move |this, cx| {
            let done = match bytes.await {
                Ok(bytes) => {
                    let name = name.clone();
                    let work = cx.background_spawn(async move {
                        match fits(&mime, &bytes) {
                            true => Some(attachment(&mime, &bytes, name)),
                            false => converted(&bytes).map(|(mime, bytes)| attachment(mime, &bytes, name)),
                        }
                    });
                    Ok(work.await)
                }
                Err(why) => Err(why),
            };
            this.update(cx, |this, cx| {
                this.preparing -= 1;
                match done {
                    Ok(Some(image)) if this.selected == task => this.images.push(image),
                    Ok(Some(image)) => this.composers.entry(task).or_default().images.push(image),
                    Ok(None) => {
                        let name = name.unwrap_or_else(|| "image".into());
                        this.error = Some(
                            crate::app::locale::message(
                                "{name} can't be attached: it is too large or damaged",
                                "name",
                                &name,
                            )
                            .to_string(),
                        );
                    }
                    Err(why) => this.error = Some(why),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

fn name_of(path: &Path) -> Option<String> {
    path.file_name().map(|n| n.to_string_lossy().into_owned())
}

fn unreadable(path: &Path, why: &dyn std::fmt::Display) -> String {
    format!("Could not read {}: {why}", path.display())
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn encoded(w: u32, h: u32, format: ImageFormat) -> Vec<u8> {
        let mut out = Vec::new();
        DynamicImage::new_rgba8(w, h).write_to(&mut Cursor::new(&mut out), format).unwrap();
        out
    }

    #[test]
    fn pictures_are_told_by_extension() {
        assert_eq!(type_of(Path::new("shot.PNG")), Some("image/png"));
        assert_eq!(type_of(Path::new("main.rs")), None);
        assert_eq!(attachment("image/png", &[1, 2, 3], None).data, "AQID");
    }

    #[test]
    fn a_picture_agents_take_is_sent_as_it_is() {
        assert!(fits("image/png", &encoded(40, 30, ImageFormat::Png)));
        assert!(fits("image/png", &[1, 2, 3]), "what can't be measured is left to the agent");
        assert!(!fits("image/png", &encoded(3000, 10, ImageFormat::Png)));
        assert!(!fits("image/bmp", &encoded(40, 30, ImageFormat::Bmp)));
        assert!(!fits("image/png", &vec![0; MAX_BYTES + 1]));
    }

    #[test]
    fn a_large_or_foreign_picture_is_converted() {
        let (mime, small) = converted(&encoded(4096, 1024, ImageFormat::Png)).unwrap();
        assert_eq!((mime, size_of(&small)), ("image/png", Some((2048, 512))));
        let (mime, same) = converted(&encoded(40, 30, ImageFormat::Bmp)).unwrap();
        assert_eq!((mime, size_of(&same)), ("image/png", Some((40, 30))));
        assert!(converted(b"not a picture").is_none());

        // Noise doesn't compress as PNG.
        let mut seed = 1u32;
        let noise = RgbImage::from_fn(2000, 2000, |_, _| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            image::Rgb([(seed >> 24) as u8, (seed >> 16) as u8, (seed >> 8) as u8])
        });
        let mut png = Vec::new();
        noise.write_to(&mut Cursor::new(&mut png), ImageFormat::Png).unwrap();
        assert!(png.len() > MAX_BYTES);
        let (mime, jpeg) = converted(&png).unwrap();
        assert!(mime == "image/jpeg" && jpeg.len() <= MAX_BYTES);
    }
}
