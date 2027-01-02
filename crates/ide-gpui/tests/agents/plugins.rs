//! Plugins: String Tools (a real WebAssembly plugin) installs from the Plugins page after its consent question, its
//! commands appear in Find Action and edit the selection, Disable takes them away, and an IntelliJ theme imports as a
//! theme plugin the IDE switches to.

use crate::common;

use common::Rig;
use common::with_plugins::rig_with;
use gpui_kit::{Entity, Modifiers, TestAppContext, VisualTestContext};
use ide_gpui::navigate::everywhere::{Everywhere, Sec, Tab};
use ide_gpui::plugins::{self, PluginsPage};
use ide_gpui::ui::theme;
use std::path::PathBuf;

const STRING_TOOLS: &str = "openidea.string-tools";
const CAMEL_CASE: &str = "String Tools: To camelCase";

const THEME: &str = r##"{
  "name": "Harbor Owl",
  "dark": true,
  "author": "Example",
  "colors": { "deep": "#0B2942", "card": "#102E4A" },
  "ui": {
    "*": { "background": "deep" },
    "ToolWindow": { "background": "card" },
    "Label": { "foreground": "#D6DEEB" }
  }
}"##;

fn string_tools() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugins/official/string-tools")
}

fn commands(rig: &Rig) -> Vec<String> {
    rig.cx.read(|cx| plugins::commands(cx).into_iter().map(|c| c.title()).collect())
}

fn find_action(rig: &mut Rig, query: &str) -> Entity<Everywhere> {
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.search_everywhere(Tab::Actions, window, cx)));
    rig.cx.run_until_parked();
    let e = rig.ws.read_with(&rig.cx, |w, _| w.everywhere().clone());
    rig.cx.simulate_input(query);
    rig.cx.run_until_parked();
    e
}

fn click(rig: &mut Rig, selector: &'static str) {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is on screen")).center();
    rig.cx.simulate_click(at, Modifiers::default());
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn a_plugin_installs_runs_from_find_action_and_disables(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("names.txt", b"hello world\n")]);
    rig.trust();
    let ws = rig.ws.clone();
    let page: Entity<PluginsPage> = rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_plugins(window, cx)));
    let p = page.clone();
    rig.until("the installed list", |cx| p.read_with(cx, |p, _| p.snapshot.is_some()));
    assert!(page.read_with(&rig.cx, |p, _| p.snapshot.as_ref().unwrap().plugins.iter().all(|p| p.id != STRING_TOOLS)));
    assert!(!commands(&rig).iter().any(|c| c == CAMEL_CASE));

    // Install from Disk asks first: the package is unsigned and wants to read and edit the editor's text.
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.install_plugin(string_tools(), window, cx)));
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let o = overlay.clone();
    rig.until("the consent question", |cx| o.read_with(cx, |o, _| o.title().is_some()));
    overlay.read_with(&rig.cx, |o, _| {
        assert_eq!(o.title(), Some("Install String Tools 0.1.0?"));
        let body = o.body().unwrap();
        assert!(body.contains("editor.read") && body.contains("editor.write"), "{body}");
        assert!(body.contains("not signed"), "{body}");
        assert_eq!(o.labels(), ["Install", "Cancel"]);
    });
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Install", window, cx)));
    rig.until("its commands", |cx| cx.read(|cx| plugins::commands(cx).iter().any(|c| c.title() == CAMEL_CASE)));
    let p = page.clone();
    rig.until("the plugin on the page", |cx| {
        p.read_with(cx, |p, _| p.snapshot.as_ref().is_some_and(|s| s.plugins.iter().any(|p| p.id == STRING_TOOLS)))
    });

    // Find Action lists the command with its plugin; choosing it runs it on the selection.
    let file = rig.project().join("names.txt");
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    rig.until("the editor", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selections(&[(0..11, false)], cx)));
    let e = find_action(&mut rig, "camelcase");
    let row = e.read_with(&rig.cx, |e, _| {
        let actions = e.entries(Sec::Actions);
        let row = actions.iter().position(|a| a.label == CAMEL_CASE).expect("the plugin command is listed");
        assert_eq!(actions[row].detail, "String Tools");
        row
    });
    rig.cx.update(|window, cx| e.update(cx, |e, cx| e.choose(row, window, cx)));
    let s = state.clone();
    rig.until("the edit", |cx| s.read_with(cx, |s, _| s.text() == "helloWorld\n"));

    // Disable on the Plugins page: the commands go without a restart.
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_plugins(window, cx)));
    click(&mut rig, "plugin-toggle-openidea.string-tools");
    rig.until("no commands", |cx| cx.read(|cx| !plugins::commands(cx).iter().any(|c| c.title() == CAMEL_CASE)));
    let p = page.clone();
    rig.until("Disabled on the page", |cx| {
        p.read_with(cx, |p, _| {
            p.snapshot.as_ref().is_some_and(|s| s.plugins.iter().any(|p| p.id == STRING_TOOLS && !p.enabled))
        })
    });

    // `/plugins` in Search Everywhere finds it by a command it brings and turns it on and off again in place.
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.search_everywhere(Tab::All, window, cx)));
    rig.cx.run_until_parked();
    rig.cx.simulate_input("/plugins camelcase");
    let enabled = |e: &Entity<Everywhere>, cx: &VisualTestContext| {
        e.read_with(cx, |e, _| e.plugins().iter().map(|p| (p.id.clone(), p.enabled)).collect::<Vec<_>>())
    };
    rig.until("the plugin", |cx| enabled(&e, cx) == [(STRING_TOOLS.to_owned(), false)]);
    rig.cx.simulate_keystrokes("enter");
    rig.until("it on", |cx| enabled(&e, cx) == [(STRING_TOOLS.to_owned(), true)]);
    rig.until("its commands again", |cx| cx.read(|cx| plugins::commands(cx).iter().any(|c| c.title() == CAMEL_CASE)));
    assert!(e.read_with(&rig.cx, |e, _| e.is_open()));
    click(&mut rig, "se-plugin-openidea.string-tools");
    rig.until("it off", |cx| enabled(&e, cx) == [(STRING_TOOLS.to_owned(), false)]);

    // One that another plugin needs is only turned off after a question.
    let mut needed = e.read_with(&rig.cx, |e, _| e.plugins()[0].clone());
    needed.enabled = true;
    needed.dependents =
        vec![ide_host::plugins::DependentInfo { id: "other".into(), name: "Other".into(), enabled: true }];
    e.update(&mut rig.cx, |_, cx| cx.emit(ide_gpui::navigate::everywhere::TogglePlugin(Box::new(needed))));
    rig.cx.run_until_parked();
    overlay.read_with(&rig.cx, |o, _| {
        assert_eq!(o.title(), Some("Disable plugin"));
        assert!(o.body().unwrap().contains("Other"));
    });
}

