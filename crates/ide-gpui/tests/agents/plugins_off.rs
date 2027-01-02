//! The product without plugins (`ide_host::plugins::PLUGINS_ENABLED`): what an earlier version installed is left alone,
//! nothing offers plugins, and IntelliJ themes still import.

use crate::common;

use common::{Rig, rig_prepared};
use gpui_kit::{SharedString, TestAppContext};
use ide_gpui::backend::{Backend, Dirs};
use ide_gpui::config::settings;
use ide_gpui::navigate::everywhere::{action_titles, command_list, plugin_query};
use ide_gpui::ui::theme::{self, imported};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const THEME: &str = r##"{ "name": "Harbor Owl", "dark": true, "ui": { "*": { "background": "#0B2942" } } }"##;
const REFERENCE: &str = "plugin:intellij.harbor-owl/harbor-owl";

fn data(project: &Path) -> PathBuf {
    Dirs::under(project.parent().unwrap()).data
}

/// Every file below `dir` with its text.
fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        match entry.path() {
            path if path.is_dir() => found.extend(files(&path)),
            path => drop(found.insert(path.clone(), std::fs::read(path).unwrap())),
        }
    }
    found
}

/// A rig over a data folder with String Tools installed, as an earlier version left it.
fn rig(cx: &mut TestAppContext) -> Rig {
    rig_prepared(cx, &[("a.txt", b"x\n")], false, |project| {
        let official = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/official/string-tools");
        let installed = data(project).join("plugins/openidea.string-tools");
        std::fs::create_dir_all(installed.join("dist")).unwrap();
        for file in ["plugin.toml", "dist/plugin.wasm"] {
            std::fs::copy(official.join(file), installed.join(file)).unwrap();
        }
    })
}

#[gpui_kit::test]
fn an_installed_plugin_is_left_alone_and_nothing_offers_plugins(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let plugins = data(&rig.project()).join("plugins");
    let before = files(&plugins);
    assert_eq!(before.len(), 2);
    rig.trust();
    rig.settle(std::time::Duration::from_secs(3));

    assert!(rig.ws.read_with(&rig.cx, |w, _| w.backend().plugins()).is_none(), "no plugin host");
    assert!(files(&plugins) == before, "its files are as they were, and there are no others");
    assert!(rig.cx.read(|cx| ide_gpui::plugins::commands(cx).is_empty()));

    let titles: Vec<_> = action_titles().into_iter().map(|a| a.0).collect();
    let about: Vec<_> = titles.iter().filter(|t| t.contains("Plugin")).collect();
    assert!(about.is_empty(), "{about:?}");
    assert!(titles.iter().any(|t| t == "Import IntelliJ Theme"));
    assert!(command_list("/plu").is_empty() && plugin_query("/plugins").is_none());

    let pages = rig.cx.update(|_, cx| settings::pages(cx));
    for page in &pages {
        assert!(!page.group.contains("Plugins") && !page.title.contains("Plugin"), "{}", page.id);
        let keys = page.keys();
        let about: Vec<_> = keys.iter().filter(|k| k.contains("lugin") || k.contains("mergeEditor")).collect();
        assert!(about.is_empty(), "{}: {about:?}", page.id);
        let titled = |s: &settings::Section| s.title.as_ref().is_some_and(|t| t.contains("Plugins"));
        assert!(!page.sections.iter().any(titled), "{}", page.id);
    }
    assert!(!ide_host::ops::scaffold::scaffold_catalog().iter().any(|g| g.name.contains("OpenIDEA Plugin")));
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().host.clone());
    let areas: Vec<_> = ide_host::mcp::tool_groups(&host).into_iter().map(|g| g.0).collect();
    assert!(!areas.contains(&"Plugins"), "{areas:?}");
}

fn frame(rig: &Rig) -> gpui_kit::Hsla {
    rig.cx.read(|cx| theme::palette(cx).frame)
}

fn choose(rig: &mut Rig, theme: &str) {
    let setting = theme::Setting { theme: theme.into(), ..theme::Setting::default() };
    rig.cx.update(|_, cx| theme::set_setting(setting, false, cx));
}

fn theme_choices(rig: &mut Rig) -> Vec<SharedString> {
    let pages = rig.cx.update(|_, cx| settings::pages(cx));
    let options = pages.iter().flat_map(|p| &p.sections).flat_map(|s| &s.options);
    let choices = options.filter_map(|o| match o {
        settings::Opt::Select { key, options, .. } if key == "appearance.theme" => Some(options),
        _ => None,
    });
    choices.flatten().map(|(value, _)| value.clone()).collect()
}

#[gpui_kit::test]
fn an_intellij_theme_imports_as_a_file(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let data = data(&rig.project());
    let file = rig.dir.path().join("HarborOwl.theme.json");
    std::fs::write(&file, THEME).unwrap();
    let blue = theme::css_color("#0b2942").unwrap();
    assert_ne!(frame(&rig), blue);

    let import = |rig: &mut Rig| {
        let (ws, file) = (rig.ws.clone(), file.clone());
        rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.import_intellij_theme(file, cx)));
    };
    import(&mut rig);
    rig.until("the imported colours", |cx| cx.read(|cx| theme::palette(cx).frame == blue));
    assert!(data.join("themes/intellij.harbor-owl/harbor-owl.theme.json").is_file());
    assert!(!data.join("plugins/intellij.harbor-owl").exists());
    let setting = rig.cx.read(Backend::appearance).unwrap();
    assert_eq!((setting.theme.as_str(), setting.sync_with_os), (REFERENCE, false));

    // Another theme and back: Settings lists the import, and its file is read again.
    choose(&mut rig, "dark");
    assert_ne!(frame(&rig), blue);
    assert!(theme_choices(&mut rig).contains(&REFERENCE.into()));
    choose(&mut rig, REFERENCE);
    assert_eq!(frame(&rig), blue);

    // Imported again with other colours it replaces the first one.
    std::fs::write(&file, THEME.replace("#0B2942", "#402942")).unwrap();
    import(&mut rig);
    let red = theme::css_color("#402942").unwrap();
    rig.until("the new colours", |cx| cx.read(|cx| theme::palette(cx).frame == red));
    assert_eq!(rig.cx.read(imported::choices).len(), 1);
}

#[gpui_kit::test]
fn a_theme_that_an_earlier_version_imported_as_a_plugin_still_works(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let installed = data(&rig.project()).join("plugins/intellij.harbor-owl");
    std::fs::create_dir_all(installed.join("themes")).unwrap();
    std::fs::write(installed.join("plugin.toml"), "id = \"intellij.harbor-owl\"\n").unwrap();
    let theme = ide_gpui::plugins::convert_intellij_theme(THEME).unwrap();
    std::fs::write(installed.join("themes/harbor-owl.theme.json"), serde_json::to_string(&theme).unwrap()).unwrap();
    let before = files(&installed);

    assert!(theme_choices(&mut rig).contains(&REFERENCE.into()));
    choose(&mut rig, REFERENCE);
    assert_eq!(frame(&rig), theme::css_color("#0b2942").unwrap());
    assert!(files(&installed) == before);
}
