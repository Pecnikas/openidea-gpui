//! Gutter marks of frameworks: routes, requests, links between definitions.

use super::*;

/// The gutter icon group of `editor.gutterIconsDisabled` for request mappings.
pub const SPRING_REQUESTS: &str = "springRequests";

/// The group for Axum routes.
pub const AXUM_ROUTES: &str = "axumRoutes";

/// The group for Koin definitions and the places that ask for them.
pub const KOIN_LINKS: &str = "koinLinks";

/// The group for the routes of Python's web frameworks.
pub const PYTHON_ROUTES: &str = "pythonRoutes";

/// The group for Ktor routes.
pub const KTOR_ROUTES: &str = "ktorRoutes";

/// A framework whose endpoints have icons, their group and words of the files that may declare some.
type EndpointIcons = (&'static str, &'static str, &'static [&'static str]);

const SPRING_ICONS: EndpointIcons = ("Spring", SPRING_REQUESTS, &["Mapping"]);

const AXUM_ICONS: EndpointIcons = ("Axum", AXUM_ROUTES, &["route", "nest"]);

const KTOR_ICONS: EndpointIcons = ("Ktor", KTOR_ROUTES, &["io.ktor.server", "io.ktor.routing"]);

const PYTHON_ICONS: &[EndpointIcons] = &[
    ("FastAPI", PYTHON_ROUTES, &["fastapi"]),
    ("Starlette", PYTHON_ROUTES, &["starlette"]),
    ("Flask", PYTHON_ROUTES, &["flask"]),
    ("Django", PYTHON_ROUTES, &["django", "rest_framework"]),
];

/// The request mappings of a Spring source or the routes of a Ktor, an Axum or a Python one, as the project's endpoint list has them: that list follows the saved
/// files, so a mapping being typed gets its icon when the file is saved.
pub(super) fn endpoints_later(view: &mut DocView, delay: Duration, cx: &mut Context<DocView>) {
    let kinds: &[EndpointIcons] = match view.path.extension().and_then(|e| e.to_str()) {
        Some("java") => &[SPRING_ICONS],
        Some("kt") => &[SPRING_ICONS, KTOR_ICONS],
        Some("rs") => &[AXUM_ICONS],
        Some("py") => PYTHON_ICONS,
        _ => return,
    };
    let editor = view.backend.effective().editor;
    let text = view.state.read(cx).text().to_string();
    let shown = kinds.iter().filter(|(_, group, words)| {
        let on = editor.show_gutter_icons && !editor.gutter_icons_disabled.iter().any(|g| g == group);
        on && words.iter().any(|w| text.contains(w))
    });
    let frameworks: Vec<&str> = shown.map(|(framework, ..)| *framework).collect();
    if frameworks.is_empty() {
        view.decor.tasks[Slot::Endpoints as usize] = None;
        if !view.decor.marks.endpoints.borrow().is_empty() {
            view.decor.marks.most.take();
            view.decor.marks.endpoints.borrow_mut().clear();
            view.state.update(cx, |_, cx| cx.notify());
        }
        return;
    }
    let path = view.path.clone();
    let task = fetch(
        cx,
        delay,
        true,
        |_, _| (),
        |host, w, _, ()| async move { ide_host::ops::routes::routes_list(&host, &w).await },
        move |v, found, cx| {
            let Some(mut found) = found else { return };
            found.retain(|e| frameworks.contains(&e.framework.as_str()));
            let mut marks: Vec<Mark> = Vec::new();
            let found = crate::http::endpoints::of_file(found, &path);
            let ktor = found.iter().filter(|(_, e)| e.framework == "Ktor");
            let urls: Vec<(u32, String)> = ktor.map(|(row, e)| (*row, e.url.clone())).collect();
            for (row, endpoint) in found {
                // One mapping of several methods or paths is one icon.
                if marks.last().is_none_or(|m| m.row != row) {
                    marks.push(Mark { row, kind: MarkKind::Endpoint(Box::new(endpoint)) });
                }
            }
            v.decor.marks.most.take();
            *v.decor.marks.endpoints.borrow_mut() = marks;
            crate::lang::jvm::kotlin::routehints::refresh(v, urls, cx);
            v.state.update(cx, |_, cx| cx.notify());
        },
    );
    view.decor.put(Slot::Endpoints, task);
}

/// The icons that lead to other files of a Kotlin DSL: Koin's (`koin_later`) and those of gRPC (`rpc_later`).
pub(super) fn links_later(view: &mut DocView, delay: Duration, cx: &mut Context<DocView>) {
    koin_later(view, delay, cx);
    rpc_later(view, delay, cx);
}

fn rpc_later(view: &mut DocView, delay: Duration, cx: &mut Context<DocView>) {
    let proto = view.path.extension().is_some_and(|e| e == "proto");
    if !proto && view.language != "kotlin" {
        return;
    }
    let set = |v: &mut DocView, marks: Vec<Mark>, cx: &mut Context<DocView>| {
        if marks.is_empty() && v.decor.marks.rpc.borrow().is_empty() {
            return;
        }
        v.decor.marks.most.take();
        *v.decor.marks.rpc.borrow_mut() = marks;
        v.state.update(cx, |_, cx| cx.notify());
    };
    let text = view.state.read(cx).text().to_string();
    if !view.backend.effective().editor.show_gutter_icons || !proto && !text.contains("ImplBase") {
        view.decor.tasks[Slot::Rpc as usize] = None;
        return set(view, Vec::new(), cx);
    }
    let path = view.path.clone();
    let task = fetch(
        cx,
        delay,
        true,
        |v, cx| v.state.read(cx).text().to_string(),
        move |host, w, _, text| async move {
            ide_host::ops::kotlin_grpc::kotlin_grpc_links(&host, &w, path.into(), text).await
        },
        move |v, found, cx| {
            let Some(found) = found else { return };
            let mark = |l: ide_host::ops::kotlin_grpc::RpcLink| {
                let places = l.places.iter().map(|p| (p.path.to_path_buf(), p.range.start)).collect();
                let kind = if proto { MarkKind::Implemented(places) } else { MarkKind::Overrides(places) };
                Mark { row: l.line, kind }
            };
            set(v, found.into_iter().map(mark).collect(), cx);
        },
    );
    view.decor.put(Slot::Rpc, task);
}

/// The icons of Koin definitions and requests whose other side is in the project, from the text as it is now.
fn koin_later(view: &mut DocView, delay: Duration, cx: &mut Context<DocView>) {
    if view.language != "kotlin" {
        return;
    }
    let editor = view.backend.effective().editor;
    let on = editor.show_gutter_icons && !editor.gutter_icons_disabled.iter().any(|g| g == KOIN_LINKS);
    let text = view.state.read(cx).text().to_string();
    if !on || !text.contains("org.koin") {
        view.decor.tasks[Slot::Koin as usize] = None;
        set_koin(view, Vec::new(), cx);
        return;
    }
    let path = view.path.clone();
    let task = fetch(
        cx,
        delay,
        true,
        |v, cx| v.state.read(cx).text().to_string(),
        move |host, w, _, text| async move { ide_host::ops::koin::koin_links(&host, &w, path.into(), text).await },
        |v, found, cx| {
            let Some(found) = found else { return };
            let mark = |l: ide_host::ops::koin::KoinLink| Mark {
                row: l.line,
                kind: MarkKind::Koin { defines: l.defines, places: l.places },
            };
            set_koin(v, found.into_iter().map(mark).collect(), cx);
        },
    );
    view.decor.put(Slot::Koin, task);
}
