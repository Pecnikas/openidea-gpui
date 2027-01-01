//! The Settings window: Cmd+, opens it, the search goes to a page, Apply writes `settings.toml` and
//! the live IDE follows, Reset drops the edits not applied yet, and other features add pages.

use crate::common;

use gpui_kit::TestAppContext;
use gpui_kit::component::WindowExt as _;
use ide_gpui::config::settings::{self, Draft, Opt, PageScope, PageSpec, Section, SettingsView};
use serde_json::json;

fn open_with_keys(rig: &mut common::Rig) -> gpui_kit::Entity<SettingsView> {
    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("cmd-,");
    rig.cx.run_until_parked();
    rig.cx.update(|_, cx| settings::dialog_view(cx)).expect("Cmd+, opens Settings")
}

fn draft(rig: &common::Rig, view: &gpui_kit::Entity<SettingsView>) -> gpui_kit::Entity<Draft> {
    view.read_with(&rig.cx, |v, _| v.draft.clone())
}

#[gpui_kit::test]
fn cmd_comma_opens_settings_and_the_search_goes_to_the_page(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    let view = open_with_keys(&mut rig);
    view.update_in(&mut rig.cx, |v, window, cx| v.search("Compact mode", window, cx));
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.selected(cx)).as_deref(), Some("appearance"));
    view.update_in(&mut rig.cx, |v, window, cx| v.search("font", window, cx));
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let page = view.read_with(&rig.cx, |v, cx| v.selected(cx)).unwrap();
    let title = view.read_with(&rig.cx, |v, _| v.pages().iter().find(|p| p.id == page).unwrap().search_texts());
    assert!(title.iter().any(|t| t.to_lowercase().contains("font")), "{page} shows for `font`");
}

#[gpui_kit::test]
fn choose_jdk_opens_the_sdk_page_even_when_the_gradle_search_hides_it(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    rig.cx.update(|_, cx| settings::pages::no_detected_jdks_for_test(cx));
    let view = open_with_keys(&mut rig);
    view.update_in(&mut rig.cx, |v, window, cx| v.search("gradle jvm", window, cx));
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.selected(cx)).as_deref(), Some("build.gradle"));
    assert!(rig.cx.debug_bounds("sdk-download-jdk").is_none());
    let choose = rig.cx.debug_bounds("gradle-choose-jdk").expect("Choose JDK is visible without a JDK");
    rig.cx.simulate_click(choose.center(), Default::default());
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.selected(cx)).as_deref(), Some("build.sdks"));
    assert!(rig.cx.debug_bounds("sdk-download-jdk").is_some(), "the SDKs page is rendered");
    assert!(rig.cx.debug_bounds("gradle-choose-jdk").is_none());
}

#[gpui_kit::test]
fn apply_writes_settings_toml_and_the_ui_font_follows(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    let view = open_with_keys(&mut rig);
    let draft = draft(&rig, &view);
    rig.cx.update(|_, cx| {
        draft.update(cx, |d, cx| {
            d.set("appearance.useCustomFont", json!(true), PageScope::Global, cx);
            d.set("appearance.uiFontSize", json!(16.0), PageScope::Global, cx);
        })
    });
    assert_eq!(ide_gpui::ui::theme::ui_font().1, 13.0, "nothing changes before Apply");
    rig.cx.update(|window, cx| Draft::apply(&draft, window, cx).detach());
    rig.until("the font size", |_| ide_gpui::ui::theme::ui_font().1 == 16.0);
    let text = std::fs::read_to_string(rig.dir.path().join("config/settings.toml")).unwrap();
    assert!(text.contains("uiFontSize = 16"), "{text}");
    assert!(text.contains("useCustomFont = true"), "{text}");
    assert!(!rig.cx.update(|_, cx| draft.read(cx).modified()));
}

#[gpui_kit::test]
fn reset_restores_a_changed_value_before_apply(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    let view = open_with_keys(&mut rig);
    let draft = draft(&rig, &view);
    rig.cx.update(|_, cx| draft.update(cx, |d, cx| d.set("appearance.zoom", json!(125), PageScope::Global, cx)));
    assert_eq!(rig.cx.update(|_, cx| draft.read(cx).get("appearance.zoom", PageScope::Global)), json!(125));
    rig.cx.update(|_, cx| draft.update(cx, |d, cx| d.reset(cx)));
    assert_eq!(rig.cx.update(|_, cx| draft.read(cx).get("appearance.zoom", PageScope::Global)), json!(100));
    assert!(!rig.cx.update(|_, cx| draft.read(cx).modified()));
    assert!(
        !rig.dir.path().join("config/settings.toml").exists() || {
            let text = std::fs::read_to_string(rig.dir.path().join("config/settings.toml")).unwrap();
            !text.contains("zoom")
        }
    );
}