#[gpui_kit::test]
fn an_intellij_theme_imports_and_becomes_the_theme(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"x\n")]);
    rig.trust();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("HarborOwl.theme.json");
    std::fs::write(&file, THEME).unwrap();
    let before = rig.cx.read(|cx| theme::palette(cx).frame);
    let deep = theme::css_color("#0b2942").unwrap();
    assert_ne!(before, deep);

    let ws = rig.ws.clone();
    rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.import_intellij_theme(file, cx)));
    rig.until("the imported colours", |cx| cx.read(|cx| theme::palette(cx).frame == deep));
    rig.cx.read(|cx| {
        assert_eq!(theme::palette(cx).island, theme::css_color("#102e4a").unwrap());
        assert_eq!(theme::palette(cx).fg, theme::css_color("#d6deeb").unwrap());
    });
    let appearance = rig.cx.read(ide_gpui::backend::Backend::appearance).unwrap();
    assert_eq!(appearance.theme, "plugin:intellij.harbor-owl/harbor-owl", "the appearance setting names it");
    let syntax = rig.cx.read(|cx| format!("{:?}", theme::highlight(cx).style.syntax));
    rig.cx.update(|_, cx| {
        theme::set_plugin_theme(None, cx);
        theme::set_setting(theme::Setting { theme: "dark".into(), ..theme::Setting::default() }, true, cx);
    });
    let islands_dark = rig.cx.read(|cx| format!("{:?}", theme::highlight(cx).style.syntax));
    let light = rig.cx.update(|_, cx| {
        theme::set_setting(theme::Setting { theme: "light".into(), ..theme::Setting::default() }, false, cx);
        format!("{:?}", theme::highlight(cx).style.syntax)
    });
    assert_eq!(syntax, islands_dark, "a dark plugin theme takes the dark syntax colours");
    assert_ne!(syntax, light);
}

