//! Drawing the grid of a terminal.

use super::*;

impl Render for TermView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.release_pictures(Some(window), cx);
        let theme = cx.theme();
        let view = cx.entity();
        let (font, size) = self.prefs.font(theme);
        let font_id = window.text_system().resolve_font(&Font { family: font, ..Font::default() });
        let width = window.text_system().advance(font_id, size, 'm').map_or(size * 0.6, |s| s.width);
        let cell = Size2 { w: width, h: (size * 1.3 * self.prefs.line_height).round() };
        let focused = self.focus.is_focused(window);
        if !focused && self.completion.is_open() {
            self.completion.close();
        }
        let completions = self.completion_popup(window, cx);
        div()
            .id("terminal")
            .relative()
            .key_context(if completions.is_some() { "Terminal TerminalCompletion" } else { "Terminal" })
            .track_focus(&self.focus)
            .size_full()
            .overflow_hidden()
            .bg(crate::ui::theme::code_background(cx))
            .on_key_down(cx.listener(|this, event, _, cx| this.on_key(event, cx)))
            .on_action(cx.listener(|this, _: &Tab, _, cx| this.write("\t".into(), cx)))
            .on_action(cx.listener(|this, _: &BackTab, _, cx| this.write("\x1b[Z".into(), cx)))
            .on_action(cx.listener(|this, _: &Interrupt, _, cx| this.write("\x03".into(), cx)))
            .on_action(cx.listener(|this, _: &CompletionUp, _, cx| this.step_completion(false, cx)))
            .on_action(cx.listener(|this, _: &CompletionDown, _, cx| this.step_completion(true, cx)))
            .on_action(cx.listener(|this, _: &CompletionEnter, _, cx| this.accept_completion(None, "\r", cx)))
            .on_action(cx.listener(|this, _: &CompletionTab, _, cx| this.accept_completion(None, "\t", cx)))
            .on_action(cx.listener(|this, _: &CompletionCancel, _, cx| this.close_completions(cx)))
            .on_action(cx.listener(|this, _: &CompleteCommand, _, cx| {
                // Without a prompt the key is the program's.
                if !this.show_completions(cx) {
                    this.write("\0".into(), cx);
                }
            }))
            .on_action(cx.listener(|this, _: &input::ShowCompletions, _, cx| {
                this.show_completions(cx);
            }))
            .on_action(cx.listener(|this, _: &input::Copy, _, cx| this.copy(cx)))
            .on_action(cx.listener(|this, _: &input::Paste, _, cx| this.paste(cx)))
            .on_action(cx.listener(|_, _: &crate::edit::actions::PasteFromHistory, window, cx| {
                let view = cx.weak_entity();
                let paste = move |text: String, _: &mut Window, cx: &mut App| {
                    view.update(cx, |v, cx| v.paste_text(&text, cx)).ok();
                };
                crate::terminal::pastehistory::choose(paste, window, cx);
            }))
            .on_mouse_down_out(cx.listener(|this, _, _, _| this.selecting = false))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e, window, cx| {
                    window.focus(&this.focus, cx);
                    this.on_mouse_down(e, cx)
                }),
            )
            .on_mouse_down(MouseButton::Right, cx.listener(|this, e, _, cx| this.on_mouse_down(e, cx)))
            .on_mouse_move(cx.listener(|this, e, _, cx| this.on_mouse_move(e, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, e, _, cx| this.on_mouse_up(e, cx)))
            .on_scroll(cx.listener(|this, e, _, cx| this.on_wheel(e, cx)))
            .when_some(self.hover.as_ref().and_then(|h| h.3.clone()), |d, tip| {
                d.tooltip(crate::ui::theme::tooltip(tip))
            })
            .child(
                canvas(
                    {
                        let view = view.clone();
                        move |bounds, _, cx| {
                            let cols = ((bounds.size.width / cell.w) as u16).max(2);
                            let rows = ((bounds.size.height / cell.h) as u16).max(1);
                            view.update(cx, |this, cx| this.set_grid(cols, rows, cell, bounds, cx));
                        }
                    },
                    move |bounds, _, window, cx| view.update(cx, |this, cx| this.paint(bounds, focused, window, cx)),
                )
                .size_full(),
            )
            .children(completions)
            .children(self.pictures.iter().filter_map(|p| {
                let row = p.row + self.display_offset() as i32;
                if row + p.rows as i32 <= 0 || row >= self.size().1 as i32 {
                    return None;
                }
                let image = p.image.borrow().clone()?;
                Some(
                    img(image)
                        .absolute()
                        .left(cell.w * (p.col as f32 - self.hscroll as f32))
                        .top(cell.h * row as f32)
                        .w(cell.w * p.cols as f32)
                        .h(cell.h * p.rows as f32)
                        .object_fit(ObjectFit::Contain),
                )
            }))
    }
}

