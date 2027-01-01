//! Command completion at a shell prompt: the word being typed there, what a suggestion types for it, and the popup.
//! The shell integration of bash, zsh, fish and PowerShell marks the prompt's end. What is typed is read back from the grid, so
//! the shell stays the one that edits it.

use super::*;
use ide_terminal::{TerminalSuggestion, TerminalSuggestionKind};

const DELAY: Duration = Duration::from_millis(60);
const MAX_HISTORY: usize = 10;
const ROW: Pixels = px(24.);
const VISIBLE_ROWS: usize = 10;

/// When the popup opens by itself (`terminal.completionPopup`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Popups {
    Always,
    /// Only for the parameters of a command.
    Parameters,
    #[default]
    Never,
}

impl Popups {
    pub(super) fn of(setting: &str) -> Self {
        match setting {
            "always" => Self::Always,
            "parameters" => Self::Parameters,
            _ => Self::Never,
        }
    }
}

/// What the names for a word are looked up with.
pub struct Lookup {
    /// `None`: only past commands fit.
    pub word: Option<Word>,
    /// Everything typed before the cursor.
    pub line: String,
    /// The shell's working directory and `PATH`.
    pub cwd: String,
    pub path: Option<String>,
    pub fish: bool,
    /// What `term_history` reads, when past commands are asked for and the shell keeps any.
    pub history: Option<String>,
}

pub type Found = (Vec<TerminalSuggestion>, Vec<String>);
pub type Complete = Rc<dyn Fn(Lookup, &mut App) -> Task<Found>>;

/// `OSC 133;OpenIDEA;Completion;<base64>`: PowerShell's reply to a completion key.
const POWERSHELL_REPLY: &str = "OpenIDEA;Completion;";

/// What PowerShell offers for the line typed in its session, the only place that knows its cmdlets, parameters and
/// current location. A key its shell integration binds asks for it (`ide_terminal`'s integration).
struct PowerShellReply {
    /// The text before the cursor that was completed.
    line: String,
    /// The end of it that the names continue.
    typed: String,
    items: Vec<Item>,
}

/// The reply's lines: the typed line, where the completed word starts, its length, then the matches.
fn powershell_reply(data: &str) -> Option<PowerShellReply> {
    use base64::Engine as _;
    let text = base64::engine::general_purpose::STANDARD.decode(data).ok()?;
    let text = String::from_utf8_lossy(&text);
    let mut rows = text.split('\n');
    let line = rows.next()?.to_owned();
    let mut number = || rows.next()?.trim().parse::<usize>().ok();
    let (start, length) = (number()?, number()?);
    // Places are in UTF-16; only what ends at the cursor can be replaced by typing.
    let units: Vec<u16> = line.encode_utf16().collect();
    if start.checked_add(length) != Some(units.len()) {
        return Some(PowerShellReply { line, typed: String::new(), items: Vec::new() });
    }
    let word = String::from_utf16_lossy(&units[start..]);
    let mut typed = word.as_str();
    let mut items = Vec::new();
    for row in rows {
        let mut columns = row.split('\t');
        let mut column = || columns.next().unwrap_or_default();
        let (sort, completion, label, about) = (column(), column(), column(), column());
        let kind = match sort {
            "Command" => TerminalSuggestionKind::Command,
            "ProviderContainer" => TerminalSuggestionKind::Directory,
            "ProviderItem" => TerminalSuggestionKind::File,
            _ => TerminalSuggestionKind::Argument,
        };
        let folder = kind == TerminalSuggestionKind::Directory;
        let path = folder || kind == TerminalSuggestionKind::File;
        if path {
            typed = word.rfind(['/', '\\']).map_or(&word, |i| &word[i + 1..]);
        }
        // Typing goes on in the folder; not past a closing quote.
        let open = folder && !completion.ends_with(['\'', '"']);
        let replacement = if open { format!("{completion}\\") } else { completion.to_owned() };
        if completion.is_empty() || replacement == word || replacement.contains(char::is_control) {
            continue;
        }
        let input = match replacement.strip_prefix(&word) {
            Some(rest) => rest.to_owned(),
            None => "\x7f".repeat(word.chars().count()) + &replacement,
        };
        let name = if sort.starts_with("Parameter") { completion } else { label };
        let description = (!path && !about.is_empty() && about != name).then(|| about.to_owned());
        items.push(Item { name: name.to_owned(), kind: Kind::Name(kind), description, input });
    }
    Some(PowerShellReply { typed: typed.to_owned(), line, items })
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Name(TerminalSuggestionKind),
    History,
}