#[gpui_kit::test]
fn an_imported_theme_wins_over_sync_with_os(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"x\n")]);
    rig.trust();
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let task = rig.cx.update(|_, cx| {
        backend.call(cx, |host, w| async move {
            let global = ide_workspace::SettingsScope::Global;
            ide_host::ops::project::settings_set(&host, &w, global, "appearance.syncWithOs".into(), "true".into())
                .map(drop)
        })
    });
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = done.clone();
    rig.cx.update(|_, cx| {
        cx.spawn(async move |_| flag.store(task.await.is_ok(), std::sync::atomic::Ordering::SeqCst)).detach()
    });
    rig.until("Sync with OS on", |cx| {
        done.load(std::sync::atomic::Ordering::SeqCst)
            && cx.read(|cx| ide_gpui::backend::Backend::appearance(cx).is_some_and(|a| a.sync_with_os))
    });
    rig.cx.update(|_, cx| {
        let setting = theme::Setting { sync_with_os: true, ..theme::Setting::default() };
        theme::set_setting(setting, false, cx);
    });
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("HarborOwl.theme.json");
    std::fs::write(&file, THEME).unwrap();
    let deep = theme::css_color("#0b2942").unwrap();
    let ws = rig.ws.clone();
    rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.import_intellij_theme(file, cx)));
    rig.until("the imported colours", |cx| cx.read(|cx| theme::palette(cx).frame == deep));
    let appearance = rig.cx.read(ide_gpui::backend::Backend::appearance).unwrap();
    assert!(!appearance.sync_with_os, "the explicit choice ends Sync with OS");
}

#[gpui_kit::test]
fn a_selected_manifest_installs_its_folder(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[]);
    rig.trust();
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.install_plugin(string_tools().join("plugin.toml"), window, cx)));
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let o = overlay.clone();
    rig.until("the consent question", |cx| o.read_with(cx, |o, _| o.title().is_some()));
    overlay.read_with(&rig.cx, |o, _| assert_eq!(o.title(), Some("Install String Tools 0.1.0?")));
}

#[gpui_kit::test]
fn a_plugin_command_does_not_run_in_a_restricted_project(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("names.txt", b"hello world\n")]);
    let plugins = rig.ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    plugins.install_from_dir(&string_tools(), &ide_host::plugins::Consent::all()).unwrap();
    rig.cx.update(|_, cx| {
        plugins::choose_command(Some(serde_json::json!({"plugin": STRING_TOOLS, "command": "camel-case"})), cx)
    });
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.run_plugin_command(cx)));
    let ws = rig.ws.clone();
    rig.until("the refusal", |cx| {
        ws.read_with(cx, |w, cx| w.overlay().read(cx).notice().is_some_and(|(_, t)| t.contains("Restricted Mode")))
    });
}

/// A theme plugin's editor colours come with its theme, and stay when they are chosen as the colour scheme.
#[gpui_kit::test]
fn a_theme_plugin_paints_the_editor_and_offers_its_colours_as_a_scheme(cx: &mut TestAppContext) {
    const SCHEME: &str = "plugin-scheme:openidea.harbor-night/harbor-night";
    let mut rig = rig_with(cx, &[("a.txt", b"x\n")]);
    rig.trust();
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().plugins()).expect("a plugin host");
    let keyword = |rig: &Rig| {
        rig.cx.read(|cx| theme::highlight(cx).style.syntax.style_in("java", "keyword").and_then(|s| s.color))
    };
    let own = theme::css_color("#e0a46e");
    let islands = keyword(&rig);
    assert_ne!(islands, own);

    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugins/official/harbor-night");
    host.install_from_dir(&dir, &ide_host::plugins::Consent::all()).unwrap();
    rig.until("the scheme", |cx| {
        cx.read(|cx| theme::plugin_schemes(cx).contains(&(SCHEME.into(), "Harbor Night".into())))
    });
    assert_eq!(keyword(&rig), islands, "installing a theme changes nothing yet");

    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.cx.update(|_, cx| plugins::use_theme(&backend, "openidea.harbor-night", "harbor-night", cx));
    rig.until("the theme's syntax colours", |cx| {
        cx.read(|cx| theme::highlight(cx).style.syntax.style_in("java", "keyword").and_then(|s| s.color) == own)
    });

    let set = |rig: &mut Rig, theme: &str, scheme: &str| {
        let setting = theme::Setting { theme: theme.into(), color_scheme: scheme.into(), ..theme::Setting::default() };
        rig.cx.update(|_, cx| theme::set_setting(setting, false, cx));
    };
    set(&mut rig, "light", "theme-default");
    assert_eq!(keyword(&rig), islands);
    set(&mut rig, "light", SCHEME);
    assert_eq!(keyword(&rig), own, "the scheme under another theme");
    host.set_enabled("openidea.harbor-night", false).unwrap();
    rig.until("the scheme gone", |cx| cx.read(|cx| theme::plugin_schemes(cx).is_empty()));
    assert_eq!(keyword(&rig), islands, "the theme's own scheme while the plugin is off");
}

