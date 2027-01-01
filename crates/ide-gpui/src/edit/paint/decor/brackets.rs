//! Matching brackets, and the other occurrences of the symbol at the caret or of the selected text.

use super::*;

#[derive(Debug, PartialEq, Eq)]
pub enum Brace {
    Pair(usize, usize),
    Lone(usize),
}

fn partner(c: char) -> Option<(char, bool)> {
    Some(match c {
        '(' => (')', true),
        '[' => (']', true),
        '{' => ('}', true),
        ')' => ('(', false),
        ']' => ('[', false),
        '}' => ('{', false),
        _ => return None,
    })
}

/// Walks `chars` until the bracket that closes the one before the walk; returns the bytes passed before it and its length.
/// `inert(passed, len)` says that the character at that distance is no bracket (it sits in a string or a comment).
pub(super) fn scan(
    chars: impl Iterator<Item = char>,
    same: char,
    other: char,
    inert: &dyn Fn(usize, usize) -> bool,
) -> Option<(usize, usize)> {
    let (mut depth, mut passed) = (0usize, 0usize);
    for c in chars.take(BRACKET_SCAN) {
        if (c == same || c == other) && !inert(passed, c.len_utf8()) {
            if c == same {
                depth += 1;
            } else if depth == 0 {
                return Some((passed, c.len_utf8()));
            } else {
                depth -= 1;
            }
        }
        passed += c.len_utf8();
    }
    None
}

/// The bracket before or after `caret` and its partner (the one before wins, as in the web editor); `inert(offset)`
/// marks the bytes inside strings and comments, which are no brackets.
pub fn brace_at(text: &gpui_kit::component::input::Rope, caret: usize, inert: &dyn Fn(usize) -> bool) -> Option<Brace> {
    let before = text.chars_at(caret).reversed().next().map(|c| (caret - c.len_utf8(), c));
    let after = text.chars_at(caret).next().map(|c| (caret, c));
    [before, after].into_iter().flatten().find_map(|(at, c)| {
        let (other, open) = partner(c)?;
        if inert(at) {
            return None;
        }
        let found = if open {
            let from = at + c.len_utf8();
            scan(text.chars_at(from), c, other, &|passed, _| inert(from + passed)).map(|(passed, _)| from + passed)
        } else {
            scan(text.chars_at(at).reversed(), c, other, &|passed, len| inert(at - passed - len))
                .map(|(passed, len)| at - passed - len)
        };
        Some(found.map_or(Brace::Lone(at), |m| Brace::Pair(at.min(m), at.max(m))))
    })
}

/// The brace pair at the caret of an editor that is no document: a side of a diff or of a merge.
pub(crate) struct BraceMarks {
    marks: RangeDecorationCollection,
    seen: Option<(Range<usize>, usize, u32)>,
}

impl BraceMarks {
    pub fn new(state: &mut EditorState, cx: &mut Context<EditorState>) -> Self {
        Self { marks: state.create_range_decorations_collection(Vec::new(), cx), seen: None }
    }

    /// The text changed: the pair is looked for again even when the caret stays.
    pub fn reset(&mut self) {
        self.seen = None;
    }

    pub fn follow(&mut self, state: &Entity<EditorState>, cx: &mut App) {
        let s = state.read(cx);
        let now = (s.selected_range(), s.text().len(), theme::generation());
        if self.seen.as_ref() == Some(&now) {
            return;
        }
        let brace =
            now.0.is_empty().then(|| brace_at(s.text(), s.cursor(), &|at| s.in_string_or_comment(at))).flatten();
        self.seen = Some(now);
        let p = *theme::palette(cx);
        let marks: Vec<_> = match brace {
            Some(Brace::Pair(a, b)) => vec![(a, p.matched_brace), (b, p.matched_brace)],
            Some(Brace::Lone(a)) => vec![(a, p.danger.opacity(0.14))],
            None => Vec::new(),
        };
        let mark =
            |(at, color)| RangeDecoration::new(at..at + 1).with_style(RangeDecorationStyle::Fill).with_color(color);
        self.marks.set(marks.into_iter().map(mark).collect(), cx);
    }

    pub fn ranges(&self, cx: &App) -> Vec<Range<usize>> {
        self.marks.get_ranges(cx)
    }
}

pub(super) fn brackets(view: &mut DocView, cx: &mut Context<DocView>) {
    let p = *theme::palette(cx);
    let dark = theme::is_dark(cx);
    let (text, caret, empty) = {
        let s = view.state.read(cx);
        (s.text().clone(), s.cursor(), s.selected_range().is_empty())
    };
    let state = view.state.read(cx);
    let fill = |r: Range<usize>, c: Hsla| RangeDecoration::new(r).with_style(RangeDecorationStyle::Fill).with_color(c);
    let brace = empty.then(|| brace_at(&text, caret, &|at| state.in_string_or_comment(at))).flatten();
    let tags = brace.is_none().then(|| state.tag_names_at(caret..caret)).flatten().filter(|_| empty);
    let marks = match &brace {
        Some(Brace::Pair(a, b)) => vec![fill(*a..a + 1, p.matched_brace), fill(*b..b + 1, p.matched_brace)],
        Some(Brace::Lone(a)) => vec![fill(*a..a + 1, p.danger.opacity(0.14))],
        None => tags
            .into_iter()
            .flat_map(|(open, close)| [fill(open, p.matched_brace), fill(close, p.matched_brace)])
            .collect(),
    };
    let bold = gpui::HighlightStyle { font_weight: Some(gpui::FontWeight::BOLD), ..Default::default() };
    let bolds = match brace {
        Some(Brace::Pair(a, b)) if dark => {
            vec![TextDecoration::new(a..a + 1, bold), TextDecoration::new(b..b + 1, bold)]
        }
        _ => Vec::new(),
    };
    view.decor.brackets.set(marks, cx);
    view.decor.bold.set(bolds, cx);
}

