//! Cut, copy and paste: whole lines, several carets, indentation, and the history of the clipboard.

use super::*;

/// cmd-C without a selection: the caret lines, each with its line break.
pub fn copy_lines(t: &str, sels: &[Sel]) -> Option<String> {
    if sels.iter().any(|s| !s.empty()) {
        return None;
    }
    let starts: std::collections::BTreeSet<usize> = sels.iter().map(|s| line_start(t, s.head)).collect();
    Some(starts.into_iter().map(|a| format!("{}\n", &t[a..line_end(t, a)])).collect())
}

/// The caret lines as a selection each, line break included: what copying them leaves selected.
pub fn copied_selection(t: &str, sels: &[Sel]) -> Vec<Sel> {
    let starts: std::collections::BTreeSet<usize> = sels.iter().map(|s| line_start(t, s.head)).collect();
    starts.into_iter().map(|a| Sel { anchor: a, head: (line_end(t, a) + 1).min(t.len()) }).collect()
}

/// A copied line pasted with no selection, by `editor.smartKeys.linePasteMode` (`above` | `caret` | `trim`) as the web does.
pub fn line_paste(t: &str, sels: &[Sel], text: &str, mode: &str) -> Option<Out> {
    let boundary = sels.iter().all(|s| s.head == line_start(t, s.head) || s.head == line_end(t, s.head));
    let [one] = sels else {
        return (mode != "caret" && (mode != "trim" || boundary)).then(|| paste_above(t, sels, text));
    };
    let insert = |text: String| {
        let caret = one.head + text.len();
        Out { edits: vec![(one.head..one.head, text)], sels: vec![Sel::caret(caret)] }
    };
    match mode {
        "caret" => Some(insert(if text.ends_with('\n') { text.to_owned() } else { format!("{text}\n") })),
        "trim" if !boundary => Some(insert(text.trim().to_owned())),
        _ => Some(paste_above(t, sels, text)),
    }
}

/// A copied line pasted at carets goes above the caret line; the carets stay on their text.
pub fn paste_above(t: &str, sels: &[Sel], text: &str) -> Out {
    let starts: std::collections::BTreeSet<usize> = sels.iter().map(|s| line_start(t, s.head)).collect();
    let insert = if text.ends_with('\n') { text.to_owned() } else { format!("{text}\n") };
    let edits: Vec<_> = starts.into_iter().map(|a| (a..a, insert.clone())).collect();
    let sels = sels.iter().map(|s| Sel::caret(map_pos(&edits, s.head))).collect();
    Out { edits, sels }
}

fn pad(n: usize, tabs: bool, tab: usize) -> String {
    if tabs { "\t".repeat(n / tab) + &" ".repeat(n % tab) } else { " ".repeat(n) }
}

/// Indentation columns of the nearest non-blank line above the line that starts at `line`.
fn indent_above(t: &str, line: usize, tab: usize) -> usize {
    t[..line].lines().rev().find(|l| !l.trim().is_empty()).map_or(0, |l| columns(l, tab))
}

fn columns(s: &str, tab: usize) -> usize {
    s.chars()
        .take_while(|c| matches!(c, ' ' | '\t'))
        .fold(0, |col, c| if c == ' ' { col + 1 } else { col + tab - col % tab })
}

