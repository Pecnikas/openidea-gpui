//! Kotlin DSLs in the editor without a language server: their colours, which stay the same once one answers, the icons
//! that lead to the other side of a Koin definition or a gRPC call, and the whole paths of Ktor's routes.

use crate::common;

use common::{Rig, rig_fake_with, rig_prepared};
use gpui_kit::{Entity, Hsla, TestAppContext};
use ide_gpui::edit::editor::DocView;
use ide_gpui::edit::paint::decor;
use std::path::Path;
use std::time::Duration;

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// A trusted project with the sources of a fixture.
fn rig_of(cx: &mut TestAppContext, name: &str) -> Rig {
    let sources = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures").join(name).join("src");
    let mut rig = rig_prepared(cx, &[], false, |project| copy_dir(&sources, &project.join("src")));
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    rig.trust();
    rig
}

fn until(rig: &mut Rig, what: &str, view: &Entity<DocView>, mut done: impl FnMut(&DocView, &gpui_kit::App) -> bool) {
    let view = view.clone();
    rig.until(what, |cx| {
        cx.executor().advance_clock(Duration::from_millis(100));
        view.read_with(cx, |v, cx| done(v, cx))
    });
}

/// The row of the first line with `part`.
fn row(rig: &Rig, view: &Entity<DocView>, part: &str) -> u32 {
    let text = view.read_with(&rig.cx, |v, cx| v.text(cx));
    text.lines().position(|l| l.contains(part)).unwrap_or_else(|| panic!("{part}")) as u32
}

fn fixture(path: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures").join(path)).unwrap()
}

fn open(rig: &mut Rig, name: &str) -> Entity<DocView> {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == file))
    });
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
}

/// The colour of the part of `line` that is `word`, as the editor paints it.
fn colour(rig: &Rig, view: &Entity<DocView>, line: &str, word: &str) -> Option<Hsla> {
    view.read_with(&rig.cx, |v, cx| {
        let text = v.text(cx);
        let at = text.find(line).unwrap_or_else(|| panic!("{line}")) + line.find(word).unwrap();
        let state = v.state.read(cx);
        let runs = state.painted_styles(&(0..text.len()));
        runs.into_iter().find(|(run, _)| run.contains(&at)).and_then(|(_, style)| style.color)
    })
}

/// The colour a scheme gives to `name` in Kotlin.
fn of(rig: &mut Rig, name: &str) -> Option<Hsla> {
    use gpui_kit::component::input::HighlightStyleResolver;
    rig.cx.update(|_, cx| ide_gpui::ui::theme::highlight(cx).style_in("kotlin", name).and_then(|s| s.color))
}

#[gpui_kit::test]
fn ktor_and_koin_have_their_colours_without_a_server(cx: &mut TestAppContext) {
    let site = fixture("ktor-app/src/main/kotlin/com/example/orders/SiteRoutes.kt");
    let modules = fixture("kotlin-koin/src/main/kotlin/com/example/library/Modules.kt");
    let files = [("SiteRoutes.kt", site.as_bytes()), ("Modules.kt", modules.as_bytes())];
    let mut rig = rig_prepared(cx, &files, false, |_| {});
    let view = open(&mut rig, "SiteRoutes.kt");
    for (line, word, name) in [
        ("    routing {", "routing", "dsl.style1"),
        // No build file says which Ktor: from 3.3.2 on routes are extension functions.
        ("get(\"/health\")", "get", "function.extension"),
        ("webSocket(\"/echo\")", "webSocket", "function.extension"),
        ("swaggerUI(path", "path", "argument.named"),
        ("call.respondText(\"ok\")", "respondText", "function.suspend"),
        ("call.respondText(\"ok\")", "call", "property"),
        ("/greeting/{name?}", "{name?}", "dsl.parameter"),
        ("/greeting/{name?}", "/greeting", "string"),
    ] {
        let want = of(&mut rig, name);
        assert!(want.is_some());
        assert_eq!(colour(&rig, &view, line, word), want, "{word} of {line}");
    }
    let view = open(&mut rig, "Modules.kt");
    for (line, word, name) in [
        ("= module {", "module", "dsl.style1"),
        ("singleOf(::SystemClock)", "singleOf", "dsl.style1"),
        ("MemoryBookStore(get(), ", "get", "dsl.style1"),
        ("single<Int>(named(", "named", "function.package"),
    ] {
        let want = of(&mut rig, name);
        assert_eq!(colour(&rig, &view, line, word), want, "{word} of {line}");
    }
}