/// Every occurrence of `needle` in `text`, at most `cap`.
pub fn find_all(text: &str, needle: &str, cap: usize) -> Vec<Range<usize>> {
    if needle.is_empty() {
        return Vec::new();
    }
    text.match_indices(needle).take(cap).map(|(i, m)| i..i + m.len()).collect()
}

/// The chips of the folds that hide a usage of the element at the caret take its colour; a write wins.
pub(super) fn tint_folds(view: &mut DocView, cx: &App) {
    let state = view.state.read(cx);
    let folds = state.display_map().folded_ranges();
    let mut tints = std::collections::HashMap::new();
    let used = view.decor.occurrences.get_ranges(cx);
    if !folds.is_empty() && used.len() == view.decor.writes.len() {
        let p = theme::palette(cx);
        for (range, write) in used.iter().zip(&view.decor.writes) {
            let row = state.text().offset_to_position(range.start).line as usize;
            for fold in folds.iter().filter(|f| f.start_line < row && row < f.end_line) {
                let tint = tints.entry(fold.start_line).or_insert(p.identifier_read);
                if *write {
                    *tint = p.identifier_write;
                }
            }
        }
    }
    view.decor.fold_tints.replace(tints);
}

/// Whether only whitespace or the end of a line touches `at`: there is no element to ask a server about. Punctuation may
/// be one: rust-analyzer marks the exits of a function at `?` and `->`.
pub(super) fn blank_at(text: &gpui_kit::component::input::Rope, at: usize) -> bool {
    let (before, after) = (text.chars_at(at).reversed().next(), text.chars_at(at).next());
    [before, after].into_iter().flatten().all(char::is_whitespace)
}

pub(super) fn occurrences(view: &mut DocView, cx: &mut Context<DocView>) {
    let (selection, text, carets) = {
        let s = view.state.read(cx);
        (s.selected_range(), s.text().clone(), s.selections().len())
    };
    let p = *theme::palette(cx);
    let task = if selection.is_empty() && !blank_at(&text, selection.start) {
        view.decor.selected.set(Vec::new(), cx);
        fetch(
            cx,
            OCCURRENCES_AFTER,
            true,
            |v, cx| {
                let s = v.state.read(cx);
                lsp::pos_at(s.text(), s.cursor())
            },
            |host, w, doc, pos| async move { ide_host::ops::lsp::lsp_document_highlights(&host, &w, doc, pos).await },
            move |v, found, cx| {
                let text = v.state.read(cx).text().clone();
                let found = found.unwrap_or_default();
                let write = |h: &ide_lsp::types::Highlight| h.kind == ide_lsp::types::HighlightKind::Write;
                v.decor.writes = found.iter().map(write).collect();
                let marks = found
                    .into_iter()
                    .map(|h| {
                        let range = lsp::offset_of(&text, h.range.start)..lsp::offset_of(&text, h.range.end);
                        let color = if write(&h) { p.identifier_write } else { p.identifier_read };
                        RangeDecoration::new(range).with_style(RangeDecorationStyle::Fill).with_color(color)
                    })
                    .collect();
                v.decor.occurrences.set(marks, cx);
            },
        )
    } else {
        let needle = ((2..=crate::edit::find::MAX_SEARCHED_SELECTION).contains(&selection.len()))
            .then(|| text.slice(selection).to_string());
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(OCCURRENCES_AFTER).await;
            let found = match needle.filter(|n| !n.contains('\n') && !n.trim().is_empty()) {
                Some(needle) => {
                    cx.background_executor()
                        .spawn(async move { find_all(&text.to_string(), &needle, SELECTION_MATCHES) })
                        .await
                }
                None => Vec::new(),
            };
            this.update(cx, |v, cx| {
                let lane = if carets == 1 { found.clone() } else { Vec::new() };
                let lane = lane.into_iter().map(|r| {
                    OverviewRulerDecoration::new(r).with_lane(OverviewRulerLane::Right).with_color(p.fg_muted)
                });
                v.decor.selected.set(lane.collect(), cx);
                let marks = found
                    .into_iter()
                    .map(|r| {
                        RangeDecoration::new(r).with_style(RangeDecorationStyle::Fill).with_color(p.identifier_read)
                    })
                    .collect();
                v.decor.writes.clear();
                v.decor.occurrences.set(marks, cx);
            })
            .ok();
        })
    };
    view.decor.put(Slot::Occurrences, task);
}