/// A theme that cannot be used changes nothing, and a notification says why.
#[gpui_kit::test]
fn a_theme_that_cannot_be_used_says_so(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"x\n")]);
    let (backend, overlay) = rig.ws.read_with(&rig.cx, |w, _| (w.backend().clone(), w.overlay().clone()));
    rig.cx.update(|_, cx| plugins::use_theme(&backend, "no.such-plugin", "night", cx));
    rig.until("the reason", |cx| {
        overlay.read_with(cx, |o, _| o.log().iter().any(|e| e.text.starts_with("Could not use the theme: ")))
    });
}

/// A theme's image shows while the theme is selected and the user has none of their own.
#[gpui_kit::test]
fn a_theme_brings_its_background_image(cx: &mut TestAppContext) {
    use ide_core::settings::BackgroundImageSettings;
    let mut rig = rig_with(cx, &[("a.txt", b"x\n")]);
    let image = |path: &str| BackgroundImageSettings { path: path.into(), ..Default::default() };
    rig.cx.update(|_, cx| {
        let of = |theme: &str, own: &str| theme::Setting {
            theme: theme.into(),
            background: image(own),
            ..theme::Setting::default()
        };
        theme::set_plugin_theme(
            Some(theme::PluginTheme {
                reference: "plugin:p/t".into(),
                name: "T".into(),
                dark: true,
                tokens: Default::default(),
                background: Some(BackgroundImageSettings { opacity: 40, ..image("/pkg/bg.png") }),
            }),
            cx,
        );
        theme::set_setting(of("plugin:p/t", ""), true, cx);
        let shown = theme::background_image(cx);
        assert_eq!((shown.path.as_str(), shown.opacity), ("/pkg/bg.png", 40));
        theme::set_setting(of("plugin:p/t", "/me.png"), true, cx);
        assert_eq!(theme::background_image(cx).path, "/me.png");
        theme::set_setting(of("dark", ""), true, cx);
        assert_eq!(theme::background_image(cx).path, "");
    });
}

/// A theme may draw a line under the selected tab; the built-in ones have none.
#[gpui_kit::test]
fn a_theme_underlines_the_selected_tab(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"x\n")]);
    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let mut shown = |theme: &str| {
        let setting = theme::Setting { theme: theme.into(), ..theme::Setting::default() };
        rig.cx.update(|window, cx| {
            theme::set_setting(setting, true, cx);
            window.refresh();
        });
        rig.cx.run_until_parked();
        rig.cx.debug_bounds("tab-underline").is_some()
    };
    assert!(!shown("light") && !shown("dark"));
    let tokens = [("--tab-underline-selected".to_owned(), "#3574f0".to_owned())];
    cx.update(|cx| {
        let theme = theme::PluginTheme {
            reference: "plugin:p/t".into(),
            name: "T".into(),
            dark: true,
            tokens: tokens.into(),
            background: None,
        };
        theme::set_plugin_theme(Some(theme), cx)
    });
    assert!(shown("plugin:p/t"));
}

/// The scope menu keeps a plugin out of one project: its commands go there and are back in the next project.
#[gpui_kit::test]
fn a_plugin_is_disabled_in_one_project_and_enabled_in_another(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("names.txt", b"hello world\n")]);
    rig.trust();
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.install_plugin(string_tools(), window, cx)));
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let o = overlay.clone();
    rig.until("the consent question", |cx| o.read_with(cx, |o, _| o.title().is_some()));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Install", window, cx)));
    let has = |cx: &VisualTestContext| cx.read(|cx| plugins::commands(cx).iter().any(|c| c.title() == CAMEL_CASE));
    rig.until("its commands", |cx| has(cx));

    let page: Entity<PluginsPage> = rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_plugins(window, cx)));
    let info = |page: &Entity<PluginsPage>, cx: &VisualTestContext| {
        page.read_with(cx, |p, _| p.snapshot.as_ref()?.plugins.iter().find(|p| p.id == STRING_TOOLS).cloned())
    };
    rig.until("the plugin on the page", |cx| info(&page, cx).is_some());
    // Disable Globally, Disable for This Project, a separator, Enable Only for This Project.
    click(&mut rig, "plugin-scope-openidea.string-tools");
    rig.cx.simulate_keystrokes("down down enter");
    rig.until("no commands here", |cx| !has(cx));
    rig.until("the page says so", |cx| info(&page, cx).is_some_and(|p| !p.enabled));
    let here = info(&page, &rig.cx).unwrap();
    assert!(here.global_enabled);
    assert_eq!(here.project_override, Some(false));

    let other = rig.project().with_file_name("other");
    std::fs::create_dir_all(&other).unwrap();
    let first = rig.project();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_project(other.clone(), None, window, cx)));
    rig.until("the commands in the other project", |cx| has(cx));
    rig.until("the trust question", |cx| {
        cx.update(|window, _| window.refresh());
        cx.debug_bounds("trust-TrustProject").is_some()
    });
    click(&mut rig, "trust-TrustProject");

    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_project(first, None, window, cx)));
    rig.until("no commands in the first again", |cx| !has(cx));
    // Enable there clears the project's own choice.
    let page: Entity<PluginsPage> = rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_plugins(window, cx)));
    rig.until("the row", |cx| info(&page, cx).is_some_and(|p| !p.enabled));
    click(&mut rig, "plugin-toggle-openidea.string-tools");
    rig.until("the commands again", |cx| has(cx));
    rig.until("no choice of its own", |cx| info(&page, cx).is_some_and(|p| p.enabled && p.project_override.is_none()));
}