struct Item {
    name: String,
    kind: Kind,
    description: Option<String>,
    /// What to type for it.
    input: String,
}

struct Popup {
    items: Vec<Item>,
    index: usize,
    /// The screen cell under which the names continue what is typed.
    anchor: (i32, usize),
    scroll: ScrollHandle,
}

#[derive(Default)]
pub(super) struct Completion {
    pub lookup: Option<Complete>,
    /// The cell after the prompt that waits for input, as (grid line, column).
    pub prompt: Option<(i32, usize)>,
    cwd: String,
    path: Option<String>,
    /// `<shell>;<history file>`, as the shell reported it.
    history: String,
    popup: Option<Popup>,
    /// The user is typing a word: what the shell echoes is completed.
    typing: bool,
    /// Opened with the shortcut: it then follows every word, whatever the setting.
    explicit: bool,
    /// Keys went to the shell since the popup's names were looked up.
    stale: bool,
    line: Option<String>,
    /// Commands run here, oldest first: bash and zsh write them to their file when they exit.
    ran: Vec<String>,
    task: Option<Task<()>>,
    /// The line PowerShell was asked to complete, and its answer.
    asked: Option<String>,
    reply: Option<PowerShellReply>,
}

impl Completion {
    pub(super) fn close(&mut self) {
        self.task = None;
        (self.typing, self.explicit, self.stale) = (false, false, false);
        self.line = None;
        self.popup = None;
        (self.asked, self.reply) = (None, None);
    }

    pub fn is_open(&self) -> bool {
        self.popup.is_some()
    }

    fn fish(&self) -> bool {
        self.history.starts_with("fish;")
    }

    /// Its integration is running: it answers the completion keys.
    fn powershell(&self) -> bool {
        self.history.starts_with("powershell;")
    }
}

/// An autosuggestion's cell: dim, or grey (zsh-autosuggestions' default `fg=8`, `fg=244`, fish's `555`). Typed text
/// keeps the default colour or syntax highlighting's, which are not grey.
fn suggested(cell: &Cell) -> bool {
    cell.flags.contains(Flags::DIM)
        || match cell.fg {
            Color::Named(name) => name == NamedColor::BrightBlack,
            Color::Indexed(index) => matches!(index, 8 | 59 | 102 | 145 | 188 | 232..),
            Color::Spec(Rgb { r, g, b }) => r.max(g).max(b) - r.min(g).min(b) <= 12 && r > 40 && r < 220,
        }
}

/// Whether `next`, the cell at the cursor, continues the text typed before it. An autosuggestion there is grey, or in
/// whatever colour the user's theme gives it: another one than the typed text's.
fn typed_text(next: &Cell, previous: Option<&Cell>) -> bool {
    if next.c.is_whitespace() || suggested(next) {
        return false;
    }
    match previous.filter(|cell| !cell.c.is_whitespace()) {
        Some(previous) => next.fg == previous.fg,
        None => next.fg == Color::Named(NamedColor::Foreground),
    }
}

impl TermView {
    /// Looks up what continues a word at a prompt; without it the popup never opens.
    pub fn completes_with(&mut self, lookup: Complete) {
        self.completion.lookup = Some(lookup);
    }