/// The functions of routes are marked as a DSL up to Ktor 3.3.1, with another marker in Ktor 2.
#[gpui_kit::test]
fn routes_have_the_colour_of_the_projects_ktor(cx: &mut TestAppContext) {
    let text = b"import io.ktor.server.routing.*\n\nfun Route.a() {\n    get(\"/{id}\") { }\n}\n";
    for (version, name) in [("2.3.13", "dsl.style2"), ("3.3.1", "dsl.style1"), ("3.3.2", "function.extension")] {
        let build = format!("dependencies {{ implementation(\"io.ktor:ktor-server-core:{version}\") }}\n");
        let files: [(&str, &[u8]); 2] = [("build.gradle.kts", build.as_bytes()), ("src/A.kt", text)];
        let mut rig = rig_prepared(cx, &files, false, |_| {});
        let view = open(&mut rig, "src/A.kt");
        let want = of(&mut rig, name);
        assert_eq!(colour(&rig, &view, "    get(", "get"), want, "{version}");
    }
}

#[gpui_kit::test]
fn the_answer_of_a_server_changes_none_of_them(cx: &mut TestAppContext) {
    // The server has a token on every `load` and `let`: on the import's other name of `get`, and on a name of the file.
    let text =
        "import io.ktor.server.routing.get as load\n\nfun Route.a() {\n    load(\"/{id}\") { }\n    let { }\n}\n";
    let (mut rig, log) = rig_fake_with(cx, &[("A.kt", text.as_bytes())], |project| {
        let languages = project.parent().unwrap().join("config/languages");
        let fake = std::fs::read_to_string(languages.join("fake.toml")).unwrap();
        let kotlin = fake.replace("id = \"fake\"", "id = \"kotlin\"\ntree-sitter = \"kotlin\"");
        std::fs::write(languages.join("kotlin.toml"), kotlin.replace("[\"fk\"]", "[\"kt\"]")).unwrap();
    });
    let view = open(&mut rig, "A.kt");
    let entry = of(&mut rig, "function.extension");
    assert_eq!(colour(&rig, &view, "    load(", "load"), entry);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.until_clocked("the tokens", |cx| state.read_with(cx, |s, _| !s.lsp().semantic_tokens_cache().is_empty()));
    assert!(common::asked_in(&log, "textDocument/semanticTokens/full") > 0);
    assert_eq!(colour(&rig, &view, "    load(", "load"), entry);
    let keyword = of(&mut rig, "keyword");
    assert_eq!(colour(&rig, &view, "    let {", "let"), keyword, "what is no word of the DSL is the server's");
}

#[gpui_kit::test]
fn koin_icons_lead_to_the_other_side(cx: &mut TestAppContext) {
    let mut rig = rig_of(cx, "kotlin-koin");
    let view = open(&mut rig, "src/main/kotlin/com/example/library/Modules.kt");
    until(&mut rig, "the icons", &view, |v, _| !v.decor.marks.koin().is_empty());
    // Each definition is asked for by another one or by the library.
    let want = ["single<Int>", "singleOf(", "single<BookStore>"].map(|part| (row(&rig, &view, part), true, 1));
    assert_eq!(view.read_with(&rig.cx, |v, _| v.decor.marks.koin()), want);

    let at = row(&rig, &view, "single<BookStore>");
    rig.cx.update(|_, cx| view.update(cx, |v, cx| assert!(decor::icon_click(v, at as usize, 0, cx))));
    let ws = rig.ws.clone();
    rig.until("the request", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with("Library.kt")))
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    until(&mut rig, "the icons of the requests", &view, |v, _| v.decor.marks.koin().len() == 2);
    // The store has a second definition, in the tests.
    let want = [(row(&rig, &view, "val books"), false, 2), (row(&rig, &view, "val notices"), false, 1)];
    assert_eq!(view.read_with(&rig.cx, |v, _| v.decor.marks.koin()), want);
}