/// A marketplace index of two plugins, `acme.one` suggested for `*.pio` files.
fn market(dir: &std::path::Path, host: &ide_host::plugins::PluginHost) -> String {
    market_of(dir, host, &[("Two", &["missing.txt"], &[]), ("One", &["*.pio"], &[])])
}

/// A marketplace index of plugins: the name, what it is suggested for, and the names it depends on, `?` for optional.
fn market_of(
    dir: &std::path::Path,
    host: &ide_host::plugins::PluginHost,
    plugins: &[(&str, &[&str], &[&str])],
) -> String {
    market_at(dir, host, "1.0.0", plugins)
}

/// [`market_of`] with this version of each plugin.
fn market_at(
    dir: &std::path::Path,
    host: &ide_host::plugins::PluginHost,
    version: &str,
    plugins: &[(&str, &[&str], &[&str])],
) -> String {
    use ide_extension::package::{self, Index, IndexEntry, KeyEntry, Publisher, PublisherKey};
    let key = PublisherKey::from_seed([7; 32]);
    let entry = |(name, suggest, needs): &(&str, &[&str], &[&str])| {
        let name = *name;
        let id = format!("acme.{}", name.to_lowercase());
        let src = dir.join(&id);
        std::fs::create_dir_all(&src).unwrap();
        let manifest = format!(
            "id = \"{id}\"\nname = \"{name}\"\nversion = \"{version}\"\nengines.openidea = \"^1.5\"\n\n[contributes.settings]\ntitle = \"{name}\"\nschema = \"settings.json\"\n"
        );
        let depends: Vec<_> = needs
            .iter()
            .map(|n| (format!("acme.{}", n.trim_end_matches('?').to_lowercase()), n.ends_with('?')))
            .collect();
        let declared = depends.iter().map(|(id, o)| format!("\n[[depends]]\nid = \"{id}\"\noptional = {o}\n"));
        std::fs::write(src.join("plugin.toml"), manifest + &declared.collect::<String>()).unwrap();
        let schema = r#"{"properties":{"path":{"type":"string","default":""}}}"#;
        std::fs::write(src.join("settings.json"), schema).unwrap();
        let files = host.package_files_of(&src).unwrap();
        let digest = package::package_digest(&src, &files).unwrap();
        let file = format!("{id}.oiplugin");
        package::pack(&src, &files, &dir.join(&file), Some(&key.sign("acme", &id, version, &digest))).unwrap();
        let entry = serde_json::json!({
            "id": id, "name": name, "version": version, "publisher": "acme", "download": file, "digest": digest,
            "engine": "^1.0", "suggest": suggest, "downloads": name.len(),
            "depends": depends.iter().map(|(id, o)| serde_json::json!({"id": id, "optional": o})).collect::<Vec<_>>(),
            "updatedAt": if name == "Two" { 200 } else { 100 },
        });
        serde_json::from_value::<IndexEntry>(entry).unwrap()
    };
    let index = Index {
        format: package::INDEX_FORMAT,
        publishers: vec![Publisher {
            id: "acme".into(),
            name: "ACME".into(),
            keys: vec![KeyEntry::new(key.public_base64())],
        }],
        plugins: plugins.iter().map(entry).collect(),
        revoked: vec![],
        moved: None,
    };
    let path = dir.join("index.json");
    std::fs::write(&path, serde_json::to_string(&index).unwrap()).unwrap();
    path.to_string_lossy().into_owned()
}