    /// `OSC 133` and `OSC 7`, which the shell integration writes around the prompt.
    pub(super) fn shell_mark(&mut self, mark: &str) {
        let completion = &mut self.completion;
        if let Some(url) = mark.strip_prefix("7;") {
            if let Some(cwd) = ide_terminal::file_url_path(url) {
                completion.cwd = cwd;
            }
            return;
        }
        let Some(mark) = mark.strip_prefix("133;") else { return };
        if mark == "B" {
            let point = self.term.grid().cursor.point;
            completion.prompt = Some((point.line.0, point.column.0));
        } else if mark == "C" {
            completion.prompt = None;
            completion.close();
        } else if let Some(path) = mark.strip_prefix("OpenIDEA;Env;PATH=") {
            completion.path = (!path.is_empty()).then(|| path.to_owned());
        } else if let Some(source) = mark.strip_prefix("OpenIDEA;History;") {
            completion.history = source.to_owned();
        } else if let Some(data) = mark.strip_prefix(POWERSHELL_REPLY) {
            // Not the answer to a key sent before more was typed.
            completion.reply = powershell_reply(data).filter(|r| completion.asked.as_ref() == Some(&r.line));
        }
    }

    /// The text between the prompt and the cursor, across wrapped rows. `None` when no prompt waits or the cursor is
    /// not at the end of a word of a one-line command.
    pub fn typed_line(&self) -> Option<String> {
        let (first, start) = self.completion.prompt?;
        if self.term.mode().contains(TermMode::ALT_SCREEN) {
            return None;
        }
        let grid = self.term.grid();
        let cursor = &grid.cursor;
        let (last, mut end) = (cursor.point.line.0, cursor.point.column.0);
        if last < first || (last == first && end < start) {
            return None;
        }
        let row = &grid[Line(last)];
        // After the last column the cursor stays on it until more is written.
        if cursor.input_needs_wrap {
            end += 1;
        } else if typed_text(&row[Column(end)], end.checked_sub(1).map(|c| &row[Column(c)])) {
            return None;
        }
        let mut text = String::new();
        for line in first..=last {
            let row = &grid[Line(line)];
            if line < last && !row[Column(grid.columns() - 1)].flags.contains(Flags::WRAPLINE) {
                return None;
            }
            let (from, to) = (if line == first { start } else { 0 }, if line == last { end } else { grid.columns() });
            for cell in (from..to).map(|c| &row[Column(c)]) {
                if !cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                    text.push(cell.c);
                    text.extend(cell.zerowidth().unwrap_or_default());
                }
            }
        }
        Some(text)
    }

    /// Input on its way to the shell. Text and Backspace edit a word; any other key ends completion.
    pub(super) fn completion_input(&mut self, data: &str) {
        if data == "\r"
            && let Some(line) = self.typed_line()
            // A leading blank keeps a command out of the history.
            && !line.starts_with(char::is_whitespace)
            && !line.is_empty()
        {
            self.completion.ran.push(line.trim_end().to_owned());
        }
        if data != "\x7f" && data.contains(char::is_control) {
            return self.completion.close();
        }
        (self.completion.typing, self.completion.stale) = (true, true);
    }

    /// Output was shown: what the shell echoed of the typed word is looked up in a moment.
    pub(super) fn completion_echoed(&mut self, cx: &mut Context<Self>) {
        if let Some(reply) = self.completion.reply.take() {
            self.completion.asked = None;
            return self.show_reply(reply);
        }
        if !self.completion.typing || self.completion.lookup.is_none() {
            return;
        }
        if self.completion.prompt.is_none() {
            return self.completion.close();
        }
        if self.typed_line() == self.completion.line {
            return;
        }
        self.completion.task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DELAY).await;
            this.update(cx, |this, cx| this.look_up(cx)).ok();
        }));
    }

    /// Basic Completion. False when there is no prompt to complete at.
    pub fn show_completions(&mut self, cx: &mut Context<Self>) -> bool {
        if self.completion.lookup.is_none() || self.typed_line().is_none() {
            return false;
        }
        self.completion.close();
        (self.completion.typing, self.completion.explicit) = (true, true);
        self.look_up(cx);
        true
    }

    fn look_up(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let (Some(line), Some(lookup)) = (self.typed_line(), self.completion.lookup.clone()) else {
            return self.completion.close();
        };
        let completion = &mut self.completion;
        completion.line = Some(line.clone());
        completion.stale = false;
        if completion.powershell() {
            completion.popup = None;
            // Ctrl+Alt+Shift+F10 to F12. The last is Basic Completion; the others never run a program's own completer.
            let key = match (completion.explicit, self.prefs.popups) {
                (true, _) => "\x1b[24;8~",
                (_, Popups::Always) => "\x1b[23;8~",
                (_, Popups::Parameters) => "\x1b[21;8~",
                (_, Popups::Never) => return,
            };
            completion.asked = Some(line);
            return (self.send)(key.to_owned(), cx);
        }
        let fish = completion.fish();
        let word = Word::last(&line, fish);
        let explicit = completion.explicit;
        if !explicit && !word.as_ref().is_some_and(|w| opens_for(self.prefs.popups, w)) {
            completion.popup = None;
            completion.task = None;
            return;
        }
        let history = (explicit && completion.history.split_once(';').is_some_and(|(_, file)| !file.is_empty()))
            .then(|| completion.history.clone());
        let keeps_history = history.is_some();
        let (cwd, path) = (completion.cwd.clone(), completion.path.clone());
        let found = lookup(Lookup { word: word.clone(), line: line.clone(), cwd, path, fish, history }, cx);
        self.completion.task = Some(cx.spawn(async move |this, cx| {
            let (names, written) = found.await;
            this.update(cx, |this, cx| {
                this.show(word, &line, names, keeps_history.then_some(written), fish);
                cx.notify();
            })
            .ok();
        }));
    }

    fn show(
        &mut self,
        word: Option<Word>,
        line: &str,
        found: Vec<TerminalSuggestion>,
        written: Option<Vec<String>>,
        fish: bool,
    ) {
        let completion = &mut self.completion;
        completion.popup = None;
        let typed = word.as_ref().map(Word::last_part).unwrap_or_default();
        // A name already typed in full leaves Enter to run the command.
        if !completion.explicit && found.iter().any(|s| s.name == typed) {
            return;
        }
        let names: Vec<Item> = word
            .iter()
            .flat_map(|word| {
                found.iter().filter_map(|suggestion| {
                    let input = word.input_for(suggestion, fish).filter(|input| !input.is_empty())?;
                    let (name, description) = (suggestion.name.clone(), suggestion.description.clone());
                    Some(Item { name, kind: Kind::Name(suggestion.kind), description, input })
                })
            })
            .collect();
        let mut past: Vec<Item> = Vec::new();
        if let Some(written) = written {
            let ran = completion.ran.iter().rev().filter(|c| c.starts_with(line) && *c != line.trim_end());
            for command in ran.chain(&written) {
                if past.len() < MAX_HISTORY && past.iter().all(|item| item.name != *command) {
                    let input = command[line.len()..].to_owned();
                    past.push(Item { name: command.clone(), kind: Kind::History, description: None, input });
                }
            }
        }
        let command = word.as_ref().is_some_and(|w| w.command);
        let items: Vec<Item> =
            if command { past.into_iter().chain(names) } else { names.into_iter().chain(past) }.collect();
        let typed = typed.to_owned();
        self.offer(items, &typed);
    }

    fn show_reply(&mut self, reply: PowerShellReply) {
        let PowerShellReply { line, typed, mut items } = reply;
        if !self.completion.explicit {
            // A name already typed in full leaves Enter to run the command.
            if items.iter().any(|item| item.name == typed) {
                items.clear();
            }
        } else {
            let ran = self.completion.ran.iter().rev().filter(|c| c.starts_with(&line) && *c != line.trim_end());
            for command in ran.take(MAX_HISTORY) {
                if items.iter().all(|item| item.name != *command) {
                    let input = command[line.len()..].to_owned();
                    items.push(Item { name: command.clone(), kind: Kind::History, description: None, input });
                }
            }
        }
        self.offer(items, &typed);
    }

    /// Opens the popup under the end of the line that `typed` is.
    fn offer(&mut self, items: Vec<Item>, typed: &str) {
        if items.is_empty() {
            return;
        }
        let cursor = self.term.grid().cursor.point;
        let column = cursor.column.0.saturating_sub(unicode_width::UnicodeWidthStr::width(typed));
        let anchor = (cursor.line.0, column);
        self.completion.popup = Some(Popup { items, index: 0, anchor, scroll: ScrollHandle::new() });
    }

    /// The names the popup shows and the selected one.
    pub fn completions(&self) -> Option<(Vec<&str>, usize)> {
        self.completion.popup.as_ref().map(|p| (p.items.iter().map(|i| i.name.as_str()).collect(), p.index))
    }

    pub(super) fn close_completions(&mut self, cx: &mut Context<Self>) {
        self.completion.close();
        cx.notify();
    }

    pub(super) fn step_completion(&mut self, down: bool, cx: &mut Context<Self>) {
        if let Some(popup) = &mut self.completion.popup {
            let step = if down { 1 } else { popup.items.len() - 1 };
            popup.index = (popup.index + step) % popup.items.len();
            popup.scroll.scroll_to_item(popup.index);
            cx.notify();
        }
    }

    /// Types the item at `index`, else the selected one. When the names are for text that has changed since, the key
    /// `otherwise` is the shell's.
    pub(super) fn accept_completion(&mut self, index: Option<usize>, otherwise: &str, cx: &mut Context<Self>) {
        let current = !self.completion.stale && self.typed_line() == self.completion.line;
        let popup = self.completion.popup.take();
        self.completion.close();
        match popup.and_then(|p| p.items.into_iter().nth(index.unwrap_or(p.index))) {
            Some(item) if current => self.input(item.input, cx),
            _ if !otherwise.is_empty() => self.write(otherwise.into(), cx),
            _ => {}
        }
        cx.notify();
    }

    pub(super) fn completion_popup(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let popup = self.completion.popup.as_ref()?;
        let p = theme::palette(cx);
        let rows = popup.items.iter().enumerate().map(|(i, item)| {
            let icon = match item.kind {
                Kind::Name(TerminalSuggestionKind::Directory) => icons::icon("folder", px(16.), cx),
                Kind::Name(TerminalSuggestionKind::File) => icons::file_icon(&item.name, px(16.), cx),
                Kind::Name(_) => icons::icon("toolwindow-terminal", px(16.), cx),
                Kind::History => icons::icon("clock", px(16.), cx),
            };
            let folder = item.kind == Kind::Name(TerminalSuggestionKind::Directory);
            div()
                .id(("completion", i))
                .debug_selector(move || format!("terminal-completion-{i}"))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .h(ROW)
                .px(px(8.))
                .rounded(metrics::control_radius())
                .when(i == popup.index, |d| d.bg(p.hover))
                .on_mouse_move(cx.listener(move |this, _, _, cx| {
                    if let Some(popup) = this.completion.popup.as_mut().filter(|p| p.index != i) {
                        popup.index = i;
                        cx.notify();
                    }
                }))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| this.accept_completion(Some(i), "", cx)))
                .child(icon)
                .child(div().truncate().child(format!("{}{}", item.name, if folder { "/" } else { "" })))
                .children(
                    item.description
                        .clone()
                        .map(|d| div().flex_1().min_w(px(60.)).truncate().text_right().text_color(p.fg_muted).child(d)),
                )
        });
        let (line, column) = popup.anchor;
        let left = self.bounds.origin.x + self.cell.w * column.saturating_sub(self.hscroll) as f32;
        let top = self.bounds.origin.y + self.cell.h * line as f32;
        let height = ROW * popup.items.len().min(VISIBLE_ROWS) as f32 + px(10.);
        let below = top + self.cell.h;
        // It never covers the line it completes.
        let above = below + height > window.viewport_size().height && top > height;
        let (corner, y) = if above { (Anchor::BottomLeft, top) } else { (Anchor::TopLeft, below) };
        let list = div()
            .id("terminal-completions")
            .debug_selector(|| "terminal-completions".into())
            .occlude()
            .flex()
            .flex_col()
            .min_w(px(200.))
            .max_w(px(560.))
            .max_h(height)
            .p(px(4.))
            .overflow_y_scroll()
            .track_scroll(&popup.scroll)
            .rounded(metrics::POPUP_RADIUS)
            .border_1()
            .border_color(p.border_popup)
            .bg(p.popup)
            .shadow(theme::popup_shadow(theme::is_dark(cx)))
            .text_color(p.fg)
            .text_size(metrics::fs_ui())
            .children(rows);
        Some(
            deferred(anchored().anchor(corner).position(point(left, y)).snap_to_window_with_margin(px(8.)).child(list))
                .with_priority(1)
                .into_any_element(),
        )
    }
}

