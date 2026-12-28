//! Auto-Refresh of a table: its rows are read again at an interval while its tab is in front.

use super::*;
use crate::ctxpop::{self, Row as MenuRow};
use std::time::Duration;

/// The intervals offered, in seconds; 0 is off.
const INTERVALS: [u32; 6] = [0, 5, 10, 30, 60, 300];
/// The longest interval that can be typed: about 24 days.
const LONGEST: u32 = (i32::MAX / 1000) as u32;
const CUSTOM: usize = 100;
const PAUSED: usize = 101;

#[derive(Default)]
pub(super) struct AutoRefresh {
    /// Seconds between two reloads, counted from the end of the last one; 0 while it is off.
    pub seconds: u32,
    /// By the user, or because a load failed or was cancelled, or the source was disconnected.
    pub paused: bool,
    timer: Option<Task<()>>,
    menu: Option<Point<Pixels>>,
    /// Whether the tab was drawn since the last reload: a tab in the background waits.
    pub shown: bool,
}

impl AutoRefresh {
    pub fn pause(&mut self) {
        self.paused = self.seconds > 0;
        self.timer = None;
    }
}

/// The custom interval typed as `text`: a whole number of seconds, at least 1.
fn parse_seconds(text: &str) -> Option<u32> {
    text.trim().parse().ok().filter(|s| (1..=LONGEST).contains(s) && !text.contains('+'))
}

fn label(seconds: u32) -> String {
    match seconds {
        0 => locale::text("Disabled").into(),
        1 => locale::text("1 second").into(),
        60 => locale::text("1 minute").into(),
        s if s % 60 == 0 => locale::message("{minutes} minutes", "minutes", &(s / 60).to_string()),
        s => locale::message("{seconds} seconds", "seconds", &s.to_string()),
    }
}

impl TableView {
    /// The interval of Auto-Refresh in seconds, 0 when it is off, and whether it is paused.
    pub fn auto_refresh(&self) -> (u32, bool) {
        (self.auto.seconds, self.auto.paused)
    }

    /// Sets the interval, which also resumes it; 0 turns it off.
    pub fn set_auto_refresh(&mut self, seconds: u32, cx: &mut Context<Self>) {
        (self.auto.seconds, self.auto.paused) = (seconds, false);
        self.schedule_refresh(cx);
        cx.notify();
    }