#[gpui_kit::test]
fn a_project_scope_edit_lands_in_the_project_file(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    let view = open_with_keys(&mut rig);
    let draft = draft(&rig, &view);
    rig.cx.update(|_, cx| {
        draft.update(cx, |d, cx| {
            d.set_scope(ide_workspace::SettingsScope::Project, cx);
            d.set("editor.tabSize", json!(2), PageScope::Chosen, cx);
        })
    });
    let done = std::rc::Rc::new(std::cell::Cell::new(None));
    let flag = done.clone();
    rig.cx.update(|window, cx| {
        let task = Draft::apply(&draft, window, cx);
        window.spawn(cx, async move |_| flag.set(Some(task.await))).detach();
    });
    rig.until("the write", |_| done.get().is_some());
    assert_eq!(done.get(), Some(true));
    let text = std::fs::read_to_string(rig.project().join(".openidea/settings.toml")).unwrap();
    assert!(text.contains("tabSize = 2"), "{text}");
}

#[gpui_kit::test]
fn a_feature_page_is_listed_and_found(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    rig.cx.update(|_, cx| {
        settings::register(
            cx,
            PageSpec::new("tools.sample", settings::groups::TOOLS, "Sample Tool")
                .section(Section::plain(vec![Opt::toggle("editor.ligatures", "Use the frobnicator")])),
        )
    });
    let view = open_with_keys(&mut rig);
    view.update_in(&mut rig.cx, |v, window, cx| v.search("frobnicator", window, cx));
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.selected(cx)).as_deref(), Some("tools.sample"));
}