/// Not before a name is started: Enter after `ls ` or `cd src/` runs the command. Nor for `-` and short options,
/// which are complete as typed.
fn opens_for(popups: Popups, word: &Word) -> bool {
    let short = word.value.starts_with('-') && !word.value.starts_with("--");
    !word.last_part().is_empty()
        && !short
        && (popups == Popups::Always || (popups == Popups::Parameters && !word.command))
}

/// The word a typed line ends in.
#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    /// As typed, with its quotes.
    raw: String,
    /// As the shell reads it; `~/` stays.
    pub value: String,
    /// It names the program to run.
    pub command: bool,
    /// Only folders fit (`cd`).
    pub directories_only: bool,
}

/// Words a command follows.
const BEFORE_COMMAND: &[&str] = &[
    "!", "{", "and", "begin", "builtin", "command", "do", "elif", "else", "env", "exec", "if", "not", "nohup", "or",
    "sudo", "then", "time", "until", "while",
];
const FOLDER_COMMANDS: &[&str] = &["cd", "pushd", "rmdir"];

fn is_assignment(word: &str) -> bool {
    word.split_once('=')
        .is_some_and(|(name, _)| !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
}

impl Word {
    /// The word `line` ends in; empty after a blank. `None` when only the shell can tell what it is (variables,
    /// substitutions, wildcards) or nothing here completes it (comments, options but in fish).
    fn last(line: &str, fish: bool) -> Option<Self> {
        let (mut command, mut program) = (true, String::new());
        let (mut start, mut value, mut quote, mut known) = (0, String::new(), None, true);
        let mut chars = line.char_indices().peekable();
        while let Some((i, c)) = chars.next() {
            if let Some(q) = quote {
                let escapable = match (q, fish) {
                    ('"', true) => "\"$\\",
                    ('"', false) => "\"$\\`",
                    (_, true) => "'\\",
                    _ => "",
                };
                if c == q {
                    quote = None;
                } else if c == '\\'
                    && let Some((_, next)) = chars.next_if(|(_, next)| escapable.contains(*next))
                {
                    value.push(next);
                } else {
                    known &= !(q == '"' && (c == '$' || (c == '`' && !fish)));
                    value.push(c);
                }
                continue;
            }
            match c {
                '\'' | '"' => quote = Some(c),
                // A trailing backslash waits for the character it escapes.
                '\\' => match chars.next() {
                    Some((_, next)) => value.push(next),
                    None => known = false,
                },
                _ if c.is_whitespace() => {
                    if i > start && command && !BEFORE_COMMAND.contains(&value.as_str()) && !is_assignment(&value) {
                        command = false;
                        program = std::mem::take(&mut value);
                    }
                    (start, known) = (i + c.len_utf8(), true);
                    value.clear();
                }
                '|' | '&' | ';' | '(' | ')' | '<' | '>' => {
                    (start, known) = (i + 1, true);
                    value.clear();
                    command = !matches!(c, '<' | '>');
                    if !command {
                        program.clear();
                    }
                }
                '#' if i == start => return None,
                _ => {
                    known &= !matches!(c, '$' | '`' | '*' | '?' | '[' | '{');
                    value.push(c);
                }
            }
        }
        let raw = &line[start..];
        if !known || (value.starts_with('-') && !fish) || (command && is_assignment(&value)) {
            return None;
        }
        // `~user`, and a quoted `~` that is a file's name.
        if value.starts_with('~') && !raw.starts_with("~/") {
            return None;
        }
        let directories_only = !command && FOLDER_COMMANDS.contains(&program.as_str());
        Some(Self { raw: raw.to_owned(), value, command, directories_only })
    }

    /// The part a suggestion's name continues.
    fn last_part(&self) -> &str {
        self.value.rsplit('/').next().unwrap_or_default()
    }

    /// The keys that put `suggestion` in the place of the word, or `None` when it cannot be typed safely. Quoted for
    /// the shell, so a file's name is never read as anything else.
    fn input_for(&self, suggestion: &TerminalSuggestion, fish: bool) -> Option<String> {
        let folder = &self.value[..self.value.len() - self.last_part().len()];
        let slash = if suggestion.kind == TerminalSuggestionKind::Directory { "/" } else { "" };
        let path = format!("{folder}{}{slash}", suggestion.name);
        let argument = suggestion.kind == TerminalSuggestionKind::Argument;
        let option = |c: char| c.is_ascii_alphanumeric() || "_=/.,:+-".contains(c);
        let text = if let Some(rest) = path.strip_prefix("~/") {
            format!("~/{}", quoted(rest, fish)?)
        } else if argument && path.starts_with('-') && path.chars().all(option) {
            // The quoting takes a leading `-` for a file's name.
            path
        } else if !argument && path.starts_with(['-', '~']) {
            // A file's name such as `-rf` would be an option, `~a` another user's folder.
            quoted(&format!("./{path}"), fish)?
        } else {
            quoted(&path, fish)?
        };
        if let Some(rest) = text.strip_prefix(self.raw.as_str()) {
            return Some(rest.to_owned());
        }
        // Shells don't agree on how many characters Backspace takes off a combined one.
        if self.raw.chars().any(|c| unicode_width::UnicodeWidthChar::width(c) == Some(0)) {
            return None;
        }
        Some("\x7f".repeat(self.raw.chars().count()) + &text)
    }
}

/// `path` as one word the shell reads as that name and nothing else, so `a$(calc).txt` cannot run a command. `None`
/// for a name no quoting makes safe.
fn quoted(path: &str, fish: bool) -> Option<String> {
    if path.contains(char::is_control) {
        return None;
    }
    let plain = |c: char| c.is_alphanumeric() || "_./:-".contains(c);
    if !path.is_empty() && !path.starts_with('-') && path.chars().all(plain) {
        return Some(path.to_owned());
    }
    Some(match fish {
        true => format!("'{}'", path.replace('\\', "\\\\").replace('\'', "\\'")),
        false => format!("'{}'", path.replace('\'', "'\\''")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn word(line: &str, fish: bool) -> Option<(String, String, &'static str)> {
        let w = Word::last(line, fish)?;
        let kind = if w.command {
            "command"
        } else if w.directories_only {
            "folder"
        } else {
            "path"
        };
        Some((w.raw, w.value, kind))
    }

    /// Any program can print a reply.
    #[test]
    fn a_reply_with_impossible_places_completes_nothing() {
        use base64::Engine as _;
        let reply = |text: &str| powershell_reply(&base64::engine::general_purpose::STANDARD.encode(text));
        for places in [format!("{}\n5", usize::MAX), "9\n0".to_owned(), "0\n9".to_owned()] {
            let reply = reply(&format!("ls a\n{places}\nCommand\tls\tls\t")).expect("a reply");
            assert!(reply.items.is_empty(), "{places}");
        }
    }

    #[test]
    fn the_last_word_is_read_as_the_shell_reads_it() {
        for (line, raw, value, kind) in [
            ("", "", "", "command"),
            ("gi", "gi", "gi", "command"),
            ("ls ", "", "", "path"),
            ("ls src/m", "src/m", "src/m", "path"),
            ("cd s", "s", "s", "folder"),
            ("cd a && ls s", "s", "s", "path"),
            ("a | gr", "gr", "gr", "command"),
            ("a;b", "b", "b", "command"),
            ("(ls", "ls", "ls", "command"),
            ("FOO=1 np", "np", "np", "command"),
            ("sudo ap", "ap", "ap", "command"),
            ("echo a >ou", "ou", "ou", "path"),
            ("cat ~/D", "~/D", "~/D", "path"),
            ("cat 'My Do", "'My Do", "My Do", "path"),
            ("cat 'My Docs/'a", "'My Docs/'a", "My Docs/a", "path"),
            ("cat My\\ Do", "My\\ Do", "My Do", "path"),
            ("cat \"a \\\"b", "\"a \\\"b", "a \"b", "path"),
            ("cat a#b", "a#b", "a#b", "path"),
        ] {
            let expected = Some((raw.to_owned(), value.to_owned(), kind));
            assert_eq!(word(line, false), expected, "{line}");
            assert_eq!(word(line, true), expected, "{line} in fish");
        }
        for line in
            ["ls $HO", "ls \"$HO", "ls *.t", "ls {a,b", "ls ~ro", "ls '~/a", "ls -l", "FOO=a", "ls # a", "ls a\\"]
        {
            assert_eq!(word(line, false), None, "{line}");
        }
        assert_eq!(word("cat 'it\\'s", true).unwrap().1, "it's");
        assert_eq!(word("cat 'a\\b", false).unwrap().1, "a\\b");
        assert_eq!(word("echo `gi", false), None);
        assert_eq!(word("ls --a", true).unwrap().1, "--a");
    }

    fn input(line: &str, name: &str, kind: TerminalSuggestionKind, fish: bool) -> Option<String> {
        let suggestion = TerminalSuggestion { name: name.into(), kind, description: None };
        Word::last(line, fish).unwrap().input_for(&suggestion, fish)
    }

    #[test]
    fn a_name_is_typed_so_that_the_shell_reads_nothing_else() {
        use TerminalSuggestionKind::*;
        let again = |n: usize, text: &str| Some("\x7f".repeat(n) + text);
        assert_eq!(input("ls sr", "src", Directory, false), again(0, "c/"));
        assert_eq!(input("cat src/m", "main.rs", File, false), again(0, "ain.rs"));
        assert_eq!(input("gi", "git", Command, false), again(0, "t"));
        assert_eq!(input("cat ~/D", "Docs", Directory, false), again(0, "ocs/"));
        assert_eq!(input("cat re", "README.md", File, false), again(2, "README.md"));
        assert_eq!(input("cat My", "My Docs", Directory, false), again(2, "'My Docs/'"));
        assert_eq!(input("cat ~/My", "My Docs", Directory, false), again(4, "~/'My Docs/'"));
        assert_eq!(input("cat 'My Docs/'a", "a.txt", File, false), again(11, "'My Docs/a.txt'"));
        assert_eq!(input("cat a", "a$(calc)", File, false), again(1, "'a$(calc)'"));
        assert_eq!(input("cat i", "it's", File, false), again(1, "'it'\\''s'"));
        assert_eq!(input("cat i", "it's", File, true), again(1, "'it\\'s'"));
        assert_eq!(input("rm ", "-rf", File, false), again(0, "./-rf"));
        assert_eq!(input("cat ", "~a", File, false), again(0, "'./~a'"));
        assert_eq!(input("cat a", "a\nrm", File, false), None);
        assert_eq!(input("ls --a", "--all", Argument, true), again(0, "ll"));
        assert_eq!(input("x --f=a", "--f=a b", Argument, true), again(5, "'--f=a b'"));
        assert_eq!(input("git show H", "HEAD;x", Argument, true), again(1, "'HEAD;x'"));
    }
}
