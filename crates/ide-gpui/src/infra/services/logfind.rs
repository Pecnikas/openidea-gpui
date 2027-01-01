//! Find in Log of a container: the bar above the log, its matches and the one gone to.

use super::ServicesPanel;
use crate::edit::find::icon_button;
use crate::navigate::quick::QuickClose;
use crate::ui::theme::{self, metrics};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;
use ide_docker::DockerLogLine;
use std::ops::Range;

actions!(services, [FindInLog]);

/// The query and the options. They stay when the bar closes and when another log is shown.
#[derive(Clone, Default, PartialEq)]
struct Query {
    text: String,
    case: bool,
    word: bool,
    regex: bool,
}

impl Query {
    /// `None` without a query, `Err` for a bad regular expression.
    fn compile(&self) -> Option<Result<regex::Regex, regex::Error>> {
        let source = if self.regex { self.text.clone() } else { regex::escape(&self.text) };
        (!self.text.is_empty()).then(|| regex::RegexBuilder::new(&source).case_insensitive(!self.case).build())
    }

    fn matches(&self, pattern: &regex::Regex, text: &str) -> Vec<Range<usize>> {
        let letter = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        let whole =
            |r: &Range<usize>| !letter(text[..r.start].chars().next_back()) && !letter(text[r.end..].chars().next());
        let found = pattern.find_iter(text).map(|m| m.range());
        found.filter(|r| !r.is_empty() && (!self.word || whole(r))).collect()
    }
}

#[derive(Default)]
pub(super) struct LogFind {
    input: Option<(Entity<InputState>, Subscription)>,
    open: bool,
    query: Query,
    invalid: bool,
    /// The matches: line of the log, bytes in it.
    found: Vec<(usize, Range<usize>)>,
    current: usize,
}

impl LogFind {
    /// The matches in `line`, and whether each is the current one.
    pub(super) fn marks(&self, line: usize) -> impl Iterator<Item = (Range<usize>, bool)> + '_ {
        let from = self.found.partition_point(|(l, _)| *l < line);
        let here = self.found[from..].iter().take_while(move |(l, _)| *l == line);
        here.enumerate().map(move |(i, (_, r))| (r.clone(), from + i == self.current))
    }

    /// Adds the matches of the lines from `from` on, after the first `dropped` lines left the log.
    pub(super) fn grown(&mut self, lines: &[DockerLogLine], from: usize, dropped: usize) {
        if !self.open {
            return;
        }
        let gone = self.found.partition_point(|(l, _)| *l < dropped);
        self.found.drain(..gone);
        // The match gone to, or the next one once its line left the log.
        self.current = self.current.saturating_sub(gone);
        self.found.iter_mut().for_each(|(l, _)| *l -= dropped);
        self.scan(lines, from.saturating_sub(dropped));
    }

    fn scan(&mut self, lines: &[DockerLogLine], from: usize) {
        let pattern = self.query.compile();
        self.invalid = matches!(pattern, Some(Err(_)));
        let Some(Ok(pattern)) = pattern else { return };
        for (i, line) in lines.iter().enumerate().skip(from) {
            self.found.extend(self.query.matches(&pattern, &line.text).into_iter().map(|r| (i, r)));
        }
    }

    fn status(&self) -> String {
        if self.invalid {
            crate::app::locale::text("Bad regex").to_string()
        } else if self.query.text.is_empty() {
            String::new()
        } else if self.found.is_empty() {
            crate::app::locale::text("0 results").to_string()
        } else {
            format!("{}/{}", self.current + 1, self.found.len())
        }
    }
}

impl ServicesPanel {
    /// The counter of the bar while it is open.
    pub fn log_find_status(&self) -> Option<String> {
        self.find.open.then(|| self.find.status())
    }