/// Newer versions are announced; with automatic downloads on they are fetched ahead and installed at the next start.
#[gpui_kit::test]
fn plugin_updates_are_announced_or_installed_at_the_next_start(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[]);
    rig.trust();
    let ws = rig.ws.clone();
    let host = ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let (first, second, third) =
        (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let offer = |dir: &tempfile::TempDir, version: &str| {
        host.set_market_url(Some(market_at(dir.path(), &host, version, &[("One", &[], &[])])));
        host.refresh_market().unwrap();
    };
    offer(&first, "1.0.0");
    let package = host.download_market_plugin("acme.one").unwrap();
    let preview = host.preview_install(&package).unwrap();
    host.install_from_dir(&package, &plugins::consent_for(&preview)).unwrap();
    let said = |cx: &VisualTestContext, wanted: &str| {
        overlay.read_with(cx, |o, _| o.log().iter().any(|e| e.text.contains(wanted)))
    };
    offer(&second, "1.1.0");
    rig.until("the announcement", |cx| said(cx, "Plugin updates are available: One 1.1.0"));
    assert!(host.downloaded_plugin_updates().is_empty(), "nothing is downloaded unasked");

    let backend = ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let (scope, key) = (ide_workspace::SettingsScope::Global, "general.autoDownloadPluginUpdates");
    ide_host::ops::project::settings_set(&backend.host, &backend.window, scope, key.into(), "true".into()).unwrap();
    offer(&third, "1.2.0");
    rig.until("the download", |cx| said(cx, "Plugin updates are ready: One 1.2.0"));
    assert_eq!(host.info_of("acme.one").unwrap().version, "1.0.0", "it waits for the next start");
    rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.restart_plugin_updates(cx)));
    rig.until("the installation", |cx| said(cx, "One 1.2.0") && host.info_of("acme.one").unwrap().version == "1.2.0");
}

/// Install shows how much of the package is here and becomes Cancel, which ends the download without a word. Rescan reads
/// the list again; when it can't, the old one stays with the reason.
#[gpui_kit::test]
fn a_marketplace_download_shows_its_progress_and_stops(cx: &mut TestAppContext) {
    use std::io::{Read as _, Write as _};
    let mut rig = rig_with(cx, &[]);
    rig.trust();
    let ws = rig.ws.clone();
    let host = ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let index = market(dir.path(), &host);
    // The package comes from a server that sends half of it and keeps the rest.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (_test, over) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.read(&mut [0; 4096]);
        let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: 4194304\r\n\r\n");
        let _ = stream.write_all(&vec![0; 2 << 20]);
        let _ = over.recv();
    });
    let text = std::fs::read_to_string(&index).unwrap();
    std::fs::write(&index, text.replace("\"acme.one.oiplugin\"", &format!("\"{base}/one.oiplugin\""))).unwrap();
    host.set_market_url(Some(index.clone()));

    let page: Entity<PluginsPage> = rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_plugins(window, cx)));
    rig.cx.update(|_, cx| page.update(cx, |p, cx| p.show(plugins::PageTab::Marketplace, cx)));
    rig.until("the listing", |cx| page.read_with(cx, |p, _| matches!(p.market, Some(Ok(_)))));
    rig.until("the install button", |cx| cx.debug_bounds("market-install-acme.one").is_some());
    rig.cx.update(|_, cx| page.update(cx, |p, cx| p.install_market("acme.one", cx)));
    rig.until("half of it", |cx| {
        page.read_with(cx, |p, _| p.download_text("acme.one").is_some_and(|t| t == "2.0 of 4.0 MB"))
            && cx.debug_bounds("market-progress-acme.one").is_some()
    });
    let cancel = rig.cx.debug_bounds("market-cancel-acme.one").expect("Cancel").center();
    rig.cx.simulate_click(cancel, Modifiers::none());
    rig.until("the end of it", |cx| page.read_with(cx, |p, _| p.busy.is_empty()));
    assert!(page.read_with(&rig.cx, |p, _| p.error.is_none() && p.download_text("acme.one").is_none()));
    assert!(ws.read_with(&rig.cx, |w, cx| w.overlay().read(cx).title().is_none()), "nothing is asked");

    std::fs::remove_file(&index).unwrap();
    let rescan = rig.cx.debug_bounds("plugins-rescan").expect("Rescan").center();
    rig.cx.simulate_click(rescan, Modifiers::none());
    rig.until("the reason", |cx| page.read_with(cx, |p, _| p.market_error.is_some()));
    assert_eq!(page.read_with(&rig.cx, |p, _| p.market_list().len()), 2, "the list stays");
    // Showing the list as it was read before is no answer to that.
    rig.cx.update(|_, cx| page.update(cx, |p, cx| p.refresh(cx)));
    rig.settle(std::time::Duration::from_millis(300));
    assert!(page.read_with(&rig.cx, |p, _| p.market_error.is_some()), "the reason stays");
}