/// Languages & Frameworks › TypeScript: found by its server's name, every option reads a key of the settings, and the
/// TypeScript version lands in `settings.toml`; the JS/TS inferred types are on the Inlay Hints page.
#[gpui_kit::test]
fn the_typescript_page_edits_the_typescript_service(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    let view = open_with_keys(&mut rig);
    view.update_in(&mut rig.cx, |v, window, cx| v.search("tsserver", window, cx));
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.selected(cx)).as_deref(), Some("languages.typescript"));
    let keys = |id: &str| {
        let pages = view.read_with(&rig.cx, |v, _| v.pages().to_vec());
        let page = pages.into_iter().find(|p| p.id.as_ref() == id).unwrap();
        page.sections
            .iter()
            .flat_map(|s| s.options.iter())
            .filter_map(|o| match o {
                Opt::Toggle { key, .. } | Opt::Number { key, .. } | Opt::Select { key, .. } | Opt::Text { key, .. } => {
                    Some(key.to_string())
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let typescript = keys("languages.typescript");
    assert_eq!(
        typescript,
        [
            "languages.typescript.version",
            "languages.typescript.tsserverMaxMemory",
            "languages.typescript.tsserverLog",
            "languages.typescript.watchProblems",
            "languages.typescript.formatOnType"
        ]
    );
    let inlay = keys("editor.inlayHints");
    assert!(inlay.contains(&"editor.inlay.jsTsTypes".to_owned()));
    let draft = draft(&rig, &view);
    for key in typescript.iter().chain(&inlay) {
        let value = rig.cx.update(|_, cx| draft.read(cx).get(key, PageScope::Global));
        assert!(!value.is_null(), "{key} has a default");
    }
    rig.cx.update(|_, cx| {
        draft.update(cx, |d, cx| d.set("languages.typescript.version", json!("workspace"), PageScope::Global, cx))
    });
    rig.cx.update(|window, cx| Draft::apply(&draft, window, cx).detach());
    let config = rig.dir.path().join("config/settings.toml");
    rig.until("the written version", |_| std::fs::read_to_string(&config).is_ok_and(|t| t.contains("\"workspace\"")));
}

/// Applies `key = value` at project scope, as a page of the window writes it.
#[cfg(unix)]
fn apply_project(rig: &mut common::Rig, draft: &gpui_kit::Entity<Draft>, key: &str, value: serde_json::Value) {
    rig.cx.update(|_, cx| {
        draft.update(cx, |d, cx| {
            d.set_scope(ide_workspace::SettingsScope::Project, cx);
            d.set(key, value, PageScope::Chosen, cx);
        })
    });
    let done = std::rc::Rc::new(std::cell::Cell::new(None));
    let flag = done.clone();
    rig.cx.update(|window, cx| {
        let task = Draft::apply(draft, window, cx);
        window.spawn(cx, async move |_| flag.set(Some(task.await))).detach();
    });
    rig.until("the write", |_| done.get().is_some());
    assert_eq!(done.get(), Some(true));
}

#[cfg(unix)]
#[gpui_kit::test]
fn the_ruby_page_sets_the_interpreter_the_status_bar_shows(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n"), ("Gemfile", b"source \"https://rubygems.org\"\n")]);
    rig.trust();
    let bin = rig.dir.path().join("fake-ruby/bin");
    std::fs::create_dir_all(&bin).unwrap();
    let ruby = bin.join("ruby");
    let script =
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'ruby 3.9.9 (2030-01-01 revision 0) [x86_64-linux]'; fi\n";
    std::fs::write(&ruby, script).unwrap();
    ide_core::script::make_executable(&ruby);

    let view = open_with_keys(&mut rig);
    let pages = rig.cx.update(|_, cx| settings::pages(cx));
    let page = pages.iter().find(|p| p.id == "languages.ruby").expect("the Ruby page");
    assert!(page.keys().iter().any(|k| k == "languages.ruby.interpreter"));
    for id in ["languages.python", "languages.python.testing", "languages.python.profiler", "languages.python.ruff"] {
        assert!(pages.iter().any(|p| p.id == id), "{id}");
    }
    view.update(&mut rig.cx, |v, cx| assert!(v.select("languages.ruby", cx)));

    let draft = draft(&rig, &view);
    apply_project(&mut rig, &draft, "languages.ruby.interpreter", json!(ruby.to_string_lossy()));
    let text = std::fs::read_to_string(rig.project().join(".openidea/settings.toml")).unwrap();
    assert!(text.contains(&*ruby.to_string_lossy()), "{text}");
    let rubies = rig.ws.read_with(&rig.cx, |w, cx| w.status_bar().read(cx).rubies().clone());
    rig.until("the status bar item follows", move |cx| {
        rubies.read_with(cx, |r, _| !r.busy() && r.status().is_some_and(|s| s.label() == "Ruby 3.9"))
    });
}

#[gpui_kit::test]
fn language_and_region_changes_display_and_only_the_global_profile(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    let view = open_with_keys(&mut rig);
    let draft = draft(&rig, &view);
    assert!(rig.cx.update(|_, cx| view.update(cx, |v, cx| v.select("appearance.language", cx))));
    let project_file = rig.project().join(".openidea/settings.toml");
    let project_before = std::fs::read(&project_file).ok();
    for (locale, label) in [("ru", "Настройки"), ("en", "Settings")] {
        rig.cx.update(|window, cx| {
            draft.update(cx, |d, cx| d.set("appearance.locale", json!(locale), PageScope::Global, cx));
            Draft::apply(&draft, window, cx).detach();
        });
        rig.until("the UI language", |_| ide_gpui::app::locale::text("Settings").as_ref() == label);
        assert_eq!(std::fs::read(&project_file).ok(), project_before);
        if locale == "ru" {
            let saved = std::fs::read_to_string(rig.dir.path().join("config/settings.toml")).unwrap();
            assert!(saved.contains("locale = \"ru\""));
        }
    }
}