#[gpui_kit::test]
fn a_grpc_call_and_the_method_that_serves_it_lead_to_each_other(cx: &mut TestAppContext) {
    let mut rig = rig_of(cx, "kotlin-grpc");
    let service = "src/main/kotlin/com/example/shop/ShopService.kt";
    let view = open(&mut rig, service);
    let get = row(&rig, &view, "fun getItem");
    until(&mut rig, "the icon", &view, |v, _| !v.decor.marks.rpc_at(get).is_empty());
    let (proto, at) = view.read_with(&rig.cx, |v, _| v.decor.marks.rpc_at(get)).remove(0);
    assert!(proto.ends_with("shop.proto"), "{}", proto.display());
    assert!(view.read_with(&rig.cx, |v, _| v.decor.marks.rpc_at(get + 1)).is_empty());

    let view = open(&mut rig, "src/main/proto/shop/v1/shop.proto");
    assert_eq!(at.line, row(&rig, &view, "rpc GetItem"));
    until(&mut rig, "the icon of the call", &view, |v, _| !v.decor.marks.rpc_at(at.line).is_empty());
    let (kotlin, back) = view.read_with(&rig.cx, |v, _| v.decor.marks.rpc_at(at.line)).remove(0);
    assert!(kotlin.ends_with("ShopService.kt"));
    assert_eq!(back.line, get);
    let order = row(&rig, &view, "rpc Order");
    assert!(view.read_with(&rig.cx, |v, _| v.decor.marks.rpc_at(order)).is_empty(), "nothing serves it");
    // Related Symbol goes the same way.
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_cursor_position(gpui_kit::component::input::Position::new(at.line, 6), window, cx);
        s.focus(window, cx);
    });
    rig.cx.dispatch_action(ide_gpui::code::lsp::GotoRelated);
    let ws = rig.ws.clone();
    rig.until("the method", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with("ShopService.kt")))
    });
}

#[gpui_kit::test]
fn a_grpc_call_leads_to_the_go_code_that_serves_it(cx: &mut TestAppContext) {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/go-grpc-app");
    let mut rig = rig_prepared(cx, &[], false, |project| copy_dir(&fixture, project));
    rig.trust();
    let view = open(&mut rig, "api/library/v1/library.proto");
    let [service, get, list] = ["service Library", "rpc GetBook", "rpc ListBooks"].map(|part| row(&rig, &view, part));
    until(&mut rig, "the icon", &view, |v, _| !v.decor.marks.rpc_at(get).is_empty());
    let at = |rig: &Rig, line| view.read_with(&rig.cx, |v, _| v.decor.marks.rpc_at(line));
    assert!(at(&rig, get)[0].0.ends_with("internal/server/book.go"));
    assert!(at(&rig, service)[0].0.ends_with("internal/server/server.go"));
    assert_eq!(at(&rig, list), [], "it is not implemented yet");
}

#[gpui_kit::test]
fn names_of_other_files_and_smart_casts_have_their_colours(cx: &mut TestAppContext) {
    let app = "package shop\n\nfun show(order: Any) {\n    if (order is Order) print(order.note)\n    render(Kind.PAPER, LIMIT)\n}\n";
    let types = "package shop\n\nconst val LIMIT = 1\nclass Order(val note: String)\nenum class Kind { PAPER }\nfun render(a: Any, b: Any) {}\n";
    let files = [("src/App.kt", app.as_bytes()), ("src/Types.kt", types.as_bytes())];
    let mut rig = rig_prepared(cx, &files, false, |_| {});
    rig.trust();
    let view = open(&mut rig, "src/App.kt");
    let call = of(&mut rig, "function.package");
    let state = view.clone();
    rig.until_clocked("the names of the other file", |cx| {
        state.read_with(cx, |v, cx| {
            let (state, text) = (v.state.read(cx), v.text(cx));
            let at = text.find("render(").unwrap();
            let runs = state.painted_styles(&(0..text.len()));
            runs.into_iter().any(|(run, style)| run.contains(&at) && style.color == call)
        })
    });
    for (word, name) in [("PAPER", "constant"), ("LIMIT", "property.package")] {
        let want = of(&mut rig, name);
        assert_eq!(colour(&rig, &view, "    render(Kind.PAPER, LIMIT)", word), want, "{word}");
    }
    let cast = view.read_with(&rig.cx, |v, cx| {
        let text = v.text(cx);
        let at = text.find("order.note").unwrap();
        let runs = v.state.read(cx).painted_styles(&(0..text.len()));
        runs.into_iter().find(|(run, _)| run.contains(&at)).and_then(|(_, style)| style.background_color)
    });
    assert!(cast.is_some());
}