/// The marketplace puts what the project has files for first; two downloads run side by side and ask one after another.
#[gpui_kit::test]
fn the_marketplace_suggests_for_the_project_and_installs_several_at_once(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("src/deep/blink.pio", b"x\n")]);
    rig.trust();
    let ws = rig.ws.clone();
    let host = ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    host.set_market_url(Some(market(dir.path(), &host)));
    let (backend, window) = ws.read_with(&rig.cx, |w, _| (w.backend().host.clone(), w.backend().window.clone()));
    rig.until("the index", |_| {
        ide_host::ops::nav::index_file_extensions(&backend, &window)
            .is_ok_and(|e| e.iter().any(|e| e.extension == "pio"))
    });
    let page: Entity<PluginsPage> = rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_plugins(window, cx)));
    rig.cx.update(|_, cx| page.update(cx, |p, cx| p.show(plugins::PageTab::Marketplace, cx)));
    rig.until("the listing", |cx| page.read_with(cx, |p, _| matches!(p.market, Some(Ok(_)))));
    page.read_with(&rig.cx, |p, _| {
        assert_eq!(
            p.suggested.iter().map(|(id, f)| (id.as_str(), f.as_str())).collect::<Vec<_>>(),
            [("acme.one", "*.pio")]
        );
    });
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let mut top = |selector| rig.cx.debug_bounds(selector).expect("the row is on screen").top();
    assert!(top("market-install-acme.one") < top("market-install-acme.two"));
    // An order the user picks leaves the suggestions out of it.
    let listed = |rig: &mut Rig, sort| {
        rig.cx.update(|_, cx| page.update(cx, |p, cx| p.sort_market(sort, cx)));
        page.read_with(&rig.cx, |p, _| p.market_list().iter().map(|p| p.entry.name.clone()).collect::<Vec<_>>())
    };
    assert_eq!(listed(&mut rig, plugins::MarketSort::Name), ["One", "Two"]);
    assert_eq!(listed(&mut rig, plugins::MarketSort::Updated), ["Two", "One"]);
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let mut top = |selector| rig.cx.debug_bounds(selector).expect("the row is on screen").top();
    assert!(top("market-install-acme.two") < top("market-install-acme.one"));
    listed(&mut rig, plugins::MarketSort::Relevance);

    rig.cx.update(|_, cx| {
        page.update(cx, |p, cx| {
            p.install_market("acme.one", cx);
            p.install_market("acme.two", cx);
            assert_eq!(p.busy.len(), 2);
        })
    });
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let mut asked = Vec::new();
    for n in 1..=2 {
        rig.until("a question", |cx| overlay.read_with(cx, |o, _| o.title().is_some()));
        // Both packages are here before the first answer, so the second has to wait for it.
        rig.until("the downloads", |cx| page.read_with(cx, |p, _| p.busy.is_empty()));
        asked.push(overlay.read_with(&rig.cx, |o, _| o.title().unwrap().to_owned()));
        rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Install", window, cx)));
        rig.until("the plugin", |_| host.list(None).plugins.len() == n);
    }
    asked.sort();
    assert_eq!(asked, ["Install One 1.0.0?", "Install Two 1.0.0?"]);
    rig.until("the listing says so", |cx| {
        page.read_with(cx, |p, _| {
            p.suggested.is_empty()
                && matches!(&p.market, Some(Ok(list)) if list.iter().all(|m| m.installed.as_deref() == Some("1.0.0")))
        })
    });
}