    /// Opens the bar, or goes back to its field.
    pub fn find_in_log(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shown_log().is_none() {
            return;
        }
        if self.find.input.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(crate::app::locale::text("Find")));
            let events = cx.subscribe_in(&input, window, |this, input, event: &InputEvent, _, cx| match event {
                InputEvent::Change => {
                    let text = input.read(cx).value().to_string();
                    this.set_query(|q| q.text = text, cx);
                }
                InputEvent::PressEnter { shift, .. } => this.step_match(!*shift, cx),
                _ => {}
            });
            self.find.input = Some((input, events));
        }
        if !self.find.open {
            self.find.open = true;
            self.find_again(cx);
        }
        if let Some((input, _)) = &self.find.input {
            input.update(cx, |i, cx| {
                i.focus(window, cx);
                i.select_all(window, cx);
            });
        }
    }

    pub fn close_log_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find.open = false;
        self.find.found.clear();
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn set_query(&mut self, change: impl FnOnce(&mut Query), cx: &mut Context<Self>) {
        let before = self.find.query.clone();
        change(&mut self.find.query);
        if self.find.query != before {
            self.find_again(cx);
        }
    }

    /// Looks through the whole log, from its first match.
    pub(super) fn find_again(&mut self, cx: &mut Context<Self>) {
        self.find.found.clear();
        self.find.current = 0;
        if let Some((_, lines)) = self.log.as_ref().filter(|_| self.find.open) {
            self.find.scan(lines, 0);
        }
        self.show_match(cx);
    }

    pub fn step_match(&mut self, forward: bool, cx: &mut Context<Self>) {
        let n = self.find.found.len();
        if n > 0 {
            self.find.current = (self.find.current + if forward { 1 } else { n - 1 }) % n;
            self.show_match(cx);
        }
    }

    fn show_match(&mut self, cx: &mut Context<Self>) {
        if let Some((line, _)) = self.find.found.get(self.find.current) {
            self.follow_end = false;
            self.log_scroll.scroll_to_item(*line);
        }
        cx.notify();
    }

    pub(super) fn find_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (input, _) = self.find.input.as_ref().filter(|_| self.find.open)?;
        let p = *theme::palette(cx);
        let q = &self.find.query;
        let none = self.find.invalid || (!q.text.is_empty() && self.find.found.is_empty());
        let tip = |text: &'static str| crate::app::locale::text(text).to_string();
        let button = |id: &'static str, icon: &'static str, text: &'static str, on: bool, cx: &App| {
            icon_button(id, icon, tip(text), on, cx).debug_selector(move || id.to_owned())
        };
        Some(
            div()
                .key_context("FindBar")
                // A button of the bar leaves the keyboard in the field.
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .debug_selector(|| "svc-log-find".into())
                .on_action(cx.listener(|this, _: &QuickClose, window, cx| this.close_log_find(window, cx)))
                .flex_none()
                .flex()
                .items_center()
                .gap_1()
                .p_1()
                .border_b_1()
                .border_color(p.border)
                .text_size(metrics::fs_ui())
                .child(div().flex_1().min_w(px(80.)).child(Input::new(input)))
                .child(
                    button("svc-log-case", "case", "Match Case", q.case, cx)
                        .on_click(cx.listener(|this, _, _, cx| this.set_query(|q| q.case = !q.case, cx))),
                )
                .child(
                    button("svc-log-word", "word", "Words", q.word, cx)
                        .on_click(cx.listener(|this, _, _, cx| this.set_query(|q| q.word = !q.word, cx))),
                )
                .child(
                    button("svc-log-regex", "regex", "Regex", q.regex, cx)
                        .on_click(cx.listener(|this, _, _, cx| this.set_query(|q| q.regex = !q.regex, cx))),
                )
                .child(div().flex_none().text_color(if none { p.danger } else { p.fg_muted }).child(self.find.status()))
                .child(
                    button("svc-log-prev", "arrow-up", "Previous Occurrence", false, cx)
                        .on_click(cx.listener(|this, _, _, cx| this.step_match(false, cx))),
                )
                .child(
                    button("svc-log-next", "arrow-down", "Next Occurrence", false, cx)
                        .on_click(cx.listener(|this, _, _, cx| this.step_match(true, cx))),
                )
                .child(
                    button("svc-log-close", "close", "Close", false, cx)
                        .on_click(cx.listener(|this, _, window, cx| this.close_log_find(window, cx))),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn log(lines: &[&str]) -> Vec<DockerLogLine> {
        lines.iter().map(|t| DockerLogLine { text: (*t).into(), stderr: false }).collect()
    }

    #[test]
    fn the_match_gone_to_stays_while_old_lines_leave_the_log() {
        let mut find =
            LogFind { open: true, query: Query { text: "err".into(), ..Default::default() }, ..Default::default() };
        let mut lines = log(&["Err 1", "ok", "err 2", "stderr"]);
        find.scan(&lines, 0);
        assert_eq!(find.found, [(0, 0..3), (2, 0..3), (3, 3..6)]);
        find.current = 1;
        lines.extend(log(&["new err"]));
        lines.drain(..1);
        find.grown(&lines, 4, 1);
        assert_eq!(find.found, [(1, 0..3), (2, 3..6), (3, 4..7)]);
        assert_eq!(find.status(), "1/3");
        assert_eq!(find.marks(1).collect::<Vec<_>>(), [(0..3, true)]);
        lines.drain(..2);
        find.grown(&lines, 4, 2);
        assert_eq!(find.status(), "1/2", "its line left: the next one");
    }

    #[test]
    fn words_case_and_regular_expressions() {
        let ranges = |q: Query, text: &str| -> Vec<_> {
            q.matches(&q.compile().unwrap().unwrap(), text).into_iter().map(|r| (r.start, r.end)).collect()
        };
        let q = |text: &str| Query { text: text.into(), ..Default::default() };
        assert_eq!(ranges(q("a.b"), "A.B axb"), [(0, 3)]);
        assert_eq!(ranges(Query { case: true, ..q("a") }, "A a"), [(2, 3)]);
        assert_eq!(ranges(Query { word: true, ..q("err") }, "stderr err éerr"), [(7, 10)]);
        assert_eq!(ranges(Query { regex: true, ..q("x*") }, "axx"), [(1, 3)], "empty matches are none");
        assert!(Query { regex: true, ..q("(") }.compile().unwrap().is_err());
    }
}