/// Reformat on paste: the lines of `text` after the first move so the block starts at column `target`, keeping their
/// indentation relative to each other.
pub fn indent_pasted(text: &str, target: usize, tabs: bool, tab: usize, unit_cols: usize) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let rest: Vec<&str> = lines[1..].iter().copied().filter(|l| !l.trim().is_empty()).collect();
    if lines.len() < 2 || rest.is_empty() {
        return text.to_owned();
    }
    let first_indented = lines[0].starts_with([' ', '\t']);
    let own = if first_indented { Some(lines[0]) } else { None };
    let mut base = own.into_iter().chain(rest.iter().copied()).map(|l| columns(l, tab)).min().unwrap_or(0);
    if !first_indented && base > 0 && lines[0].trim_end().ends_with([':', '{', '(', '[']) {
        base = base.saturating_sub(unit_cols);
    }
    let delta = target as isize - base as isize;
    let pad = |n| pad(n, tabs, tab);
    lines
        .iter()
        .enumerate()
        .map(|(i, l)| match (i, l.trim().is_empty()) {
            (0, _) => l.trim_start().to_owned(),
            (_, true) => String::new(),
            _ => pad((columns(l, tab) as isize + delta).max(0) as usize) + l.trim_start(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Pastes `text` over a single selection with the block moved to the indentation of the caret line.
pub fn reindent_paste(t: &str, sel: &Sel, text: &str, indent: &crate::edit::indent::Indent) -> Option<Out> {
    let text = text.replace("\r\n", "\n");
    let r = sel.range();
    if !text.contains('\n') || text.trim().is_empty() {
        return None;
    }
    let line = line_start(t, r.start);
    let before = &t[line..r.start];
    let at_indent = before.trim().is_empty();
    let blank_line = t[line..line_end(t, line)].trim().is_empty();
    let mut target = columns(if at_indent { before } else { &t[line..] }, indent.tab_size);
    let (tabs, tab) = (!indent.insert_spaces, indent.tab_size);
    let mut prefix = String::new();
    if at_indent && target == 0 {
        // No language indent here: a paste in front of a line's text takes that line's indent, on an empty line the one above.
        let closer = t[line..line_end(t, line)].trim_start().starts_with(['}', ')', ']']);
        let above = if blank_line || closer { indent_above(t, line, tab) } else { columns(&t[line..], tab) };
        if above > 0 {
            (target, prefix) = (above, pad(above, tabs, tab));
        }
    }
    let block = indent_pasted(&text, target, tabs, tab, indent.width());
    let block = if prefix.is_empty() { block } else { prefix + block.trim_start_matches([' ', '\t']) };
    let caret = r.start + block.len();
    Some(Out { edits: vec![(r, block)], sels: vec![Sel::caret(caret)] })
}

/// [`reindent_paste`] where indentation alone ends a block: the text keeps the column it is pasted at, except below a
/// line that opens a block, whose body it becomes.
pub(super) fn paste_at_column(t: &str, sel: &Sel, text: &str, indent: &crate::edit::indent::Indent) -> Option<Out> {
    static OPENS_BLOCK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r":\s*(?:#.*)?$").expect("a valid pattern"));
    let text = text.replace("\r\n", "\n");
    let r = sel.range();
    if !text.contains('\n') || text.trim().is_empty() {
        return None;
    }
    let line = line_start(t, r.start);
    let before = &t[line..r.start];
    let (tabs, tab) = (!indent.insert_spaces, indent.tab_size);
    let mut target = columns(if before.trim().is_empty() { before } else { &t[line..] }, tab);
    let mut prefix = String::new();
    let above = t[..line].lines().rev().find(|l| !l.trim().is_empty()).filter(|_| before.trim().is_empty());
    if let Some(above) = above.filter(|l| OPENS_BLOCK.is_match(l)) {
        let body = columns(above, tab) + indent.width();
        if body > target {
            (prefix, target) = (pad(body, tabs, tab), body);
        }
    }
    let block = indent_pasted(&text, target, tabs, tab, indent.width());
    let from = if prefix.is_empty() { r.start } else { line };
    let block = if prefix.is_empty() { block } else { prefix + block.trim_start_matches([' ', '\t']) };
    let caret = from + block.len();
    Some(Out { edits: vec![(from..r.end, block)], sels: vec![Sel::caret(caret)] })
}

pub const MAX_CLIPS: usize = 30;

#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    pub text: String,
    pub linewise: bool,
}

/// What was copied or cut in the editor, newest first (Paste from History).
#[derive(Default)]
pub struct ClipHistory(pub Vec<Clip>);

impl Global for ClipHistory {}

impl ClipHistory {
    pub fn record(&mut self, text: String, linewise: bool) {
        if text.is_empty() {
            return;
        }
        self.0.retain(|c| c.text != text);
        self.0.insert(0, Clip { text, linewise });
        self.0.truncate(MAX_CLIPS);
    }