/// A plugin installs with those it requires after one question; those it can use are a choice; a missing one is named.
#[gpui_kit::test]
fn a_marketplace_plugin_installs_with_the_plugins_it_needs(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[]);
    rig.trust();
    let ws = rig.ws.clone();
    let host = ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let plugins: &[(&str, &[&str], &[&str])] =
        &[("App", &[], &["Base", "Extra?"]), ("Base", &[], &[]), ("Extra", &[], &[]), ("Broken", &[], &["Gone"])];
    host.set_market_url(Some(market_of(dir.path(), &host, plugins)));
    let page: Entity<PluginsPage> = rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_plugins(window, cx)));
    rig.cx.update(|_, cx| page.update(cx, |p, cx| p.show(plugins::PageTab::Marketplace, cx)));
    rig.until("the listing", |cx| page.read_with(cx, |p, _| matches!(p.market, Some(Ok(_)))));
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());

    rig.cx.update(|_, cx| page.update(cx, |p, cx| p.install_market("acme.broken", cx)));
    rig.until("the reason", |cx| page.read_with(cx, |p, _| p.error.is_some()));
    let reason = page.read_with(&rig.cx, |p, _| p.error.clone().unwrap());
    assert!(reason.contains("Broken requires acme.gone, which is not in the marketplace"), "{reason}");
    assert!(host.list(None).plugins.is_empty());

    rig.cx.update(|_, cx| page.update(cx, |p, cx| p.install_market("acme.app", cx)));
    rig.until("the question", |cx| overlay.read_with(cx, |o, _| o.is_open()));
    let body = overlay.read_with(&rig.cx, |o, _| o.body().unwrap().to_owned());
    assert_eq!(overlay.read_with(&rig.cx, |o, _| o.title().map(str::to_owned)).as_deref(), Some("Install App 1.0.0?"));
    assert!(
        body.contains("Base 1.0.0\n") && body.ends_with("Optional plugins it can use\n\u{2022} Extra 1.0.0"),
        "{body}"
    );

    // With the optional one the question comes again, for all three.
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Install with Optional Plugins", window, cx)));
    rig.until("the second question", |cx| {
        overlay.read_with(cx, |o, _| o.body().is_some_and(|b| b.contains("Extra 1.0.0") && !b.contains("Optional")))
    });
    assert!(host.list(None).plugins.is_empty(), "nothing installs before the answer");
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Install", window, cx)));
    rig.until("the plugins", |_| host.list(None).plugins.len() == 3);
    rig.until("the notice", |cx| {
        overlay
            .read_with(cx, |o, _| o.log().iter().any(|e| e.text.contains("Installed App 1.0.0\nInstalled with it: ")))
    });
}

#[gpui_kit::test]
fn the_screenshots_of_a_plugin_open_one_at_a_time(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[]);
    rig.trust();
    let ws = rig.ws.clone();
    let host = ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut manifest =
        String::from("id = \"acme.shots\"\nname = \"Shots\"\nversion = \"1.0.0\"\nengines.openidea = \"^1.26\"\n");
    for n in ["first", "second"] {
        image::RgbImage::new(8, 4).save(dir.path().join(format!("{n}.png"))).unwrap();
        manifest += &format!("\n[[screenshots]]\npath = \"{n}.png\"\nalt = \"The {n}\"\n");
    }
    manifest += "\n[contributes.settings]\ntitle = \"Shots\"\nschema = \"settings.json\"\n";
    std::fs::write(dir.path().join("plugin.toml"), manifest).unwrap();
    std::fs::write(dir.path().join("settings.json"), r#"{"properties":{"path":{"type":"string","default":""}}}"#)
        .unwrap();
    host.install_from_dir(dir.path(), &ide_host::plugins::Consent::all()).unwrap();
    let page: Entity<PluginsPage> = rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_plugins(window, cx)));
    rig.until("the row", |cx| {
        page.read_with(cx, |p, _| p.snapshot.as_ref().is_some_and(|s| s.plugins.iter().any(|p| p.screenshots == 2)))
    });
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("plugin-screenshots-acme.shots").is_some());

    let backend = ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let view = rig.cx.update(|window, cx| {
        let source = plugins::page::screenshots::Source::Installed;
        plugins::page::screenshots::open(&backend, "acme.shots", "Shots", source, window, cx).unwrap()
    });
    let shown = |cx: &gpui_kit::VisualTestContext| {
        view.read_with(cx, |v, _| v.shown().map(|(at, of, alt)| (at, of, alt.to_owned())))
    };
    rig.until("the pictures", |cx| shown(cx).is_some());
    assert_eq!(shown(&rig.cx), Some((0, 2, "The first".into())));
    rig.cx.simulate_keystrokes("right right");
    assert_eq!(shown(&rig.cx), Some((1, 2, "The second".into())), "it stops at the last");
    click(&mut rig, "screenshot-previous");
    assert_eq!(shown(&rig.cx), Some((0, 2, "The first".into())));
}

#[test]
fn a_long_marketplace_description_is_cut_to_its_start() {
    use ide_gpui::plugins::brief;
    assert_eq!(brief("Colours YAML keys.\nBy depth."), None);
    assert_eq!(brief("# Atlas\n\nOne\nTwo\n\nThree\nFour").as_deref(), Some("# Atlas\nOne\nTwo\u{2026}"));
    let long = brief(&"\u{914d}\u{7f6e} ".repeat(400)).expect("cut");
    assert!(long.chars().count() <= 281 && long.ends_with('\u{2026}'), "{long}");
}
