//! What a Kotlin file sees of the other files of its project, for its colours (`paintedhl.rs`): asked of the host when
//! the file opens, when its package or imports change and when another Kotlin file does.

use crate::backend::BackendEvent;
use crate::code::edits::stamp;
use crate::edit::editor::DocView;
use crate::edit::paint::paintedhl::{Names, factory};
use gpui_kit::*;
use ide_core::IdeEvent;
use ide_host::ops::kotlin_names::kotlin_names;
use std::time::Duration;

const DELAY: Duration = Duration::from_millis(500);

#[derive(Default)]
pub struct Seen {
    names: Option<Names>,
    task: Option<Task<()>>,
    /// The package and the imports that were asked about.
    asked: Option<u64>,
}

/// What decides which names a file sees.
fn head(text: &str) -> u64 {
    let lines = text.lines().map(str::trim_start).filter(|l| l.starts_with("package ") || l.starts_with("import "));
    stamp(&lines.collect::<Vec<_>>().join("\n"))
}

/// Asks again once the text has rested (`now`: at once), unless the answer would be the same.
pub fn schedule(view: &mut DocView, now: bool, window: &mut Window, cx: &mut Context<DocView>) {
    if view.language != "kotlin" || factory("kotlin", &view.path).is_none() {
        return;
    }
    view.kotlinnames.names.get_or_insert_with(|| Names::new(&view.path));
    view.kotlinnames.task = Some(cx.spawn_in(window, async move |this, cx| {
        if !now {
            cx.background_executor().timer(DELAY).await;
        }
        let asked = this.update(cx, |v, cx| {
            let text = v.text(cx);
            let head = head(&text);
            if v.kotlinnames.asked == Some(head) {
                return None;
            }
            let path = v.path.clone();
            let found = v
                .backend
                .call_trusted(cx, move |host, w| async move { kotlin_names(&host, &w, path.into(), text).await });
            Some((head, found))
        });
        let Ok(Some((head, asked))) = asked else { return };
        // Not trusted yet, or the project closes: asked again later.
        let Ok(names) = asked.await else { return };
        this.update_in(cx, |v, window, cx| {
            v.kotlinnames.asked = Some(head);
            if v.kotlinnames.names.as_ref().is_some_and(|own| own.set(names))
                && let Some(factory) = factory("kotlin", &v.path)
            {
                v.state.update(cx, |s, cx| {
                    s.set_highlighter_factory(factory, cx);
                    // The words that are painted now don't take the colours of a server.
                    s.refresh_semantic_tokens(window, cx);
                });
            }
        })
        .ok();
    }));
}

/// Another Kotlin file came, went or changed, or the project became trusted.
pub fn on_event(view: &mut DocView, event: &BackendEvent, window: &mut Window, cx: &mut Context<DocView>) {
    let stale = match event {
        BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, .. }) => {
            let all = [created, modified, removed].into_iter().flatten();
            all.into_iter().any(|p| p.0 != view.path && p.0.extension().is_none_or(|e| e == "kt"))
        }
        BackendEvent::Ide(IdeEvent::ProjectTrustChanged { trusted: true, .. }) => true,
        _ => false,
    };
    if stale {
        view.kotlinnames.asked = None;
        schedule(view, false, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use core::prelude::v1::test;

    #[test]
    fn only_the_package_and_the_imports_decide() {
        let text = "package a\n\nimport b.c\n\nfun f() = 1\n";
        assert_eq!(super::head(text), super::head(&text.replace("= 1", "= 2")));
        assert_ne!(super::head(text), super::head(&text.replace("b.c", "b.d")));
    }
}