    /// Only the latest copy decides whether the clipboard text is pasted as a line.
    pub fn linewise(&self, text: &str) -> bool {
        self.0.first().is_some_and(|c| c.linewise && c.text == text)
    }
}

/// A row of the history list: the first non-blank line, shortened, and the line count.
pub fn clip_label(text: &str) -> String {
    let first = text.lines().find(|l| !l.trim().is_empty()).map_or("", str::trim);
    let first = if first.chars().count() > 80 {
        format!("{}\u{2026}", first.chars().take(79).collect::<String>())
    } else {
        first.to_owned()
    };
    let n = text.lines().count();
    let first = if first.is_empty() { "(whitespace)".to_owned() } else { first };
    if n > 1 { format!("{first}  ({n} lines)") } else { first }
}

pub(crate) fn smart<T>(view: &DocView, f: impl Fn(&ide_core::settings::Settings) -> T) -> T
where
    T: Clone + Send + Sync + 'static,
{
    match view.backend.host.project(&view.backend.window) {
        Ok(project) => project.settings.read_effective(f),
        Err(_) => view.backend.host.global_settings.read_effective(f),
    }
}

/// What pasting `text` does: a copied line by `line_mode`, a block re-indented when `reformat`, and with `force` (the history
/// list) a plain replacement of every selection. `None` leaves the paste to the kit.
#[allow(clippy::too_many_arguments, reason = "Keep the public paste planner signature stable")]
pub fn plan_paste(
    t: &str,
    sels: &[Sel],
    text: &str,
    linewise: bool,
    line_mode: &str,
    reformat: bool,
    indent: &crate::edit::indent::Indent,
    force: bool,
) -> Option<Out> {
    let line = (linewise && sels.iter().all(|s| s.empty())).then(|| line_paste(t, sels, text, line_mode)).flatten();
    let line = line.map(|out| {
        let re = match (reformat, out.edits.as_slice(), out.sels.as_slice()) {
            (true, [(r, ins)], [caret]) => reindent_paste(t, &Sel::caret(r.start), ins, indent).map(|re| {
                let grown = re.edits[0].1.len() as isize - ins.len() as isize;
                Out { sels: vec![Sel::caret((caret.head as isize + grown) as usize)], ..re }
            }),
            _ => None,
        };
        re.unwrap_or(out)
    });
    let one = || match (reformat, sels) {
        (true, [one]) => reindent_paste(t, one, text, indent),
        _ => None,
    };
    line.or_else(one).or_else(|| {
        force.then(|| {
            let sorted = sorted(sels);
            let edits: Vec<_> = sorted.iter().map(|s| (s.range(), text.to_owned())).collect();
            let carets = sorted.iter().map(|s| Sel::caret(map_pos(&edits, s.range().end))).collect();
            Out { edits, sels: carets }
        })
    })
}

/// Puts `text` into the editor like Paste. False when the kit's own paste should do it.
pub(super) fn paste_text(
    view: &mut DocView,
    text: &str,
    linewise: bool,
    force: bool,
    w: &mut Window,
    cx: &mut Context<DocView>,
) -> bool {
    let state = view.state.clone();
    let (doc, sels) = {
        let s = state.read(cx);
        (s.text().to_string(), selections(s))
    };
    let (reformat, mode) = smart(view, |s| {
        let k = &s.editor.smart_keys;
        (matches!(k.reformat_on_paste.as_str(), "indentBlock" | "indentEachLine"), k.line_paste_mode.clone())
    });
    let list = match sels.as_slice() {
        [one] if one.empty() && view.language == "yaml" => yamlpaste::list_paste(&doc, text, one.head),
        _ => None,
    };
    let literal = crate::lang::web::strclip::paste(&view.language, &doc, &sels, text, &view.indent.unit());
    let smart = if force { None } else { crate::edit::typing::smartkeys::paste(view, &doc, &sels, text) };
    let whole = crate::edit::typing::smartkeys::whole_block(&view.language, &doc, &sels, text, view.indent.width());
    let block = whole.as_deref().filter(|_| reformat && !linewise).unwrap_or(text);
    let at_column = || match sels.as_slice() {
        [one] if reformat && !linewise && matches!(view.language.as_str(), "python" | "gdscript") => {
            paste_at_column(&doc, one, text, &view.indent)
        }
        _ => None,
    };
    let planned = || plan_paste(&doc, &sels, block, linewise, &mode, reformat, &view.indent, force);
    let Some(out) = list.or(literal).or(smart).or_else(at_column).or_else(planned) else { return false };
    let ranges = crate::code::importpaste::inserted(&out.edits);
    state.update(cx, |s, cx| apply(s, out, w, cx));
    crate::lang::jvm::j2k::pasted(view, &ranges, w, cx);
    crate::code::importpaste::note(view, ranges, cx);
    true
}