#[cfg(unix)]
#[gpui_kit::test]
fn the_php_page_shows_the_interpreter_and_writes_the_formatter(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n"), ("index.php", b"<?php\n")]);
    rig.trust();
    let php = rig.dir.path().join("php");
    let probe = "#!/bin/sh\nprintf '8.3.7\\n3.4.1\\n'\n";
    std::fs::write(&php, probe).unwrap();
    ide_core::script::make_executable(&php);

    let view = open_with_keys(&mut rig);
    view.update_in(&mut rig.cx, |v, window, cx| v.search("Laravel Pint", window, cx));
    rig.cx.run_until_parked();
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.selected(cx)).as_deref(), Some("languages.php"));
    // The section is below the visible part of the page: the search shows it alone.
    view.update_in(&mut rig.cx, |v, window, cx| v.search("CLI Interpreter", window, cx));
    rig.cx.run_until_parked();
    let draft = draft(&rig, &view);
    for key in ["languageLevel", "formatter", "includePaths", "stubs", "composerJson", "phpstanConfig", "pintConfig"] {
        let key = format!("languages.php.{key}");
        let value = rig.cx.update(|_, cx| draft.read(cx).get(&key, PageScope::Global));
        assert!(!value.is_null(), "{key} has a default");
    }
    rig.cx.update(|_, cx| {
        draft.update(cx, |d, cx| {
            d.set("languages.php.interpreter", json!(php.to_string_lossy()), PageScope::Global, cx);
            d.set("languages.php.formatter", json!("pint"), PageScope::Global, cx);
        })
    });
    rig.until("the interpreter's version", |cx| {
        cx.update(|window, _| window.refresh());
        cx.update(|_, cx| ide_gpui::config::settings::pages::languages::php::version_for_test(cx))
            == Some(Ok(("8.3.7".into(), Some("3.4.1".into()))))
    });
    assert!(rig.cx.debug_bounds("php-version").is_some());
    rig.cx.update(|window, cx| Draft::apply(&draft, window, cx).detach());
    let config = rig.dir.path().join("config/settings.toml");
    rig.until("the written formatter", |_| {
        std::fs::read_to_string(&config).is_ok_and(|t| t.contains("formatter = \"pint\""))
    });
}

/// Pinning keeps the rest of `global.json` and shows at once that the version it names is missing.
#[gpui_kit::test]
fn the_dotnet_page_shows_the_sdk_and_pins_a_version(cx: &mut TestAppContext) {
    let installed = std::process::Command::new("dotnet").arg("--version").output();
    let Some(installed) = installed.ok().filter(|o| o.status.success()) else {
        return common::skipped("dotnet", "dotnet is not installed");
    };
    let installed = String::from_utf8_lossy(&installed.stdout).trim().to_owned();
    let json = b"{\n  // team policy\n  \"sdk\": { \"rollForward\": \"latestMajor\", \"version\": \"1.0.0\" }\n}\n";
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n"), ("global.json", json)]);
    rig.trust();
    let view = open_with_keys(&mut rig);
    view.update_in(&mut rig.cx, |v, window, cx| v.search("Installed SDKs", window, cx));
    rig.cx.run_until_parked();
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.selected(cx)).as_deref(), Some("languages.dotnet"));
    use ide_gpui::config::settings::pages::languages::dotnet;
    let shown = |cx: &mut gpui_kit::VisualTestContext| {
        cx.update(|window, _| window.refresh());
        cx.update(|_, cx| dotnet::shown_for_test(cx))
    };
    rig.until("the SDK", |cx| shown(cx).is_some());
    let (sdk, problems) = shown(&mut rig.cx).unwrap();
    assert!(sdk.is_some());
    assert!(problems[0].contains("1.0.0"), "{problems:?}");

    let draft = draft(&rig, &view);
    rig.cx.update(|_, cx| dotnet::pin_for_test(&draft, &installed, cx));
    rig.until("the pinned SDK", |cx| shown(cx) == Some((Some(installed.clone()), Vec::new())));
    let text = std::fs::read_to_string(rig.project().join("global.json")).unwrap();
    assert!(text.contains("// team policy") && text.contains("latestMajor") && text.contains(&installed), "{text}");
}

#[gpui_kit::test]
fn the_search_marks_the_titles_that_match(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    let view = open_with_keys(&mut rig);
    let search = |rig: &mut common::Rig, query: &str| {
        view.update_in(&mut rig.cx, |v, window, cx| v.search(query, window, cx));
        rig.cx.run_until_parked();
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
    };
    search(&mut rig, "compact MODE");
    assert!(rig.cx.debug_bounds("setting-match-Compact mode").is_some());
    // The page's title lists all its options; only those with the text in their own title are marked.
    search(&mut rig, "appearance");
    assert!(rig.cx.debug_bounds("setting-match-Compact mode").is_none());
}