impl TermView {
    fn paint(&self, bounds: Bounds<Pixels>, focused: bool, window: &mut Window, cx: &mut Context<Self>) {
        window.handle_input(&self.focus, ElementInputHandler::new(bounds, cx.entity()), cx);
        let theme = cx.theme();
        let (family, size) = self.prefs.font(theme);
        let (background, foreground) = (crate::ui::theme::code_background(cx), theme.foreground);
        let selection_bg = theme.selection;
        let content = self.term.renderable_content();
        let offset = content.display_offset as i32;
        let cursor = (content.cursor.shape != CursorShape::Hidden).then_some(content.cursor.point);
        let block = content.cursor.shape == CursorShape::Block && self.prefs.cursor == CursorShape::Block;
        let (cw, ch) = (self.cell.w, self.cell.h);
        let origin = |row: i32, col: usize| bounds.origin + point(cw * col as f32, ch * row as f32);

        let (columns, hit) = (self.term.columns(), self.found_cells());
        let looks = self.plugin_looks(cx);
        let console_black = is_console_black(
            ide_core::platform::windows_build_number(),
            background,
            self.term.mode().contains(TermMode::ALT_SCREEN),
        );
        let mut backgrounds: Vec<(i32, usize, usize, Hsla)> = Vec::new();
        let mut run = Run::default();
        for indexed in content.display_iter {
            let cell = indexed.cell;
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let (row, col) = (indexed.point.line.0 + offset, indexed.point.column.0);
            if row < 0 || row >= self.term.screen_lines() as i32 || col < self.hscroll {
                continue;
            }
            let col = col - self.hscroll;
            let wide = cell.flags.contains(Flags::WIDE_CHAR);
            let (mut fg, mut bg) = (self.hsla(cell.fg, cx), self.hsla(cell.bg, cx));
            let bold_named = matches!(cell.fg, Color::Named(n) if n as usize <= 7) && cell.flags.contains(Flags::BOLD);
            if bold_named && let Color::Named(n) = cell.fg {
                fg = self.hsla(Color::Named(n.to_bright()), cx);
            }
            if console_black && cell.bg == Color::Named(NamedColor::Black) {
                bg = background;
            }
            let look = looks.get(&(indexed.point.line.0, indexed.point.column.0)).copied().unwrap_or_default();
            if let Some(color) = look.fg {
                fg = self.hsla(Color::Named(color), cx);
            }
            if let Some(color) = look.bg {
                bg = self.hsla(Color::Named(color), cx);
            }
            if cell.flags.contains(Flags::DIM) || look.dim {
                fg = fg.opacity(0.66);
            }
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            let selected = content.selection.is_some_and(|s| s.contains(indexed.point));
            let at_cursor = cursor == Some(indexed.point);
            let found = hit[row as usize * columns + indexed.point.column.0];
            if selected {
                bg = selection_bg;
            } else if found {
                bg = selection_bg.opacity(0.4);
            }
            if at_cursor && focused && block {
                (fg, bg) = (background, foreground);
            }
            if bg != background || selected || found || at_cursor {
                let width = if wide { 2 } else { 1 };
                match backgrounds.last_mut() {
                    Some((r, c, w, color)) if *r == row && *c + *w == col && *color == bg => *w += width,
                    _ => backgrounds.push((row, col, width, bg)),
                }
            }
            if cell.flags.contains(Flags::HIDDEN) {
                continue;
            }
            let style = Style {
                fg,
                bold: cell.flags.intersects(Flags::BOLD) || look.bold,
                italic: cell.flags.contains(Flags::ITALIC) || look.italic,
                underline: cell.flags.intersects(Flags::ALL_UNDERLINES) || look.underline,
                strike: cell.flags.contains(Flags::STRIKEOUT) || look.strike,
            };
            if wide || !cell.c.is_ascii() && cell.c.is_whitespace() {
                run.flush();
                if wide && cell.c != ' ' {
                    run.done.push((row, col, cell.c.to_string(), style, true));
                }
                continue;
            }
            if run.style != Some(style) || run.row != row || run.next != col {
                run.flush();
                run.start(row, col, style);
            }
            if cell.c == ' ' && run.text.is_empty() {
                run.skip();
            } else {
                run.push(cell.c);
            }
        }
        run.flush();

        // Painted after the text pass collected them, but the text is drawn over them: quads first.
        for (row, col, width, color) in backgrounds {
            let rect = Bounds { origin: origin(row, col), size: size_of(cw * width as f32, ch) };
            window.paint_quad(fill(rect, color));
        }
        run.paint_all(origin, (&family, size, ch, cw), window, cx);
        if let &Some((row, start, end, _)) = &self.hover {
            let columns = self.term.columns();
            for part in start / columns..end.div_ceil(columns) {
                let row = row + part as i32;
                let from = start.max(part * columns) - part * columns;
                let to = end.min((part + 1) * columns) - part * columns;
                let (s, e) = (from.max(self.hscroll) - self.hscroll, to.saturating_sub(self.hscroll));
                if e > s && (0..self.term.screen_lines() as i32).contains(&row) {
                    let at = origin(row, s) + point(px(0.), ch - px(1.));
                    let line = Bounds { origin: at, size: size_of(cw * (e - s) as f32, px(1.)) };
                    window.paint_quad(fill(line, foreground));
                }
            }
        }

        if let Some(cursor) = cursor {
            let row = cursor.line.0 + offset;
            if row >= 0 && row < self.term.screen_lines() as i32 {
                let at = origin(row, cursor.column.0);
                // The program's own choice (DECSCUSR) wins over the setting; Block is the terminal default.
                let shape = match content.cursor.shape {
                    _ if !focused => CursorShape::HollowBlock,
                    CursorShape::Block => self.prefs.cursor,
                    shape => shape,
                };
                let rect = match shape {
                    CursorShape::Beam => Some(Bounds { origin: at, size: size_of(px(2.), ch) }),
                    CursorShape::Underline => {
                        Some(Bounds { origin: at + point(px(0.), ch - px(2.)), size: size_of(cw, px(2.)) })
                    }
                    CursorShape::HollowBlock => {
                        window.paint_quad(outline(
                            Bounds { origin: at, size: size_of(cw, ch) },
                            foreground,
                            BorderStyle::Solid,
                        ));
                        None
                    }
                    _ => None,
                };
                if let Some(rect) = rect {
                    window.paint_quad(fill(rect, foreground));
                }
                if let Some(marked) = &self.marked {
                    let style = Style { fg: foreground, bold: false, italic: false, underline: true, strike: false };
                    let mut shown = Run::default();
                    let mut col = cursor.column.0;
                    for c in marked.chars() {
                        let wide = unicode_width::UnicodeWidthChar::width(c) == Some(2);
                        let width = if wide { 2 } else { 1 };
                        window.paint_quad(fill(
                            Bounds { origin: origin(row, col), size: size_of(cw * width as f32, ch) },
                            background,
                        ));
                        shown.done.push((row, col, c.to_string(), style, wide));
                        col += width;
                    }
                    shown.paint_all(origin, (&family, size, ch, cw), window, cx);
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Style {
    fg: Hsla,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
}

/// A stretch of narrow cells in one style on one row, shaped as one line. Finished runs are kept
/// so the caller can draw them after the cell backgrounds.
#[derive(Default)]
struct Run {
    style: Option<Style>,
    row: i32,
    col: usize,
    next: usize,
    text: String,
    done: Vec<(i32, usize, String, Style, bool)>,
}

impl Run {
    pub(super) fn start(&mut self, row: i32, col: usize, style: Style) {
        (self.style, self.row, self.col, self.next) = (Some(style), row, col, col);
    }

    fn skip(&mut self) {
        self.col += 1;
        self.next += 1;
    }

    pub(super) fn push(&mut self, c: char) {
        self.text.push(c);
        self.next += 1;
    }

    fn flush(&mut self) {
        if let Some(style) = self.style.take()
            && !self.text.trim_end().is_empty()
        {
            self.done.push((self.row, self.col, self.text.trim_end().to_owned(), style, false));
        }
        self.text.clear();
    }

    fn paint_all(
        &mut self,
        origin: impl Fn(i32, usize) -> Point<Pixels>,
        font: (&SharedString, Pixels, Pixels, Pixels),
        window: &mut Window,
        cx: &mut App,
    ) {
        let (family, size, line_height, cell_width) = font;
        let features = crate::ui::theme::code_features(false);
        for (row, col, text, style, wide) in std::mem::take(&mut self.done) {
            let font = Font {
                family: family.clone(),
                weight: if style.bold { FontWeight::BOLD } else { FontWeight::NORMAL },
                style: if style.italic { FontStyle::Italic } else { FontStyle::Normal },
                features: features.clone(),
                ..Font::default()
            };
            let run = TextRun {
                len: text.len(),
                font,
                color: style.fg,
                background_color: None,
                underline: style.underline.then(|| UnderlineStyle { thickness: px(1.), color: None, wavy: false }),
                strikethrough: style.strike.then(|| StrikethroughStyle { thickness: px(1.), color: None }),
            };
            // A forced advance keeps columns aligned whatever font a character falls back to.
            let advance = if wide { cell_width * 2. } else { cell_width };
            let line = window.text_system().shape_line(text.into(), size, &[run], Some(advance));
            line.paint(origin(row, col), line_height, TextAlign::Left, None, window, cx).ok();
        }
    }
}

pub(super) fn size_of(w: Pixels, h: Pixels) -> Size<Pixels> {
    Size { width: w, height: h }
}

pub(super) fn from_rgb(c: Rgb) -> Hsla {
    gpui_kit::rgb(u32::from(c.r) << 16 | u32::from(c.g) << 8 | u32::from(c.b)).into()
}

const ANSI: [u32; 16] = [
    0x000000, 0xcd3131, 0x0dbc79, 0xe5e510, 0x2472c8, 0xbc3fbc, 0x11a8cd, 0xe5e5e5, 0x666666, 0xf14c4c, 0x23d18b,
    0xf5f543, 0x3b8eea, 0xd670d6, 0x29b8db, 0xffffff,
];

/// Whether an explicit ANSI black background stands for the terminal's own: the line editor of Windows 10's PowerShell
/// (PSReadLine before 2.0.3) draws the typed text on it, the console's background there, which is a black block on a
/// light terminal. A full-screen program keeps the colours it paints with.
pub(super) fn is_console_black(windows_build: Option<u32>, background: Hsla, full_screen: bool) -> bool {
    const WINDOWS_11: u32 = 22000;
    windows_build.is_some_and(|b| b < WINDOWS_11) && background.l >= 0.5 && !full_screen
}

/// The palette for indices the program has not overridden: 0-15 ANSI, 16-231 cube, 232-255 greys,
/// then foreground, background, cursor and the dim variants.
pub(crate) fn default_color(index: usize, cx: &App) -> Hsla {
    let theme = cx.theme();
    match index {
        0..=15 => gpui_kit::rgb(ANSI[index]).into(),
        16..=231 => {
            let i = index as u32 - 16;
            let level = |n: u32| if n == 0 { 0 } else { 55 + n * 40 };
            gpui_kit::rgb(level(i / 36) << 16 | level(i / 6 % 6) << 8 | level(i % 6)).into()
        }
        232..=255 => {
            let v = 8 + (index as u32 - 232) * 10;
            gpui_kit::rgb(v << 16 | v << 8 | v).into()
        }
        257 => crate::ui::theme::code_background(cx),
        259..=266 => default_color(index - 259, cx).opacity(0.66),
        268 => theme.foreground.opacity(0.66),
        _ => theme.foreground,
    }
}