pub fn paste_entry(view: &mut DocView, index: usize, w: &mut Window, cx: &mut Context<DocView>) {
    if view.read_only {
        return;
    }
    if let Some(clip) = cx.default_global::<ClipHistory>().0.get(index).cloned() {
        paste_text(view, &clip.text, clip.linewise, true, w, cx);
        cx.default_global::<ClipHistory>().record(clip.text.clone(), clip.linewise);
        cx.write_to_clipboard(ClipboardItem::new_string(clip.text));
    }
}

fn cut_selections(sels: &[Sel]) -> Out {
    let edits: Vec<_> = sorted(sels).iter().map(|s| (s.range(), String::new())).collect();
    let carets = edits.iter().map(|(r, _)| Sel::caret(map_pos(&edits, r.end))).collect();
    Out { edits, sels: carets }
}

/// The selected texts in document order, one per line, as the kit copies them.
pub fn selected_text(t: &str, sels: &[Sel]) -> String {
    sorted(sels).iter().filter(|s| !s.empty()).map(|s| &t[s.range()]).collect::<Vec<_>>().join("\n")
}

fn remember_selection(view: &DocView, cx: &mut Context<DocView>) {
    let s = view.state.read(cx);
    let joined = selected_text(&s.text().to_string(), &selections(s));
    cx.default_global::<ClipHistory>().record(joined, false);
}

pub fn splice(t: &str, edits: &[(Range<usize>, String)]) -> String {
    let mut v: Vec<_> = edits.iter().collect();
    v.sort_by_key(|e| e.0.start);
    let (mut s, mut at) = (String::with_capacity(t.len()), 0);
    for (r, x) in v {
        s.push_str(&t[at..r.start]);
        s.push_str(x);
        at = r.end;
    }
    s.push_str(&t[at..]);
    s
}

/// cmd-C / cmd-X: the copied text goes into the history; without a selection the caret lines are copied (and cut) whole.
pub(super) fn clip_line(view: &mut DocView, cut: bool, w: &mut Window, cx: &mut Context<DocView>) {
    if !view.focused(w, cx) {
        return;
    }
    let (text, sels) = {
        let s = view.state.read(cx);
        (s.text().to_string(), selections(s))
    };
    if let Some(copied) = crate::lang::web::strclip::copied(&view.language, &text, &sels) {
        cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
        cx.default_global::<ClipHistory>().record(copied, false);
        if cut && !view.read_only {
            edit(view, w, cx, |_, s, _| Some(cut_selections(s)));
        }
        return cx.stop_propagation();
    }
    let Some(copied) = copy_lines(&text, &sels) else {
        remember_selection(view, cx);
        return;
    };
    if !smart(view, |s| s.editor.smart_keys.copy_line_when_no_selection) {
        return;
    }
    cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
    cx.default_global::<ClipHistory>().record(copied, true);
    if cut {
        edit(view, w, cx, |t, s, _| delete_lines(t, s));
    } else if smart(view, |s| s.editor.smart_keys.select_copied_line) {
        let state = view.state.clone();
        state.update(cx, |s, cx| set_selections(s, &copied_selection(&text, &sels), cx));
    }
    cx.stop_propagation();
}