    /// Counts the interval from now on.
    pub(super) fn schedule_refresh(&mut self, cx: &mut Context<Self>) {
        self.auto.timer = None;
        if self.auto.seconds == 0 || self.auto.paused || self.loading {
            return;
        }
        let wait = Duration::from_secs(self.auto.seconds.into());
        self.auto.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |this, cx| this.refresh_due(cx)).ok();
        }));
    }

    fn refresh_due(&mut self, cx: &mut Context<Self>) {
        // The end of the load counts the next interval.
        if self.loading {
            return;
        }
        // A reload would connect the source again.
        let connected = ops::db::db_connected(&self.backend.host, &self.backend.window)
            .is_ok_and(|ids| ids.contains(&self.source.id));
        if !connected {
            self.auto.pause();
            return cx.notify();
        }
        // An open menu or question acts on the rows it was opened on, and a value being typed is not in them yet.
        let grid = self.grid.read(cx);
        let held = !self.auto.shown
            || grid.is_editing()
            || grid.menu_open()
            || self.writing > 0
            || self.auto.menu.is_some()
            || self.deleting.is_some()
            || self.filter.menu_open()
            || self.nav.busy()
            || self.overlay.read(cx).is_open();
        if held {
            return self.schedule_refresh(cx);
        }
        self.auto.shown = false;
        self.reload(cx);
    }

    /// Auto-Refresh: opens the menu of intervals.
    pub(super) fn open_auto_refresh(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.auto.menu = Some(at);
        cx.notify();
    }

    pub(super) fn auto_refresh_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let (seconds, paused) = self.auto_refresh();
        let title = match (seconds, paused) {
            (0, _) => locale::text("Auto-Refresh").to_string(),
            (s, false) => locale::message("Auto-Refresh: {interval}", "interval", &label(s)),
            (s, true) => locale::message("Auto-Refresh: {interval} (paused)", "interval", &label(s)),
        };
        let dot = if paused { p.warning } else { p.success };
        grid::tool_button_labelled("db-auto-refresh", "clock", title, cx)
            .relative()
            .when(seconds > 0, |d| {
                d.bg(p.stripe_selected)
                    .child(div().absolute().top(px(3.)).right(px(3.)).size(px(6.)).rounded_full().bg(dot))
            })
            .on_click(cx.listener(|this, e: &ClickEvent, _, cx| this.open_auto_refresh(e.position(), cx)))
    }

    pub(super) fn auto_refresh_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let at = self.auto.menu?;
        let current = self.auto.seconds;
        let mut intervals = INTERVALS.to_vec();
        // A custom interval is listed among the others while it is the chosen one.
        if !intervals.contains(&current) {
            intervals.push(current);
            intervals.sort_unstable();
        }
        let mut rows = Vec::new();
        if current > 0 {
            rows.extend([MenuRow::item(PAUSED, "Paused").active(self.auto.paused), MenuRow::Sep]);
        }
        rows.extend(intervals.iter().enumerate().map(|(i, s)| MenuRow::item(i, label(*s)).active(*s == current)));
        rows.extend([MenuRow::Sep, MenuRow::item(CUSTOM, "Custom\u{2026}")]);
        let (pick, close) = (cx.entity(), cx.entity());
        let menu = ctxpop::menu(
            "db-auto-refresh-menu",
            at,
            &rows,
            move |i| {
                let (view, seconds) = (pick.clone(), intervals.get(i).copied());
                Box::new(move |_, window, cx| {
                    view.update(cx, |this, cx| {
                        this.auto.menu = None;
                        this.grid.update(cx, |g, cx| g.focus(window, cx));
                        match (i, seconds) {
                            (PAUSED, _) if this.auto.paused => this.set_auto_refresh(this.auto.seconds, cx),
                            (PAUSED, _) => this.auto.pause(),
                            (_, Some(seconds)) => this.set_auto_refresh(seconds, cx),
                            _ => this.ask_interval(window, cx),
                        }
                        cx.notify();
                    })
                })
            },
            move |_, cx| {
                close.update(cx, |this, cx| {
                    this.auto.menu = None;
                    cx.notify()
                })
            },
            cx,
        );
        Some(menu.into_any_element())
    }

    fn ask_interval(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity();
        let set = move |text: Option<String>, _: &mut Window, cx: &mut App| {
            view.update(cx, |this, cx| match parse_seconds(&text.unwrap_or_default()) {
                Some(seconds) => this.set_auto_refresh(seconds, cx),
                None => {
                    let why = locale::message(
                        "Enter a whole number of seconds from 1 to {max}.",
                        "max",
                        &LONGEST.to_string(),
                    );
                    this.overlay.clone().update(cx, |o, cx| o.notify(Level::Error, why, cx));
                }
            })
        };
        let prompt = Prompt {
            title: "Custom Update Interval".into(),
            body: locale::text("Update interval in seconds").into(),
            input: Some(if self.auto.seconds > 0 { self.auto.seconds.to_string() } else { String::new() }),
            choices: vec![Choice::new("OK", set).primary(), Choice::cancel()],
        };
        self.overlay.clone().update(cx, |o, cx| o.ask(prompt, window, cx));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn an_interval_is_a_whole_number_of_seconds() {
        assert_eq!(parse_seconds(" 45 "), Some(45));
        for text in ["", "0", "-5", "+5", "1.5", "5s", "99999999999"] {
            assert_eq!(parse_seconds(text), None, "{text:?}");
        }
        assert_eq!([0, 1, 5, 60, 90, 300].map(label), [
            "Disabled",
            "1 second",
            "5 seconds",
            "1 minute",
            "90 seconds",
            "5 minutes"
        ]);
    }
}
