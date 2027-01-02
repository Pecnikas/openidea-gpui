//! Dependencies that Koin will not find (`ide_host::ops::koin`): marked while typing, without the language server.
//! Koin itself says so only when the program asks for them.

use crate::app::locale::messages;
use crate::backend::BackendEvent;
use crate::code::edits::stamp;
use crate::edit::editor::DocView;
use gpui_kit::*;
use ide_core::{Diagnostic, IdeEvent, Severity};
use ide_host::ops::koin::{KoinProblem, koin_problems};
use std::path::Path;
use std::time::Duration;

/// The other files are read again after an edit, so it waits longer than the checks of the text alone.
const DELAY: Duration = Duration::from_millis(500);
/// The producer of the problems, as the inspection profile names it.
pub const PRODUCER: &str = "koin-missing-definition";

#[derive(Default)]
pub struct Check {
    task: Option<Task<()>>,
    marked: bool,
}

fn applies(view: &DocView, text: &str) -> bool {
    let library = view.path.to_str().is_some_and(ide_core::is_virtual_uri);
    view.language == "kotlin" && !view.read_only && !library && text.contains("org.koin")
}

fn message(problem: &KoinProblem) -> String {
    let KoinProblem { wanted, needed_by, only_in, .. } = problem;
    let values = [("type", wanted.as_str()), ("class", needed_by.as_deref().unwrap_or_default())];
    let scope = ("scope", only_in.as_deref().unwrap_or_default());
    match (needed_by, only_in) {
        (None, None) => messages("No Koin definition of '{type}'", &values[..1]),
        (Some(_), None) => messages("No Koin definition of '{type}', which '{class}' needs", &values),
        (None, Some(_)) => messages("Koin defines '{type}' only in the scope '{scope}'", &[values[0], scope]),
        (Some(_), Some(_)) => messages(
            "Koin defines '{type}', which '{class}' needs, only in the scope '{scope}'",
            &[values[0], values[1], scope],
        ),
    }
}

/// Checks the file again once its text has rested (`now`: at once).
pub fn schedule(view: &mut DocView, now: bool, cx: &mut Context<DocView>) {
    if view.language != "kotlin" {
        return;
    }
    view.koinmissing.task = Some(cx.spawn(async move |this, cx| {
        if !now {
            cx.background_executor().timer(DELAY).await;
        }
        let asked = this.update(cx, |v, cx| {
            let text = v.text(cx);
            let (of, path) = (stamp(&text), v.path.clone());
            let found = applies(v, &text).then(|| {
                v.backend
                    .call_trusted(cx, move |host, w| async move { koin_problems(&host, &w, path.into(), text).await })
            });
            (of, found)
        });
        let Ok((of, asked)) = asked else { return };
        let found = match asked {
            Some(asked) => asked.await.unwrap_or_default(),
            None => Vec::new(),
        };
        this.update(cx, |v, cx| {
            if stamp(&v.text(cx)) == of && (v.koinmissing.marked || !found.is_empty()) {
                publish(v, &found, cx);
            }
        })
        .ok();
    }));
}

fn publish(view: &mut DocView, found: &[KoinProblem], cx: &mut Context<DocView>) {
    view.koinmissing.marked = !found.is_empty();
    let problem = |p: &KoinProblem| Diagnostic {
        range: p.range,
        severity: Severity::Warning,
        message: message(p),
        source: Some("Koin".into()),
        code: None,
        unnecessary: false,
        deprecated: false,
        server: None,
    };
    let problems = found.iter().map(problem).collect();
    let path = view.path.clone();
    view.intel.clone().update(cx, |i, cx| i.publish(path, PRODUCER, problems, cx));
}

/// Another Kotlin file changed, which may define what is missing here, or the project became trusted.
pub fn on_event(view: &mut DocView, event: &BackendEvent, cx: &mut Context<DocView>) {
    let stale = match event {
        BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, .. }) => {
            let kotlin = |p: &Path| p.extension().is_some_and(|e| e == "kt");
            [created, modified, removed].into_iter().flatten().any(|p| kotlin(p))
        }
        BackendEvent::Ide(IdeEvent::ProjectTrustChanged { trusted: true, .. }) => true,
        _ => false,
    };
    if stale {
        schedule(view, false, cx);
    }
}