#[gpui_kit::test]
fn typing_on_the_rows_of_a_table_finds_a_row(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    let view = open_with_keys(&mut rig);
    let links = json!([
        {"pattern": "ABC-\\d+", "link": "https://one.example/$0"},
        {"pattern": "XYZ-\\d+", "link": "https://two.example/$0"},
        {"pattern": "GH-\\d+", "link": "https://hub.example/$0"},
        {"pattern": "XYW-\\d+", "link": "https://two.example/$0"},
    ]);
    draft(&rig, &view).update(&mut rig.cx, |d, cx| d.set("vcs.issueNavigation", links, PageScope::Chosen, cx));
    view.update_in(&mut rig.cx, |v, _, cx| assert!(v.select("vcs.issueNavigation", cx)));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let row = |rig: &mut common::Rig, i: usize| {
        let name: &'static str = Box::leak(format!("rows-vcs.issueNavigation-{i}").into_boxed_str());
        rig.cx.debug_bounds(name).expect("the row")
    };
    let first = row(&mut rig, 0);
    rig.cx.simulate_click(first.center(), Default::default());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("rows-search-vcs.issueNavigation").is_none());
    let selected = |rig: &mut common::Rig, i: usize| {
        let name: &'static str = Box::leak(format!("rows-selected-vcs.issueNavigation-{i}").into_boxed_str());
        rig.cx.debug_bounds(name).is_some()
    };
    assert!(selected(&mut rig, 0));
    rig.cx.simulate_keystrokes("x y");
    assert!(selected(&mut rig, 1));
    assert!(rig.cx.debug_bounds("rows-search-vcs.issueNavigation").is_some());
    assert_eq!(row(&mut rig, 0), first, "the search does not move the rows");
    rig.cx.simulate_keystrokes("down");
    assert!(selected(&mut rig, 3));
    rig.cx.simulate_keystrokes("down");
    assert!(selected(&mut rig, 1));
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    assert!(selected(&mut rig, 1));
    assert!(rig.cx.debug_bounds("rows-search-vcs.issueNavigation").is_none());
    assert!(rig.cx.update(|_, cx| settings::dialog_view(cx)).is_some(), "Escape ends the search, not the dialog");
}

/// Balloons are drawn above the dialog, for the actions of its pages; in a small window they would cover its buttons.
#[gpui_kit::test]
fn balloons_leave_the_buttons_of_settings_free(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    overlay.update(&mut rig.cx, |o, cx| {
        for i in 0..3 {
            o.notify(ide_gpui::ui::prompt::Level::Error, format!("Failure {i}"), cx);
        }
    });
    rig.cx.simulate_resize(gpui_kit::size(gpui_kit::px(1000.), gpui_kit::px(700.)));
    open_with_keys(&mut rig);
    for _ in 0..2 {
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
    }
    let cancel = rig.cx.debug_bounds("settings-cancel").expect("Cancel");
    for id in overlay.read_with(&rig.cx, |o, _| o.balloons().iter().map(|e| e.id).collect::<Vec<_>>()) {
        let name: &'static str = Box::leak(format!("balloon-{id}").into_boxed_str());
        let balloon = rig.cx.debug_bounds(name).expect("a balloon");
        assert!(balloon.bottom() < cancel.top(), "{balloon:?} is above {cancel:?}");
    }
    rig.cx.simulate_click(cancel.center(), Default::default());
    rig.cx.run_until_parked();
    assert!(rig.cx.update(|_, cx| settings::dialog_view(cx)).is_none(), "Cancel closed the dialog");
}

/// A file that finishes opening behind the dialog, as those of the last session do at the start.
#[gpui_kit::test]
fn a_file_that_opens_behind_settings_leaves_it_the_keyboard(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.cx.update(|window, cx| settings::open(backend, None, window, cx));
    rig.cx.run_until_parked();
    let settings_focus = rig.cx.update(|window, cx| window.focused(cx)).expect("the search of Settings");
    let (ws, file) = (rig.ws.clone(), rig.project().join("a.txt"));
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(rig.cx.update(|window, _| settings_focus.is_focused(window)), "Settings keeps the keyboard");
    rig.cx.update(|window, cx| window.close_dialog(cx));
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let state = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap().read(cx).state.clone());
    let editing = rig.cx.update(|window, cx| gpui_kit::Focusable::focus_handle(state.read(cx), cx).is_focused(window));
    assert!(editing, "the file has it once Settings is closed");
}