#[gpui_kit::test]
fn a_missing_koin_definition_is_marked_until_it_is_there(cx: &mut TestAppContext) {
    let mut rig = rig_of(cx, "kotlin-koin");
    let view = open(&mut rig, "src/main/kotlin/com/example/library/Modules.kt");
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let marks = |v: &DocView, cx: &gpui_kit::App| {
        let found = intel.read(cx).diagnostics_for(&v.path);
        let koin = found.into_iter().filter(|d| d.source.as_deref() == Some("Koin"));
        koin.map(|d| (d.range.start.line, d.message)).collect::<Vec<_>>()
    };
    until(&mut rig, "the icons", &view, |v, _| !v.decor.marks.koin().is_empty());
    assert_eq!(view.read_with(&rig.cx, |v, cx| marks(v, cx)), []);
    let line = "    singleOf(::SystemClock) { bind<Clock>() }\n";
    let at = view.read_with(&rig.cx, |v, cx| v.text(cx)).find(line).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let edit = |rig: &mut Rig, range: std::ops::Range<usize>, text: &str| {
        let change = [(range, text.to_owned())];
        state.update_in(&mut rig.cx, |s, window, cx| s.replace_text_in_ranges(&change, window, cx));
    };
    edit(&mut rig, at..at + line.len(), "");
    until(&mut rig, "the warning", &view, |v, cx| !marks(v, cx).is_empty());
    let store = row(&rig, &view, "MemoryBookStore(get()");
    assert_eq!(view.read_with(&rig.cx, |v, cx| marks(v, cx)), [(store, "No Koin definition of 'Clock'".to_owned())]);
    edit(&mut rig, at..at, line);
    until(&mut rig, "no warning", &view, |v, cx| marks(v, cx).is_empty());
}

#[gpui_kit::test]
fn routes_show_their_whole_path_and_stand_in_the_structure(cx: &mut TestAppContext) {
    let mut rig = rig_of(cx, "ktor-app");
    let view = open(&mut rig, "src/main/kotlin/com/example/orders/OrderRoutes.kt");
    let hints = |v: &DocView, cx: &gpui_kit::App| {
        let state = v.state.read(cx);
        let row = |offset: usize| state.text().to_string()[..offset].matches('\n').count() as u32;
        state.inlay_hints().iter().map(|h| (row(h.offset), h.label.trim().to_owned())).collect::<Vec<_>>()
    };
    until(&mut rig, "the paths", &view, |v, cx| !hints(v, cx).is_empty());
    let want = [
        (row(&rig, &view, "            get {"), "/api/v1/orders"),
        (row(&rig, &view, "post {"), "/api/v1/orders"),
        (row(&rig, &view, "delete("), "/api/v1/orders/{id}"),
        (row(&rig, &view, "    get(\"/{id}\")"), "/api/v1/orders/{id}, /legacy/orders/{id}"),
    ];
    let found = view.read_with(&rig.cx, |v, cx| hints(v, cx));
    assert_eq!(found.iter().map(|(row, label)| (*row, label.as_str())).collect::<Vec<_>>(), want);
    until(&mut rig, "the structure", &view, |v, _| v.decor.outline.len() > 1);
    let names = view.read_with(&rig.cx, |v, _| {
        (0..v.decor.outline.len()).map(|i| v.decor.outline.node(i).name.clone()).collect::<Vec<_>>()
    });
    let want = ["configureOrderRouting", "route Paths.ORDERS", "GET", "POST", "DELETE /{id}", "route /legacy/orders"];
    assert_eq!(names[..want.len()], want);
}
