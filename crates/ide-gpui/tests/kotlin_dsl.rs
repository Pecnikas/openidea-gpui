//! The colours of Kotlin DSLs in the editor: there without a language server, and the same once one answers.

mod common;

use common::{Rig, rig_fake_with, rig_prepared};
use gpui_kit::{Entity, Hsla, TestAppContext};
use ide_gpui::editor::DocView;
use std::path::Path;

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
    rig.cx.update(|_, cx| ide_gpui::theme::highlight(cx).style_in("kotlin", name).and_then(|s| s.color))
}

#[gpui_kit::test]
fn ktor_and_koin_have_their_colours_without_a_server(cx: &mut TestAppContext) {
    let site = fixture("ktor-app/src/main/kotlin/com/example/orders/SiteRoutes.kt");
    let modules = fixture("kotlin-koin/src/main/kotlin/com/example/library/Modules.kt");
    let files = [("SiteRoutes.kt", site.as_bytes()), ("Modules.kt", modules.as_bytes())];
    let mut rig = rig_prepared(cx, &files, false, |_| {});
    let view = open(&mut rig, "SiteRoutes.kt");
    for (line, word, name) in [
        ("    routing {", "routing", "dsl.structure"),
        ("get(\"/health\")", "get", "dsl.entry"),
        ("webSocket(\"/echo\")", "webSocket", "dsl.entry"),
        ("staticResources(", "staticResources", "dsl.entry"),
        ("swaggerUI(path", "swaggerUI", "dsl.entry"),
        ("call.respondText(\"ok\")", "respondText", "dsl.call"),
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
        ("= module {", "module", "dsl.structure"),
        ("singleOf(::SystemClock)", "singleOf", "dsl.entry"),
        ("single<BookStore>", "single", "dsl.entry"),
        ("MemoryBookStore(get(), ", "get", "dsl.call"),
        ("single<Int>(named(", "named", "dsl.name"),
    ] {
        let want = of(&mut rig, name);
        assert_eq!(colour(&rig, &view, line, word), want, "{word} of {line}");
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
    let entry = of(&mut rig, "dsl.entry");
    assert_eq!(colour(&rig, &view, "    load(", "load"), entry);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.until_clocked("the tokens", |cx| state.read_with(cx, |s, _| !s.lsp().semantic_tokens_cache().is_empty()));
    assert!(common::asked_in(&log, "textDocument/semanticTokens/full") > 0);
    assert_eq!(colour(&rig, &view, "    load(", "load"), entry);
    let keyword = of(&mut rig, "keyword");
    assert_eq!(colour(&rig, &view, "    let {", "let"), keyword, "what is no word of the DSL is the server's");
}
