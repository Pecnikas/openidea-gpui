use super::*;
use crate::settings::jetbrains::{
    JETBRAINS_MARKER, JETBRAINS_MAX_TEXT, expand_user_home, jetbrains_plugins_dir, read_jetbrains_folder,
    read_jetbrains_settings,
};
use crate::settings::layers::{PROJECT_FILE, defaults_json, key_segments, plugin_setting, sanitize_layer};
use ide_core::project_dir;
use ide_core::settings::{ProjectStructureSettings, Settings};
use serde_json::Value as Json;
use serde_json::json;
use std::collections::BTreeMap;

use std::path::Path;

#[test]
fn a_reader_reads_each_project_as_its_own_store_would() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config");
    let workspace = tmp.path().join("workspace");
    let members: Vec<_> = ["a", "b", "c"].iter().map(|n| tmp.path().join(n)).collect();
    for dir in members.iter().chain([&config]) {
        std::fs::create_dir_all(dir).unwrap();
    }
    crate::project::workspace::Workspace::save(&workspace, "Shop", members.clone(), true).unwrap();
    let project_file = |root: &Path, text: &str| {
        let file = project_dir::path(root, PROJECT_FILE);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    };
    project_file(&members[0], "[editor]\ntabSize = 8\n");
    // A project can't loosen the user's agent limits, nor hold user-only settings.
    project_file(&members[1], "[agentSecurity]\nblockedCommands = [\"curl\"]\nallowedCommands = [\"rm\"]\n");
    project_file(&members[2], "[editor]\ntabSize = \"wide\"\n");
    let global = config.join(PROJECT_FILE);
    let mut reader = ProjectSettingsReader::new(&config);
    let roots: Vec<_> = members.iter().chain([&workspace]).collect();
    let expect_same = |reader: &mut ProjectSettingsReader, state: &str| {
        for root in &roots {
            let read = serde_json::to_value(reader.effective(root)).unwrap();
            let loaded = serde_json::to_value(SettingsStore::load(&config, Some(root)).effective()).unwrap();
            assert_eq!(read, loaded, "{state}: {}", root.display());
        }
    };
    expect_same(&mut reader, "no user settings");
    std::fs::write(&global, "[editor]\nfontSize = 15\n[agentSecurity]\nblockedCommands = [\"sudo\"]\n").unwrap();
    expect_same(&mut reader, "user settings written");
    assert_eq!(reader.effective(&members[0]).editor.font_size, 15.0);
    let limited = reader.effective(&members[1]).agent_security;
    assert_eq!(limited.blocked_commands, ["sudo", "curl"]);
    assert!(limited.allowed_commands.is_empty(), "{:?}", limited.allowed_commands);
    let invalid = reader.effective(&members[2]);
    assert_eq!((invalid.editor.font_size, invalid.editor.tab_size), (15.0, Settings::default().editor.tab_size));
    std::fs::write(&global, "[editor]\nfontSize = 11\n").unwrap();
    expect_same(&mut reader, "user settings changed");
    std::fs::write(&global, "[editor\nfontSize = 11\n").unwrap();
    expect_same(&mut reader, "user settings not TOML");
    std::fs::write(&global, "[editor]\nfontSize = \"big\"\n").unwrap();
    expect_same(&mut reader, "user settings of the wrong type");
    std::fs::remove_file(&global).unwrap();
    expect_same(&mut reader, "user settings removed");

    // The user settings are merged again only when their text changes.
    let mut reader = ProjectSettingsReader::new(&config);
    let merges = |reader: &mut ProjectSettingsReader, text: &str| {
        std::fs::write(&global, text).unwrap();
        for root in &roots {
            reader.effective(root);
        }
        reader.user_merges
    };
    assert_eq!(merges(&mut reader, "[editor]\nfontSize = 11\n"), 1);
    assert_eq!(merges(&mut reader, "[editor]\nfontSize = 11\n"), 1);
    assert_eq!(merges(&mut reader, "[editor]\nfontSize = 12\n"), 2);
    assert_eq!(merges(&mut reader, "[editor]\nfontSize = 11\n"), 3);
    assert_eq!(reader.effective(&workspace).general.project_name, "Shop");

    // Reading one project again follows its file and the user's.
    let store = SettingsStore::load(&config, Some(&workspace));
    for (user, project) in [(11, 8), (11, 6), (12, 6), (12, 6)] {
        std::fs::write(&global, format!("[editor]\nfontSize = {user}\n")).unwrap();
        project_file(&members[0], &format!("[editor]\ntabSize = {project}\n"));
        let read = store.effective_for(&members[0]);
        assert_eq!(read, store.for_project(&members[0]).effective());
        assert_eq!((read.editor.font_size, read.editor.tab_size), (user as f32, project));
    }
    std::fs::remove_file(project_dir::path(&members[0], PROJECT_FILE)).unwrap();
    assert_eq!(store.effective_for(&members[0]), store.for_project(&members[0]).effective());
}

#[test]
fn initializes_global_locale_once() {
    let config = tempfile::tempdir().unwrap();
    initialize_global_locale(config.path(), || Some("tr-TR".into())).unwrap();
    let written = std::fs::read_to_string(config.path().join("settings.toml")).unwrap();
    assert_eq!(written, "[appearance]\nlocale = \"tr\"\n");
    let store = SettingsStore::load(config.path(), None);
    assert_eq!(store.effective().appearance.locale, "tr");
    store.set(SettingsScope::Global, "appearance.locale", Json::from("en")).unwrap();
    initialize_global_locale(config.path(), || panic!("existing profiles must skip detection")).unwrap();
    assert_eq!(store.reload().appearance.locale, "en");
}

#[test]
fn applies_several_global_changes_keeping_comments() {
    let config = tempfile::tempdir().unwrap();
    let file = config.path().join("settings.toml");
    std::fs::write(&file, "# mine\n[editor]\nfontSize = 13 # big\ntabSize = 2\n").unwrap();
    let store = SettingsStore::load(config.path(), None);
    let seg = |key: &str| key.split('.').map(String::from).collect::<Vec<_>>();
    let changes = vec![
        (seg("editor.fontSize"), Some(json!(15))),
        (seg("editor.tabSize"), None),
        (seg("keymapOverrides"), Some(json!({ "editor.action.x": ["Meta+K"] }))),
    ];
    store.apply_global_changes(&changes, false).unwrap();
    assert_eq!(store.reload().editor.font_size, 13.0, "a check writes nothing");
    store.apply_global_changes(&changes, true).unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.starts_with("# mine\n[editor]\nfontSize = 15 # big\n"), "{text}");
    let settings = store.effective();
    assert_eq!((settings.editor.font_size, settings.editor.tab_size), (15.0, 4));
    assert_eq!(settings.keymap_overrides["editor.action.x"], ["Meta+K"]);
    let invalid = vec![(seg("editor.fontSize"), Some(json!("big")))];
    assert!(store.apply_global_changes(&invalid, true).is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
}

#[test]
fn a_plugin_setting_keeps_the_dots_of_its_id_and_name() {
    let (config, project) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let store = SettingsStore::load(config.path(), Some(project.path()));
    let key = plugin_setting("acme.tools", "net.host");
    store.set(SettingsScope::Global, &key, json!("a.example")).unwrap();
    store.set(SettingsScope::Global, &plugin_setting("acme.tools", "size"), json!(2)).unwrap();
    let settings = store.set(SettingsScope::Project, &key, json!("b.example")).unwrap();
    assert_eq!(json!(settings.plugins["acme.tools"]), json!({ "net.host": "b.example", "size": 2 }));
    let settings = store.set(SettingsScope::Project, &key, Json::Null).unwrap();
    assert_eq!(settings.plugins["acme.tools"]["net.host"], "a.example");
    assert_eq!(key_segments("editor\u{1f}customSchemes"), ["editor\u{1f}customSchemes"], "only plugins");
}

#[test]
fn maps_os_languages_to_ui_locales() {
    for (language, expected) in [
        ("tr-TR", "tr"),
        ("fr_CA.UTF-8", "fr"),
        ("pt-BR", "pt"),
        ("zh-Hant-HK", "zh-TW"),
        ("zh_TW.UTF-8", "zh-TW"),
        ("zh-Hans-HK", "zh"),
        ("zh-Hans-CN", "zh"),
        ("xx-XX", "en"),
        ("C", "en"),
        ("", "en"),
    ] {
        assert_eq!(ui_locale_for(language), expected, "{language}");
    }
}

#[test]
fn removed_theme_named_in_a_settings_file_is_reported_for_the_notice() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = tmp.path().join("cfg");
    let proj = tmp.path().join("proj");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::create_dir_all(proj.join(".openidea")).unwrap();
    // Nothing to report without a removed id.
    std::fs::write(cfg.join("settings.toml"), "[appearance]\ntheme = \"dark\"\n").unwrap();
    assert_eq!(SettingsStore::load(&cfg, Some(&proj)).named_removed_theme(), None);
    // The theme the notice is about, and the light one for good measure.
    std::fs::write(cfg.join("settings.toml"), "[appearance]\ntheme = \"one-dark\"\n").unwrap();
    assert_eq!(SettingsStore::load(&cfg, Some(&proj)).named_removed_theme().as_deref(), Some("one-dark"));
    std::fs::write(
        cfg.join("settings.toml"),
        "[appearance]\npreferredDarkTheme = \"one-dark\"\ntheme = \"plugin:acme.themes/night\"\n",
    )
    .unwrap();
    assert_eq!(SettingsStore::load(&cfg, Some(&proj)).named_removed_theme().as_deref(), Some("one-dark"));
    // A project layer naming it wins over the global one.
    std::fs::write(proj.join(".openidea/settings.toml"), "[appearance]\ntheme = \"one-light\"\n").unwrap();
    assert_eq!(SettingsStore::load(&cfg, Some(&proj)).named_removed_theme().as_deref(), Some("one-light"));
}

#[test]
fn cmake_profiles_can_be_saved_next_to_the_other_cmake_settings() {
    let tmp = tempfile::tempdir().unwrap();
    let proj = tmp.path().join("proj");
    std::fs::create_dir_all(proj.join(".openidea")).unwrap();
    let store = SettingsStore::load(&tmp.path().join("cfg"), Some(&proj));
    store.set(SettingsScope::Project, "cmake.activeProfile", json!("Debug")).unwrap();
    store.set(SettingsScope::Project, "cmake.profiles", json!([{"name": "Debug", "enabled": true}])).unwrap();
    let cmake = SettingsStore::load(&tmp.path().join("cfg"), Some(&proj)).effective().cmake;
    assert_eq!(cmake.profiles.unwrap()[0].name, "Debug");
    assert_eq!(cmake.active_profile, "Debug");
    store.set(SettingsScope::Project, "cmake.profiles", serde_json::Value::Null).unwrap();
    assert!(store.effective().cmake.profiles.is_none());
}

#[test]
fn compose_file_choices_are_project_settings_and_survive_reload() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = tmp.path().join("cfg");
    let proj = tmp.path().join("proj");
    std::fs::create_dir_all(proj.join(".openidea")).unwrap();
    let store = SettingsStore::load(&cfg, Some(&proj));
    let choices = json!({"docker/stack.yml": "kept", "manifest.yml": "excluded"});
    store.set(SettingsScope::Project, "files.composeFileOverrides", choices.clone()).unwrap();
    let loaded = SettingsStore::load(&cfg, Some(&proj)).effective();
    assert_eq!(serde_json::to_value(&loaded.files.compose_file_overrides).unwrap(), choices);
    assert!(SettingsStore::load(&cfg, None).effective().files.compose_file_overrides.is_empty());
    assert!(store.set(SettingsScope::Project, "files.composeFileOverrides", json!({"bad.yml": "yes"})).is_err());
    assert_eq!(serde_json::to_value(&store.effective().files.compose_file_overrides).unwrap(), choices);
}

#[test]
fn custom_color_schemes_are_user_settings_and_survive_reload() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = tmp.path().join("cfg");
    let proj = tmp.path().join("proj");
    std::fs::create_dir_all(proj.join(".openidea")).unwrap();
    let store = SettingsStore::load(&cfg, Some(&proj));
    let schemes = json!({"custom-forest": {"name": "Forest", "parent": "dark", "attributes": {
        "keyword": {"foreground": "#99dd77", "bold": true}
    }}});
    store.set(SettingsScope::Global, "editor.customSchemes", schemes.clone()).unwrap();
    store.set(SettingsScope::Global, "editor.colorScheme", json!("custom-forest")).unwrap();
    let loaded = SettingsStore::load(&cfg, Some(&proj)).effective();
    assert_eq!(loaded.editor.color_scheme, "custom-forest");
    assert_eq!(serde_json::to_value(&loaded.editor.custom_schemes).unwrap(), schemes);
    assert!(store.set(SettingsScope::Project, "editor.customSchemes", schemes.clone()).is_err());
    assert!(
        store
            .set(SettingsScope::Project, "editor.customSchemes.custom-other", schemes["custom-forest"].clone())
            .is_err()
    );
    assert!(store.set(SettingsScope::Project, "editor", json!({"customSchemes": schemes})).is_err());
    std::fs::write(
        proj.join(".openidea/settings.toml"),
        "[editor.customSchemes.custom-forest]\nname = \"Project\"\nparent = \"light\"\nattributes = {}\n",
    )
    .unwrap();
    assert_eq!(store.reload().editor.custom_schemes["custom-forest"].name, "Forest");
    store.set(SettingsScope::Global, "editor.customSchemes", json!({})).unwrap();
    assert!(SettingsStore::load(&cfg, Some(&proj)).effective().editor.custom_schemes.is_empty());
}

#[test]
fn maven_compile_goal_overrides_are_loaded_per_project_and_can_be_cleared() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = tmp.path().join("cfg");
    let project = tmp.path().join("project");
    let other = tmp.path().join("other");
    std::fs::create_dir_all(project.join(".openidea")).unwrap();
    std::fs::write(
        project.join(".openidea/settings.toml"),
        "[languages.java.maven]\nignoredCompileGoals = [\"org.apache.maven.plugins:maven-jar-plugin:jar\"]\n",
    )
    .unwrap();
    let store = SettingsStore::load(&cfg, Some(&project));
    assert_eq!(
        store.effective().languages.java.maven.ignored_compile_goals,
        ["org.apache.maven.plugins:maven-jar-plugin:jar"]
    );
    assert!(!store.effective().languages.java.maven.delegate_build);
    assert!(SettingsStore::load(&cfg, Some(&other)).effective().languages.java.maven.ignored_compile_goals.is_empty());
    store
        .set(SettingsScope::Global, "languages.java.maven.ignoredCompileGoals", json!(["org.example:checks:check"]))
        .unwrap();
    store.set(SettingsScope::Project, "languages.java.maven.ignoredCompileGoals", json!([])).unwrap();
    assert!(
        SettingsStore::load(&cfg, Some(&project)).effective().languages.java.maven.ignored_compile_goals.is_empty()
    );
}

#[test]
fn subversion_repository_locations_are_user_settings() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = tmp.path().join("cfg");
    let proj = tmp.path().join("proj");
    std::fs::create_dir_all(proj.join(".openidea")).unwrap();
    let store = SettingsStore::load(&cfg, Some(&proj));
    store.set(SettingsScope::Global, "vcs.svn.checkoutUrls", json!(["https://svn.example.com/repos"])).unwrap();
    store.set(SettingsScope::Global, "vcs.svn.typedUrls", json!(["https://svn.example.com/repos"])).unwrap();
    // A project's own settings.toml cannot change Get from VCS's repository list.
    std::fs::write(
        proj.join(".openidea/settings.toml"),
        "[vcs.svn]\ncheckoutUrls = [\"https://evil.example.com\"]\ntypedUrls = [\"https://evil.example.com\"]\n",
    )
    .unwrap();
    let loaded = SettingsStore::load(&cfg, Some(&proj)).effective();
    assert_eq!(loaded.vcs.svn.checkout_urls, ["https://svn.example.com/repos"]);
    assert_eq!(loaded.vcs.svn.typed_urls, ["https://svn.example.com/repos"]);
}

#[test]
fn the_interpreter_list_and_its_view_options_are_user_settings() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = tmp.path().join("cfg");
    let proj = tmp.path().join("proj");
    std::fs::create_dir_all(proj.join(".openidea")).unwrap();
    let store = SettingsStore::load(&cfg, Some(&proj));
    store.set(SettingsScope::Global, "languages.python.interpreters", json!(["/envs/a/bin/python"])).unwrap();
    store.set(SettingsScope::Global, "languages.python.showInterpreterPaths", json!(false)).unwrap();
    let paths = json!({ "/envs/a/bin/python": ["/shared/lib"] });
    store.set(SettingsScope::Global, "languages.python.interpreterPaths", paths).unwrap();
    let loaded = SettingsStore::load(&cfg, Some(&proj)).effective();
    assert_eq!(loaded.languages.python.interpreters, ["/envs/a/bin/python"]);
    assert!(!loaded.languages.python.show_interpreter_paths);

    // A project's own settings.toml cannot change the IDE-wide list or its view options.
    std::fs::write(
        proj.join(".openidea/settings.toml"),
        "[languages.python]\ninterpreters = [\"/proj/bin/python\"]\n\
             hiddenInterpreters = [\"/envs/a/bin/python\"]\nhideOtherProjectInterpreters = true\n\
             showInterpreterPaths = true\n\
             [languages.python.interpreterPaths]\n\"/envs/a/bin/python\" = [\"/proj/evil\"]\n",
    )
    .unwrap();
    let loaded = SettingsStore::load(&cfg, Some(&proj)).effective();
    assert_eq!(loaded.languages.python.interpreter_paths["/envs/a/bin/python"], ["/shared/lib"]);
    assert_eq!(loaded.languages.python.interpreters, ["/envs/a/bin/python"]);
    assert!(loaded.languages.python.hidden_interpreters.is_empty());
    assert!(!loaded.languages.python.hide_other_project_interpreters);
    assert!(!loaded.languages.python.show_interpreter_paths);
}

#[test]
fn contributed_project_structure_is_merged_under_the_projects_own_and_never_written() {
    use ide_core::settings::{ModuleStructureSettings, ProjectLibrary};
    let tmp = tempfile::tempdir().unwrap();
    let (config, root) = (tmp.path().join("config"), tmp.path().join("project"));
    std::fs::create_dir_all(&root).unwrap();
    let store = SettingsStore::load(&config, Some(&root));
    store.set(SettingsScope::Project, "projectStructure.testRoots", json!(["java/app"])).unwrap();
    store.set(SettingsScope::Project, "projectStructure.unmarked", json!(["gen"])).unwrap();
    let own_guava = json!([{"name": "guava", "classes": ["lib/guava.jar"]}]);
    store.set(SettingsScope::Project, "projectStructure.libraries", own_guava).unwrap();
    let file = project_dir::path(&root, PROJECT_FILE);
    let written = std::fs::read_to_string(&file).unwrap();
    let library =
        |name: &str, jar: &str| ProjectLibrary { name: name.into(), classes: vec![jar.into()], ..Default::default() };
    let mut bazel = ProjectStructureSettings {
        source_roots: vec!["java/app".into(), "./java/lib/".into(), "gen".into()],
        excluded: vec!["out".into()],
        libraries: vec![library("guava", "bazel-out/guava.jar"), library("junit", "bazel-out/junit.jar")],
        ..Default::default()
    };
    let jdk = ModuleStructureSettings { jdk: "/jdks/21".into(), ..Default::default() };
    bazel.modules.insert("java/app".into(), jdk);

    assert!(store.set_contribution("bazel", bazel.clone()));
    let merged = store.effective().project_structure;
    // The user's Test mark and unmarked folder win; the rest is added.
    assert_eq!(
        (merged.source_roots, merged.test_roots, merged.excluded),
        (vec!["java/lib".to_owned()], vec!["java/app".to_owned()], vec!["out".to_owned()])
    );
    let libraries: Vec<_> = merged.libraries.iter().map(|l| (l.name.as_str(), l.classes[0].as_str())).collect();
    assert_eq!(libraries, [("guava", "lib/guava.jar"), ("junit", "bazel-out/junit.jar")]);
    assert_eq!(merged.modules["java/app"].jdk, "/jdks/21");
    // Never in the settings file, nor in what the Settings dialog shows and writes from.
    assert_eq!(std::fs::read_to_string(&file).unwrap(), written);
    let own = store.own().project_structure;
    assert!(own.source_roots.is_empty() && own.excluded.is_empty() && own.modules.is_empty());
    assert_eq!(own.libraries.len(), 1);
    // The user's next write keeps it; the same contribution again changes nothing.
    store.set(SettingsScope::Project, "editor.tabSize", json!(2)).unwrap();
    assert_eq!(store.effective().project_structure.excluded, ["out"]);
    assert!(!store.set_contribution("bazel", bazel));
    assert_eq!(store.contributors(), ["bazel"]);
    // An empty contribution removes it.
    assert!(store.set_contribution("bazel", ProjectStructureSettings::default()));
    assert!(store.effective().project_structure.excluded.is_empty());
    assert!(store.contributors().is_empty());
}

#[test]
fn layering_and_fallback() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = tmp.path().join("cfg");
    let proj = tmp.path().join("proj");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::create_dir_all(proj.join(".openidea")).unwrap();
    std::fs::write(cfg.join("settings.toml"), "keymap = \"vscode\"\n[editor]\nfontSize = 15\ntabSize = 2\n").unwrap();
    std::fs::write(proj.join(".openidea/settings.toml"), "[editor]\ntabSize = 8\n").unwrap();

    let s = SettingsStore::load(&cfg, Some(&proj)).effective();
    assert_eq!(s.keymap, "vscode");
    assert_eq!(s.editor.font_size, 15.0);
    assert_eq!(s.editor.tab_size, 8);
    assert_eq!(s.editor.font_family, "JetBrains Mono");

    // Invalid project layer: ignored, global still applies.
    std::fs::write(proj.join(".openidea/settings.toml"), "[editor]\ntabSize = \"wide\"\n").unwrap();
    let store = SettingsStore::load(&cfg, Some(&proj));
    assert_eq!(store.effective().editor.tab_size, 2);
    // Broken TOML in the global layer: defaults.
    std::fs::write(cfg.join("settings.toml"), "[editor\n").unwrap();
    assert_eq!(store.reload().editor.font_size, 13.0);

    let global_only = SettingsStore::load(&cfg, None);
    assert_eq!(
        global_only.set(SettingsScope::Project, "editor.fontSize", json!(1)).unwrap_err().kind,
        ide_core::error::ErrorKind::InvalidInput
    );
}

#[test]
fn action_abbreviations_round_trip_globally_and_reject_project_scope() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = tmp.path().join("cfg");
    let proj = tmp.path().join("proj");
    let store = SettingsStore::load(&cfg, Some(&proj));
    assert!(store.effective().action_abbreviations.is_empty());

    store
        .set(SettingsScope::Global, "actionAbbreviations", json!({"file.save": ["sv"], "vcs.commit": ["cm", "ci"]}))
        .unwrap();

    let reloaded = SettingsStore::load(&cfg, Some(&proj));
    assert_eq!(reloaded.effective().action_abbreviations["file.save"], vec!["sv"]);
    assert_eq!(reloaded.effective().action_abbreviations["vcs.commit"], vec!["cm", "ci"]);

    assert!(reloaded.set(SettingsScope::Project, "actionAbbreviations", json!({"file.save": ["evil"]})).is_err());

    // Even if hand-edited into a project settings file, project abbreviations must not override global ones.
    std::fs::create_dir_all(proj.join(".openidea")).unwrap();
    std::fs::write(proj.join(".openidea/settings.toml"), "[actionAbbreviations]\n\"file.save\" = [\"evil\"]\n")
        .unwrap();
    let loaded_with_proj = SettingsStore::load(&cfg, Some(&proj));
    assert_eq!(loaded_with_proj.effective().action_abbreviations["file.save"], vec!["sv"]);
}

#[test]
fn map_entry_named_by_a_path_is_written_under_its_table() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = tmp.path().join("cfg");
    let proj = tmp.path().join("proj");
    let file = proj.join(".openidea/settings.toml");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "[editor]\ntabSize = 8 # wide\n").unwrap();
    let store = SettingsStore::load(&cfg, Some(&proj));

    let key = "editor.encodings.mappings";
    let s = store.set_map_entry(SettingsScope::Project, key, "src/a.b/A.java", json!("iso-8859-15")).unwrap();
    assert_eq!(s.editor.encodings.mappings.get("src/a.b/A.java").map(String::as_str), Some("iso-8859-15"));
    assert_eq!(s.editor.tab_size, 8);
    let written = "[editor]\ntabSize = 8 # wide\n\n[editor.encodings.mappings]\n\"src/a.b/A.java\" = \"iso-8859-15\"\n";
    assert_eq!(std::fs::read_to_string(&file).unwrap(), written);

    // Setting it again changes nothing; another entry joins the table; `null` removes one.
    store.set_map_entry(SettingsScope::Project, key, "src/a.b/A.java", json!("iso-8859-15")).unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), written);
    store.set_map_entry(SettingsScope::Project, key, "web", json!("gbk")).unwrap();
    let s = store.set_map_entry(SettingsScope::Project, key, "src/a.b/A.java", Json::Null).unwrap();
    assert_eq!(s.editor.encodings.mappings.into_iter().collect::<Vec<_>>(), [("web".into(), "gbk".into())]);

    for (map, entry) in [("editor.encodings.nope", "a"), (key, "")] {
        let err = store.set_map_entry(SettingsScope::Project, map, entry, json!("gbk")).unwrap_err();
        assert_eq!(err.kind, ide_core::error::ErrorKind::InvalidInput);
    }
}

#[test]
fn an_encoding_mapping_that_is_not_a_label_does_not_drop_the_project_settings() {
    let tmp = tempfile::tempdir().unwrap();
    let proj = tmp.path().join("proj");
    std::fs::create_dir_all(proj.join(".openidea")).unwrap();
    std::fs::write(
        proj.join(".openidea/settings.toml"),
        "[editor]\ntabSize = 8\n[editor.encodings.mappings]\nsrc = \"gbk\"\ncount = 5\n",
    )
    .unwrap();
    let s = SettingsStore::load(&tmp.path().join("cfg"), Some(&proj)).effective();
    assert_eq!(s.editor.tab_size, 8);
    assert_eq!(s.editor.encodings.mappings.into_iter().collect::<Vec<_>>(), [("src".into(), "gbk".into())]);
}

#[test]
fn set_console_log_colors() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = tmp.path().join("cfg");
    let proj = tmp.path().join("proj");
    std::fs::create_dir_all(&cfg).unwrap();
    let store = SettingsStore::load(&cfg, Some(&proj));

    let s = store.set(SettingsScope::Global, "console.logColors.error", json!("#ff0000")).unwrap();
    assert_eq!(s.console.log_colors.error, "#ff0000");
    assert!(!s.console.log_colors.enabled, "off by default");
    let s = store.set(SettingsScope::Global, "console.logColors.enabled", json!(true)).unwrap();
    assert!(s.console.log_colors.enabled);
    assert_eq!(s.console.log_colors.error, "#ff0000");
}

#[test]
fn set_preserves_comments_and_validates() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = tmp.path().join("cfg");
    let proj = tmp.path().join("proj");
    std::fs::create_dir_all(&cfg).unwrap();
    let original = "# My settings\n\n[editor]\n# bigger is better\nfontSize = 14 # pt\nsoftWrap = true\n";
    std::fs::write(cfg.join("settings.toml"), original).unwrap();
    let store = SettingsStore::load(&cfg, Some(&proj));

    let s = store.set(SettingsScope::Global, "editor.fontSize", json!(16)).unwrap();
    assert_eq!(s.editor.font_size, 16.0);
    assert!(s.editor.soft_wrap);
    let text = std::fs::read_to_string(cfg.join("settings.toml")).unwrap();
    assert_eq!(text, "# My settings\n\n[editor]\n# bigger is better\nfontSize = 16 # pt\nsoftWrap = true\n");

    let s = store.set(SettingsScope::Global, "appearance.theme", json!("light")).unwrap();
    assert_eq!(s.appearance.theme, "light");
    let s = store.set(SettingsScope::Global, "files.exclude", json!(["**/dist"])).unwrap();
    assert_eq!(s.files.exclude, vec!["**/dist".to_string()]);
    let s = store.set(SettingsScope::Global, "editor.lineHeight", json!(22.5)).unwrap();
    assert_eq!(s.editor.line_height, 22.5);
    // An unset optional field (null) inside an object is left out.
    let ssh = json!([{ "id": "a", "name": "mac", "host": "macmini", "port": null, "user": "" }]);
    let s = store.set(SettingsScope::Global, "ssh.configs", ssh).unwrap();
    assert_eq!(s.ssh.configs[0].port, None);
    assert!(!std::fs::read_to_string(cfg.join("settings.toml")).unwrap().contains("port"));
    // Map-valued setting whose keys contain dots, replaced as a whole.
    let s = store
        .set(SettingsScope::Global, "appearance.statusBarWidgets", json!({"perf.memory": true, "editor.caret": false}))
        .unwrap();
    assert_eq!(s.appearance.status_bar_widgets.get("perf.memory"), Some(&true));
    let s = store.set(SettingsScope::Global, "appearance.statusBarWidgets", json!({"editor.caret": false})).unwrap();
    assert_eq!(s.appearance.status_bar_widgets.len(), 1);
    // One entry of a map setting, set and removed on its own.
    let s = store
        .set(
            SettingsScope::Global,
            "languageServers.rust-analyzer",
            json!({"args": ["--log"], "initializationOptions": {"check": {"command": "clippy"}}}),
        )
        .unwrap();
    let ra = &s.language_servers["rust-analyzer"];
    assert!(ra.enabled);
    assert_eq!(ra.args.as_deref(), Some(&["--log".to_string()][..]));
    assert_eq!(ra.initialization_options, Some(json!({"check": {"command": "clippy"}})));
    assert_eq!(
        store.set(SettingsScope::Global, "languageServers.rust-analyzer", json!({"enabled": "no"})).unwrap_err().kind,
        ide_core::error::ErrorKind::InvalidInput
    );
    let s = store.set(SettingsScope::Global, "languageServers.rust-analyzer", json!(null)).unwrap();
    assert!(s.language_servers.is_empty());
    // New parent tables stay implicit: no empty `[languageServers]` header.
    let fresh = tmp.path().join("fresh");
    let s = SettingsStore::load(&fresh, None)
        .set(SettingsScope::Global, "languageServers.ruff.languages", json!(["python"]))
        .unwrap();
    assert!(s.language_servers["ruff"].is_custom());
    let text = std::fs::read_to_string(fresh.join("settings.toml")).unwrap();
    assert_eq!(text, "[languageServers.ruff]\nlanguages = [\"python\"]\n");
    // A whole new entry: a table of its own, still under an implicit parent.
    let added = tmp.path().join("added");
    let s = SettingsStore::load(&added, None)
        .set(
            SettingsScope::Global,
            "languageServers.ruff",
            json!({"command": "ruff", "args": ["server"], "languages": ["python"]}),
        )
        .unwrap();
    assert_eq!(s.language_servers["ruff"].command, "ruff");
    let text = std::fs::read_to_string(added.join("settings.toml")).unwrap();
    assert_eq!(text, "[languageServers.ruff]\nargs = [\"server\"]\ncommand = \"ruff\"\nlanguages = [\"python\"]\n");

    let s = store.set(SettingsScope::Global, "languages.ruff.configurationDirectory", json!("shared/ruff")).unwrap();
    assert_eq!(s.languages.ruff.configuration_directory, "shared/ruff");

    // Project layer is created on demand and wins.
    let s = store.set(SettingsScope::Project, "editor.fontSize", json!(12)).unwrap();
    assert_eq!(s.editor.font_size, 12.0);
    assert_eq!(std::fs::read_to_string(proj.join(".openidea/settings.toml")).unwrap(), "[editor]\nfontSize = 12\n");
    let s = store.set(SettingsScope::Project, "editor.fontSize", json!(null)).unwrap();
    assert_eq!(s.editor.font_size, 16.0);

    let err = |key: &str, v: Json| store.set(SettingsScope::Global, key, v).unwrap_err().kind;
    assert_eq!(err("editor.fontSize", json!("huge")), ide_core::error::ErrorKind::InvalidInput);
    assert_eq!(err("editor.nope", json!(1)), ide_core::error::ErrorKind::InvalidInput);
    assert_eq!(err("editor..x", json!(1)), ide_core::error::ErrorKind::InvalidInput);
    assert_eq!(store.effective().editor.font_size, 16.0);

    let reloaded = SettingsStore::load(&cfg, Some(&proj)).effective();
    assert_eq!(reloaded, store.effective());
}

#[test]
fn code_insight_limit_validates_both_layers_and_survives_reload() {
    let cfg = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let store = SettingsStore::load(cfg.path(), Some(project.path()));
    let key = "editor.maxCodeInsightFileSizeMb";
    let limit = |s: Settings| serde_json::to_value(s).unwrap()["editor"]["maxCodeInsightFileSizeMb"].clone();
    assert_eq!(limit(store.effective()), json!(5));
    assert_eq!(limit(store.set(SettingsScope::Global, key, json!(1)).unwrap()), json!(1));
    assert_eq!(limit(store.set(SettingsScope::Project, key, json!(50)).unwrap()), json!(50));
    store.set(SettingsScope::Project, "editor.tabSize", json!(8)).unwrap();
    for bad in [json!(0), json!(51), json!(1.5), json!("10")] {
        let settings = store.set(SettingsScope::Project, key, bad).unwrap();
        assert_eq!(settings.editor.tab_size, 8);
        assert_eq!(limit(settings), json!(5));
    }
    assert_eq!(limit(SettingsStore::load(cfg.path(), Some(project.path())).effective()), json!(5));
}

#[test]
fn unset_settings_keep_their_defaults_json_shape() {
    // `SettingsStore::set` validates a key path against this JSON: a new field that
    // serializes away when unset (`skip_serializing_if`) cannot be written.
    let commit = defaults_json()["vcs"]["commit"].clone();
    assert_eq!(
        commit,
        json!({
            "nonModal": true,
            "clearInitialMessage": true,
            "analyzeCode": true,
            "postponeSlowChecks": true,
            "checkTodo": false,
            "reformat": false,
            "optimizeImports": false,
            "cleanup": false,
            "fixOnCommit": false,
            "blankLineAfterSubject": true,
            "limitSubject": true,
            "subjectLimit": 72,
            "limitBody": false,
            "bodyLimit": 72,
            "showRightMargin": true,
            "wrapAtMargin": false,
            "disabledPluginChecks": [],
            "doubleClickOpensDiff": null,
            "includeChangesByDefault": true,
            "commitAllWhenNothingStaged": true,
            "agentInstructions": "",
            "agent": "",
            "agentModel": "",
            "agentEffort": "",
            "agentButton": true,
        })
    );
}

#[test]
fn tri_state_commit_setting_writes_and_clears() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = tmp.path().join("cfg");
    let store = SettingsStore::load(&cfg, None);
    assert_eq!(store.effective().vcs.commit.double_click_opens_diff, None);
    // A layer without the key: the unset state.
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(cfg.join("settings.toml"), "[vcs.commit]\nnonModal = false\n").unwrap();
    assert_eq!(store.reload().vcs.commit.double_click_opens_diff, None);

    for on in [true, false] {
        let s = store.set(SettingsScope::Global, "vcs.commit.doubleClickOpensDiff", json!(on)).unwrap();
        assert_eq!(s.vcs.commit.double_click_opens_diff, Some(on));
        assert!(!store.effective().vcs.commit.non_modal);
        assert_eq!(
            std::fs::read_to_string(cfg.join("settings.toml")).unwrap(),
            format!("[vcs.commit]\nnonModal = false\ndoubleClickOpensDiff = {on}\n")
        );
        assert_eq!(SettingsStore::load(&cfg, None).effective().vcs.commit.double_click_opens_diff, Some(on));
    }

    // `null` removes the key from the layer: back to following the interface.
    let s = store.set(SettingsScope::Global, "vcs.commit.doubleClickOpensDiff", json!(null)).unwrap();
    assert_eq!(s.vcs.commit.double_click_opens_diff, None);
    assert_eq!(std::fs::read_to_string(cfg.join("settings.toml")).unwrap(), "[vcs.commit]\nnonModal = false\n");
    // A layer already lacking the table keeps its other keys when the key is set.
    let fresh = tmp.path().join("fresh");
    let store = SettingsStore::load(&fresh, None);
    let s = store.set(SettingsScope::Global, "vcs.commit.doubleClickOpensDiff", json!(true)).unwrap();
    assert_eq!(s.vcs.commit.double_click_opens_diff, Some(true));
    assert!(s.vcs.commit.non_modal);
    assert_eq!(
        std::fs::read_to_string(fresh.join("settings.toml")).unwrap(),
        "[vcs.commit]\ndoubleClickOpensDiff = true\n"
    );
    // Wrong types are still rejected.
    assert_eq!(
        store.set(SettingsScope::Global, "vcs.commit.doubleClickOpensDiff", json!("yes")).unwrap_err().kind,
        ide_core::error::ErrorKind::InvalidInput
    );
}

#[test]
fn commit_inclusion_options_persist() {
    let tmp = tempfile::tempdir().unwrap();
    let store = SettingsStore::load(tmp.path(), None);
    assert!(store.effective().vcs.commit.include_changes_by_default);
    let settings = store.set(SettingsScope::Global, "vcs.commit.includeChangesByDefault", json!(false)).unwrap();
    assert!(!settings.vcs.commit.include_changes_by_default);
    assert!(settings.vcs.commit.commit_all_when_nothing_staged);
    store.set(SettingsScope::Global, "vcs.commit.commitAllWhenNothingStaged", json!(false)).unwrap();
    let reloaded = SettingsStore::load(tmp.path(), None).effective();
    assert!(!reloaded.vcs.commit.include_changes_by_default);
    assert!(!reloaded.vcs.commit.commit_all_when_nothing_staged);
}

#[test]
fn inspection_profiles_live_in_their_layers() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = tmp.path().join("cfg");
    let proj = tmp.path().join("proj");
    std::fs::create_dir_all(&cfg).unwrap();
    let store = SettingsStore::load(&cfg, Some(&proj));
    store.set(SettingsScope::Global, "inspections.default", json!({"lsp:ruff:F401": {"enabled": false}})).unwrap();
    store.set(SettingsScope::Project, "inspections.project", json!({"lsp:ruff": {"severity": "typo"}})).unwrap();
    let s = store.set(SettingsScope::Project, "inspections.profile", json!("project")).unwrap();
    assert_eq!(s.inspections.profile, "project");
    assert_eq!(s.inspections.default["lsp:ruff:F401"].enabled, Some(false));
    assert_eq!(s.inspections.project["lsp:ruff"].severity, Some(ide_core::settings::InspectionLevel::Typo));
    assert!(store.set(SettingsScope::Project, "inspections.project", json!({"x": {"severity": "loud"}})).is_err());
    let global = std::fs::read_to_string(cfg.join("settings.toml")).unwrap();
    assert!(!global.contains("profile"), "{global}");
}

#[test]
fn settings_bundle_round_trips_and_rejects_invalid_files() {
    let tmp = tempfile::tempdir().unwrap();
    let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
    std::fs::create_dir_all(&a).unwrap();
    let source = SettingsStore::load(&a, None);
    source.set(SettingsScope::Global, "editor.fontSize", json!(17)).unwrap();
    source.set(SettingsScope::Global, "general.powerSaveMode", json!(true)).unwrap();
    let file = tmp.path().join("settings.json");
    let storage = BTreeMap::from([("openidea.macros.v1".to_owned(), "[]".to_owned())]);
    source.export_bundle(&file, storage.clone()).unwrap();

    let target = SettingsStore::load(&b, None);
    let (settings, imported) = target.import_bundle(&file).unwrap();
    assert_eq!(settings.editor.font_size, 17.0);
    assert!(settings.general.power_save_mode);
    assert_eq!(imported, storage);
    assert_eq!(target.effective(), source.effective());

    let bad = tmp.path().join("bad.json");
    std::fs::write(&bad, r#"{"format":"openidea-settings","version":1,"settings":"[editor]\nfontSize = \"x\"\n"}"#)
        .unwrap();
    assert!(target.import_bundle(&bad).is_err());
    std::fs::write(&bad, r#"{"format":"other","version":1,"settings":""}"#).unwrap();
    assert!(target.import_bundle(&bad).is_err());
    assert_eq!(target.effective().editor.font_size, 17.0);
}

#[test]
fn reads_jetbrains_settings_archives() {
    use std::io::Write;
    let tmp = tempfile::tempdir().unwrap();
    let write = |name: &str, entries: &[(&str, &str)]| {
        let path = tmp.path().join(name);
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        for (entry, text) in entries {
            zip.start_file(*entry, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        path
    };
    let ok = write(
        "settings.zip",
        &[
            (JETBRAINS_MARKER, ""),
            ("colors/_@user_Darcula.icls", "<scheme name=\"_@user_Darcula\"/>"),
            ("options/dataSources.local.xml", "<component/>"),
            ("options/dataSources.xml", "<component/>"),
            ("options/editor-font.xml", "<application/>"),
            ("options/vcs.xml", "<application/>"),
            ("keymaps/macOS.xml", "<keymap/>"),
            ("keymaps/nested/ignored.xml", "<keymap/>"),
            ("codestyles/Default.xml", "<code_scheme/>"),
            ("templates/Python.xml", "<templateSet name=\"Python\"/>"),
            ("templates/nested/ignored.xml", "<templateSet/>"),
            ("templates/ignored.txt", "not XML"),
            ("inspection/Strict.xml", "<profile/>"),
            ("installed.txt", "IdeaVIM\n"),
            ("disabled_plugins.txt", ""),
            ("options/mac/keymap.xml", "<application/>"),
            ("options/terminal-font.xml", "<application/>"),
        ],
    );
    let read = read_jetbrains_settings(&ok).unwrap();
    assert_eq!(read.entries.len(), 17);
    assert_eq!(
        read.files.keys().collect::<Vec<_>>(),
        [
            "codestyles/Default.xml",
            "colors/_@user_Darcula.icls",
            "disabled_plugins.txt",
            "inspection/Strict.xml",
            "installed.txt",
            "keymaps/macOS.xml",
            "options/dataSources.local.xml",
            "options/dataSources.xml",
            "options/editor-font.xml",
            "options/mac/keymap.xml",
            "options/terminal-font.xml",
            "templates/Python.xml"
        ]
    );
    assert!(read_jetbrains_settings(&write("other.zip", &[("options/editor.xml", "")])).is_err());
    std::fs::write(tmp.path().join("plain.zip"), "not a zip").unwrap();
    assert!(read_jetbrains_settings(&tmp.path().join("plain.zip")).is_err());
}

#[test]
fn reads_a_jetbrains_ides_own_settings_folder_like_an_exported_archive() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("IntelliJIdea2025.2");
    let put = |name: &str, text: &str| {
        let path = config.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    put("colors/_@user_Darcula.icls", "<scheme name=\"_@user_Darcula\"/>");
    put("colors/nested/ignored.icls", "<scheme/>");
    put("options/dataSources.xml", "<component/>");
    put("options/dataSources.local.xml", "<component/>");
    put("options/editor-font.xml", "<application/>");
    put("options/vcs.xml", "<application/>");
    put("options/mac/keymap.xml", "<application/>");
    put("keymaps/macOS.xml", "<keymap/>");
    put("codestyles/Default.xml", "<code_scheme/>");
    put("templates/Python.xml", "<templateSet name=\"Python\"/>");
    put("templates/nested/ignored.xml", "<templateSet/>");
    put("inspection/Strict.xml", "<profile/>");
    put("disabled_plugins.txt", "Docker\n");
    let jar = |name: &str, entries: &[(&str, &str)]| {
        use std::io::Write;
        let path = config.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        for (entry, text) in entries {
            zip.start_file(*entry, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    };
    put("plugins/Tools/lib/tools.jar", "not a jar");
    jar("plugins/IdeaVim/lib/a-deps.jar", &[("a.class", "")]);
    jar(
        "plugins/IdeaVim/lib/vim.jar",
        &[("META-INF/plugin.xml", "<idea-plugin>\n<!-- <id>old</id> --><id> IdeaVIM </id><name>IdeaVim</name>")],
    );
    jar("plugins/grep.jar", &[("META-INF/plugin.xml", "<idea-plugin><name>GrepConsole</name></idea-plugin>")]);

    let read = read_jetbrains_settings(&config).unwrap();
    assert_eq!(
        read.files.keys().collect::<Vec<_>>(),
        [
            "codestyles/Default.xml",
            "colors/_@user_Darcula.icls",
            "disabled_plugins.txt",
            "inspection/Strict.xml",
            "installed.txt",
            "keymaps/macOS.xml",
            "options/dataSources.local.xml",
            "options/dataSources.xml",
            "options/editor-font.xml",
            "options/mac/keymap.xml",
            "templates/Python.xml"
        ]
    );
    assert_eq!(read.files["installed.txt"], "GrepConsole\nIdeaVIM");
    assert_eq!(read.files["disabled_plugins.txt"], "Docker\n");
    assert_eq!(
        read.entries,
        [
            "options/dataSources.local.xml",
            "options/dataSources.xml",
            "options/editor-font.xml",
            "options/vcs.xml",
            "options/mac/keymap.xml",
            "colors/_@user_Darcula.icls",
            "keymaps/macOS.xml",
            "codestyles/Default.xml",
            "templates/Python.xml",
            "inspection/Strict.xml",
            "disabled_plugins.txt",
            "installed.txt"
        ]
    );

    assert!(read_jetbrains_settings(&tmp.path().join("missing")).is_err());
    let empty = tmp.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    assert!(read_jetbrains_settings(&empty).is_err(), "a folder without options/ is not a settings folder");
}

#[test]
fn reads_jdks_and_maven_defaults_with_this_machines_home() {
    let tmp = tempfile::tempdir().unwrap();
    let options = tmp.path().join("options");
    std::fs::create_dir_all(&options).unwrap();
    std::fs::write(options.join("jdk.table.xml"), r#"<homePath value="$USER_HOME$/.jdks/corretto-17" />"#).unwrap();
    std::fs::write(options.join("project.default.xml"), r#"<option name="localRepository" value="$USER_HOME$/m2" />"#)
        .unwrap();
    std::fs::write(options.join("gradle.settings.xml"), r#"<option value="$USER_HOME$/gradle" />"#).unwrap();
    std::fs::write(options.join("dataSources.xml"), r#"<option value="$USER_HOME$/app.db" />"#).unwrap();
    std::fs::write(options.join("editor.xml"), "$USER_HOME$").unwrap();
    let mut files = read_jetbrains_folder(tmp.path()).unwrap().files;
    expand_user_home(&mut files, "/home/me/");
    assert_eq!(files["options/jdk.table.xml"], r#"<homePath value="/home/me/.jdks/corretto-17" />"#);
    assert_eq!(files["options/project.default.xml"], r#"<option name="localRepository" value="/home/me/m2" />"#);
    assert_eq!(files["options/gradle.settings.xml"], r#"<option value="/home/me/gradle" />"#);
    assert_eq!(files["options/dataSources.xml"], r#"<option value="$USER_HOME$/app.db" />"#);
    assert_eq!(files["options/editor.xml"], "$USER_HOME$", "only files with paths are expanded");
}

#[cfg(unix)]
#[test]
fn project_settings_are_not_written_through_a_link_out_of_the_project() {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().unwrap();
    let cfg = tmp.path().join("cfg");
    let other = tmp.path().join("other/.openidea");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("settings.toml"), "[editor]\ntabSize = 8\n").unwrap();
    let theirs = || std::fs::read_to_string(other.join("settings.toml")).unwrap();

    // The file is a link.
    let proj = tmp.path().join("proj");
    std::fs::create_dir_all(proj.join(".openidea")).unwrap();
    symlink(other.join("settings.toml"), proj.join(".openidea/settings.toml")).unwrap();
    let store = SettingsStore::load(&cfg, Some(&proj));
    assert!(store.set(SettingsScope::Project, "editor.tabSize", json!(2)).is_err());
    assert_eq!(theirs(), "[editor]\ntabSize = 8\n");
    assert_ne!(store.effective().editor.tab_size, 8, "the other file's settings are not read either");
    assert_ne!(store.layer(SettingsScope::Project).editor.tab_size, 8);
    assert_ne!(store.reader().effective(&proj).editor.tab_size, 8, "nor when several projects are read");

    // `.openidea` is a link.
    let linked = tmp.path().join("linked");
    std::fs::create_dir_all(&linked).unwrap();
    symlink(&other, linked.join(".openidea")).unwrap();
    let store = SettingsStore::load(&cfg, Some(&linked));
    assert_ne!(store.effective().editor.tab_size, 8);
    assert!(store.set(SettingsScope::Project, "editor.tabSize", json!(2)).is_err());
    assert_eq!(theirs(), "[editor]\ntabSize = 8\n");

    // A link that stays in the project is followed.
    let inside = tmp.path().join("inside");
    std::fs::create_dir_all(inside.join(".openidea")).unwrap();
    std::fs::write(inside.join("shared.toml"), "").unwrap();
    symlink(inside.join("shared.toml"), inside.join(".openidea/settings.toml")).unwrap();
    let store = SettingsStore::load(&cfg, Some(&inside));
    store.set(SettingsScope::Project, "editor.tabSize", json!(2)).unwrap();
    assert!(std::fs::read_to_string(inside.join("shared.toml")).unwrap().contains("tabSize = 2"));
}

#[cfg(unix)]
#[test]
fn jetbrains_folder_does_not_follow_symlinks() {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config");
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("editor-font.xml"), "outside").unwrap();
    std::fs::write(outside.join("theme.icls"), "outside").unwrap();
    symlink(&outside, config.join("options")).unwrap();
    assert!(read_jetbrains_settings(&config).is_err(), "options/ must be a real directory");

    std::fs::remove_file(config.join("options")).unwrap();
    std::fs::create_dir(config.join("options")).unwrap();
    symlink(outside.join("editor-font.xml"), config.join("options/editor-font.xml")).unwrap();
    for sub in ["colors", "keymaps", "codestyles", "templates", "inspection", "plugins"] {
        symlink(&outside, config.join(sub)).unwrap();
    }
    let read = read_jetbrains_settings(&config).unwrap();
    assert!(read.entries.is_empty());
    assert!(read.files.is_empty());
    // The settings folder itself can be one.
    symlink(&config, tmp.path().join("linked")).unwrap();
    assert!(read_jetbrains_settings(&tmp.path().join("linked")).is_ok());

    // A plugin folder whose lib/ is a link.
    std::fs::remove_file(config.join("plugins")).unwrap();
    std::fs::create_dir_all(config.join("plugins/Linked")).unwrap();
    let mut zip = zip::ZipWriter::new(std::fs::File::create(outside.join("p.jar")).unwrap());
    zip.start_file("META-INF/plugin.xml", zip::write::SimpleFileOptions::default()).unwrap();
    std::io::Write::write_all(&mut zip, b"<id>linked</id>").unwrap();
    zip.finish().unwrap();
    symlink(&outside, config.join("plugins/Linked/lib")).unwrap();
    assert!(read_jetbrains_settings(&config).unwrap().files.is_empty());
}

#[test]
fn finds_the_plugins_of_a_jetbrains_settings_folder() {
    let home = Path::new("/home/u");
    let env = |vars: &'static [(&'static str, &'static str)]| {
        move |key: &str| vars.iter().find(|(k, _)| *k == key).map(|(_, v)| std::ffi::OsString::from(v))
    };
    let config = home.join(".config/JetBrains/IdeaIC2024.1");
    assert_eq!(
        jetbrains_plugins_dir(&config, true, env(&[("HOME", "/home/u")])),
        home.join(".local/share/JetBrains/IdeaIC2024.1")
    );
    assert_eq!(
        jetbrains_plugins_dir(
            Path::new("/c/Google/AndroidStudio2025.1"),
            true,
            env(&[("HOME", "/home/u"), ("XDG_CONFIG_HOME", "/c"), ("XDG_DATA_HOME", "/d")])
        ),
        Path::new("/d/Google/AndroidStudio2025.1")
    );
    // Elsewhere (an unpacked export, macOS, Windows) the plugins sit in the folder.
    let other = Path::new("/tmp/PyCharm2025.2");
    assert_eq!(jetbrains_plugins_dir(other, true, env(&[("HOME", "/home/u")])), other.join("plugins"));
    assert_eq!(jetbrains_plugins_dir(&config, false, env(&[("HOME", "/home/u")])), config.join("plugins"));
}

#[test]
fn jetbrains_folder_and_archive_bound_mapped_template_text() {
    use std::io::Write;

    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir(tmp.path().join("options")).unwrap();
    std::fs::create_dir(tmp.path().join("templates")).unwrap();
    std::fs::write(tmp.path().join("options/editor-font.xml"), vec![b'x'; JETBRAINS_MAX_TEXT as usize + 1]).unwrap();
    let large = vec![b'x'; JETBRAINS_MAX_TEXT as usize + 1];
    std::fs::write(tmp.path().join("templates/Python.xml"), &large).unwrap();
    let read = read_jetbrains_settings(tmp.path()).unwrap();
    assert_eq!(read.files["options/editor-font.xml"].len(), JETBRAINS_MAX_TEXT as usize);
    assert_eq!(read.files["templates/Python.xml"].len(), JETBRAINS_MAX_TEXT as usize);

    let archive = tmp.path().join("settings.zip");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
    zip.start_file(JETBRAINS_MARKER, zip::write::SimpleFileOptions::default()).unwrap();
    zip.start_file("templates/Python.xml", zip::write::SimpleFileOptions::default()).unwrap();
    zip.write_all(&large).unwrap();
    zip.finish().unwrap();
    let read = read_jetbrains_settings(&archive).unwrap();
    assert_eq!(read.files["templates/Python.xml"].len(), JETBRAINS_MAX_TEXT as usize);
}

#[test]
fn main_toolbar_can_be_set_and_reset() {
    let tmp = tempfile::tempdir().unwrap();
    let store = SettingsStore::load(tmp.path(), None);
    let s = store
        .set(
            SettingsScope::Global,
            "appearance.mainToolbar",
            json!({"left": ["project"], "right": [], "hidden": ["vcs.branch"]}),
        )
        .unwrap();
    let toolbar = s.appearance.main_toolbar.unwrap();
    assert_eq!(toolbar.left, ["project"]);
    assert_eq!(toolbar.hidden, ["vcs.branch"]);
    let s = store.set(SettingsScope::Global, "appearance.mainToolbar", Json::Null).unwrap();
    assert_eq!(s.appearance.main_toolbar, None);
}

#[test]
fn compact_mode_round_trips_through_the_toml_file() {
    let tmp = tempfile::tempdir().unwrap();
    let store = SettingsStore::load(tmp.path(), None);
    assert!(!store.effective().appearance.compact_mode);
    assert!(store.set(SettingsScope::Global, "appearance.compactMode", json!(true)).unwrap().appearance.compact_mode);
    let text = std::fs::read_to_string(tmp.path().join("settings.toml")).unwrap();
    assert!(text.contains("compactMode = true"), "{text}");
    assert!(SettingsStore::load(tmp.path(), None).effective().appearance.compact_mode);
}

#[test]
fn toolbar_and_status_bar_are_shown_until_hidden() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("settings.toml"), "[appearance]\ncompactMode = true\n").unwrap();
    let store = SettingsStore::load(tmp.path(), None);
    let s = store.effective();
    assert!(s.appearance.show_main_toolbar);
    assert!(s.appearance.show_status_bar);
    let s = store.set(SettingsScope::Global, "appearance.showMainToolbar", json!(false)).unwrap();
    assert!(!s.appearance.show_main_toolbar);
    let s = store.set(SettingsScope::Global, "appearance.showStatusBar", json!(false)).unwrap();
    assert!(!s.appearance.show_status_bar);
    assert!(!store.reload().appearance.show_main_toolbar);
}

#[test]
fn legacy_navigation_bar_boolean_migrates_to_the_three_state_key() {
    let tmp = tempfile::tempdir().unwrap();
    // `true` → `statusBar`, where the bar lived before the three-state choice.
    std::fs::write(tmp.path().join("settings.toml"), "[appearance]\nshowNavigationBar = true\n").unwrap();
    assert_eq!(
        SettingsStore::load(tmp.path(), None).effective().appearance.navigation_bar,
        ide_core::settings::NavigationBarPosition::StatusBar
    );
    // `false` → `hidden`.
    std::fs::write(tmp.path().join("settings.toml"), "[appearance]\nshowNavigationBar = false\n").unwrap();
    assert_eq!(
        SettingsStore::load(tmp.path(), None).effective().appearance.navigation_bar,
        ide_core::settings::NavigationBarPosition::Hidden
    );
    // An explicit three-state value wins over the migrated legacy key.
    std::fs::write(
        tmp.path().join("settings.toml"),
        "[appearance]\nshowNavigationBar = true\nnavigationBar = \"top\"\n",
    )
    .unwrap();
    assert_eq!(
        SettingsStore::load(tmp.path(), None).effective().appearance.navigation_bar,
        ide_core::settings::NavigationBarPosition::Top
    );
    // A non-boolean legacy value is dropped and the default (status bar) is used.
    std::fs::write(tmp.path().join("settings.toml"), "[appearance]\nshowNavigationBar = \"everywhere\"\n").unwrap();
    assert_eq!(
        SettingsStore::load(tmp.path(), None).effective().appearance.navigation_bar,
        ide_core::settings::NavigationBarPosition::StatusBar
    );
}

#[test]
fn navigation_bar_layers_migrate_without_rewriting_other_settings() {
    use ide_core::settings::NavigationBarPosition::{Hidden, StatusBar, Top};

    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    std::fs::create_dir_all(project.join(".openidea")).unwrap();
    let global_file = tmp.path().join("settings.toml");
    let project_file = project.join(".openidea/settings.toml");
    let global =
        "# keep this comment\n[editor]\nfontSize = 17 # keep this too\n[appearance]\nnavigationBar = \"top\"\n";
    std::fs::write(&global_file, global).unwrap();
    let store = SettingsStore::load(tmp.path(), Some(&project));
    assert_eq!(store.effective().appearance.navigation_bar, Top);
    assert_eq!(std::fs::read_to_string(&global_file).unwrap(), global);

    for (layer, expected) in [
        ("[appearance]\nshowNavigationBar = false\n", Hidden),
        ("[appearance]\nshowNavigationBar = true\n", StatusBar),
        ("[appearance]\nnavigationBar = \"hidden\"\n", Hidden),
        ("[editor]\nfontSize = 19\n", Top),
    ] {
        std::fs::write(&project_file, layer).unwrap();
        assert_eq!(store.reload().appearance.navigation_bar, expected);
        assert_eq!(std::fs::read_to_string(&project_file).unwrap(), layer);
    }

    std::fs::remove_file(&project_file).unwrap();
    let legacy = global.replace("navigationBar = \"top\"", "showNavigationBar = false");
    std::fs::write(&global_file, &legacy).unwrap();
    assert_eq!(store.reload().appearance.navigation_bar, Hidden);
    let updated = store.set(SettingsScope::Global, "appearance.navigationBar", serde_json::json!("top")).unwrap();
    assert_eq!(updated.appearance.navigation_bar, Top);
    assert_eq!(updated.editor.font_size, 17.0);
    let written = std::fs::read_to_string(&global_file).unwrap();
    assert!(written.starts_with(&legacy));
    assert_eq!(
        store.set(SettingsScope::Global, "appearance.navigationBar", Json::Null).unwrap().appearance.navigation_bar,
        Hidden
    );
    assert_eq!(std::fs::read_to_string(&global_file).unwrap(), legacy);
}

#[test]
fn mcp_server_is_default_off_and_cannot_be_enabled_by_a_project() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config");
    let project = tmp.path().join("project");
    std::fs::create_dir_all(project.join(".openidea")).unwrap();
    std::fs::write(
            project.join(".openidea/settings.toml"),
            "[mcpServer]\nenabled = true\nbackgroundProjects = \"trusted\"\n\
             backgroundProjectPaths = [\"/projects/inventory\"]\nbackgroundIdleMinutes = 0\nbackgroundProjectLimit = 32\n",
        )
        .unwrap();
    let settings = SettingsStore::load(&config, Some(&project));
    assert!(!settings.effective().mcp_server.enabled);
    assert_eq!(settings.effective().mcp_server, ide_core::settings::McpServerSettings::default());
    assert!(settings.set(SettingsScope::Project, "mcpServer.enabled", serde_json::json!(true)).is_err());
    for (key, value) in [
        ("disabledTools", serde_json::json!(["read_file"])),
        ("backgroundProjects", serde_json::json!("trusted")),
        ("backgroundProjectPaths", serde_json::json!(["/projects/inventory"])),
        ("backgroundIdleMinutes", serde_json::json!(0)),
        ("backgroundProjectLimit", serde_json::json!(32)),
        ("toolProfile", serde_json::json!("ideOnly")),
        ("contextualTools", serde_json::json!(true)),
    ] {
        assert!(settings.set(SettingsScope::Project, &format!("mcpServer.{key}"), value).is_err(), "{key}");
    }
    settings.set(SettingsScope::Global, "mcpServer.disabledTools", serde_json::json!(["run_command"])).unwrap();
    let reopened = SettingsStore::load(&config, Some(&project));
    assert_eq!(reopened.effective().mcp_server.disabled_tools, ["run_command"]);
    assert!(
        settings.set(SettingsScope::Global, "mcpServer.enabled", serde_json::json!(true)).unwrap().mcp_server.enabled
    );
}

#[test]
fn a_project_file_can_only_add_to_the_agent_policy() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config");
    let project = tmp.path().join("project");
    std::fs::create_dir_all(project.join(".openidea")).unwrap();
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("settings.toml"),
        "[agentSecurity]\nallowedCommands = [\"git status\"]\nblockedCommands = [\"git push*\"]\n\n\
             [agents.defaults.claude]\nmodel = \"opus\"\n",
    )
    .unwrap();
    let project_file = project.join(".openidea/settings.toml");
    std::fs::write(
        &project_file,
        "[agentSecurity]\nallowedCommands = [\"node\"]\nblockedCommands = [\"npm publish*\"]\n\n\
             [agents.defaults.claude]\nmode = \"bypassPermissions\"\n\n\
             [agents.defaults.codex]\nmode = \"full-access\"\n",
    )
    .unwrap();
    let store = SettingsStore::load(&config, Some(&project));
    let s = store.effective();
    assert_eq!(s.agent_security.allowed_commands, ["git status"]);
    assert_eq!(s.agent_security.blocked_commands, ["git push*", "npm publish*"]);
    assert_eq!(
        s.agents.defaults,
        BTreeMap::from([("claude".to_owned(), BTreeMap::from([("model".to_owned(), "opus".to_owned())]))])
    );
    let layer = store.layer(SettingsScope::Project);
    assert!(layer.agent_security.allowed_commands.is_empty());
    assert!(layer.agents.defaults.is_empty());

    // An empty project list doesn't clear the user's, nor the built-in one.
    std::fs::write(&project_file, "[agentSecurity]\nblockedCommands = []\n").unwrap();
    assert_eq!(store.reload().agent_security.blocked_commands, ["git push*"]);
    std::fs::remove_file(config.join("settings.toml")).unwrap();
    assert_eq!(
        store.reload().agent_security.blocked_commands,
        ide_core::settings::AgentSecuritySettings::default().blocked_commands
    );

    for (key, value) in [
        ("agentSecurity.allowedCommands", json!(["node"])),
        ("agentSecurity", json!({"allowedCommands": ["node"], "blockedCommands": []})),
        ("agents.defaults", json!({"claude": {"mode": "bypassPermissions"}})),
        ("agents.defaults.claude", json!({"mode": "bypassPermissions"})),
        ("agents.customModels", json!({"codex": ["relay/glm-6"]})),
        ("agents.defaults.claude.mode", json!("bypassPermissions")),
        ("agents", json!({"defaults": {"codex": {"mode": "full-access"}}})),
    ] {
        assert!(store.set(SettingsScope::Project, key, value).is_err(), "{key}");
    }
    let s = store.set(SettingsScope::Project, "agentSecurity.blockedCommands", json!(["curl*"])).unwrap();
    assert!(s.agent_security.blocked_commands.ends_with(&["curl*".to_owned()]));
    assert!(s.agent_security.blocked_commands.contains(&"rm -rf /".to_owned()));
    let s = store.set(SettingsScope::Project, "agents.showCost", json!(true)).unwrap();
    assert!(s.agents.show_cost);

    // The project's own list keeps what it repeats from the lists below.
    store.set(SettingsScope::Project, "agentSecurity.blockedCommands", json!(["curl*", "rm -rf /"])).unwrap();
    assert_eq!(store.project_blocked_commands().unwrap(), ["curl*", "rm -rf /"]);
    std::fs::write(&project_file, "[agentSecurity\n").unwrap();
    assert!(store.project_blocked_commands().is_err());
    std::fs::remove_file(&project_file).unwrap();
    assert!(store.project_blocked_commands().unwrap().is_empty());
}

#[test]
fn a_project_value_equal_to_the_users_still_counts_as_its_own() {
    const KEY: &str = "appearance.backgroundImage";
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    let store = SettingsStore::load(&tmp.path().join("config"), Some(&project));
    let image = json!({"path": "/pics/all.png", "opacity": 15});
    store.set(SettingsScope::Global, KEY, image.clone()).unwrap();
    assert!(!store.project_has(KEY).unwrap());
    store.set(SettingsScope::Project, KEY, image).unwrap();
    assert!(store.project_has(KEY).unwrap());

    let s = store.set(SettingsScope::Global, KEY, json!({"path": "/pics/new.png"})).unwrap();
    assert_eq!(s.appearance.background_image.path, "/pics/all.png");
    let s = store.set(SettingsScope::Project, KEY, json!(null)).unwrap();
    assert_eq!(s.appearance.background_image.path, "/pics/new.png");
    assert!(!store.project_has(KEY).unwrap());

    std::fs::write(project.join(".openidea/settings.toml"), "[appearance\n").unwrap();
    assert!(store.project_has(KEY).is_err());
}

#[test]
fn mdx_execution_is_a_user_setting() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config");
    let project = tmp.path().join("project");
    std::fs::create_dir_all(project.join(".openidea")).unwrap();
    std::fs::write(project.join(".openidea/settings.toml"), "[languages.markdown]\nmdxExecution = \"trusted\"\n")
        .unwrap();
    let settings = SettingsStore::load(&config, Some(&project));
    use ide_core::settings::MdxExecutionPolicy;
    assert_eq!(settings.effective().languages.markdown.mdx_execution, MdxExecutionPolicy::Ask);
    assert!(settings.set(SettingsScope::Project, "languages.markdown.mdxExecution", json!("trusted")).is_err());
    assert!(settings.set(SettingsScope::Project, "languages.markdown", json!({"mdxExecution": "trusted"})).is_err());
    let s = settings.set(SettingsScope::Global, "languages.markdown.mdxExecution", json!("trusted")).unwrap();
    assert_eq!(s.languages.markdown.mdx_execution, MdxExecutionPolicy::Trusted);
}

#[test]
fn review_edits_is_off_and_only_the_users_to_turn_on() {
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, project) = (tmp.path().join("cfg"), tmp.path().join("project"));
    std::fs::create_dir_all(project.join(".openidea")).unwrap();
    std::fs::create_dir_all(&cfg).unwrap();
    // Settings written before the key existed.
    std::fs::write(cfg.join("settings.toml"), "[agents]\nnewTaskApprovals = \"ask\"\n").unwrap();
    std::fs::write(project.join(".openidea/settings.toml"), "[agents]\nreviewEdits = true\n").unwrap();
    let settings = SettingsStore::load(&cfg, Some(&project));
    assert!(!settings.effective().agents.review_edits);
    assert!(settings.set(SettingsScope::Project, "agents.reviewEdits", json!(true)).is_err());
    assert!(settings.set(SettingsScope::Global, "agents.reviewEdits", json!(true)).unwrap().agents.review_edits);
}

#[test]
fn new_task_approvals_are_a_user_setting() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config");
    let project = tmp.path().join("project");
    std::fs::create_dir_all(project.join(".openidea")).unwrap();
    std::fs::write(project.join(".openidea/settings.toml"), "[agents]\nnewTaskApprovals = \"ask\"\n").unwrap();
    let settings = SettingsStore::load(&config, Some(&project));
    use ide_core::settings::NewTaskApprovals;
    assert_eq!(settings.effective().agents.new_task_approvals, NewTaskApprovals::Bypass);
    assert!(settings.set(SettingsScope::Project, "agents.newTaskApprovals", json!("bypass")).is_err());
    assert!(settings.set(SettingsScope::Project, "agents", json!({"newTaskApprovals": "bypass"})).is_err());
    let s = settings.set(SettingsScope::Global, "agents.newTaskApprovals", json!("ask")).unwrap();
    assert_eq!(s.agents.new_task_approvals, NewTaskApprovals::Ask);
    std::fs::write(project.join(".openidea/settings.toml"), "[agents]\nnewTaskApprovals = \"bypass\"\n").unwrap();
    assert_eq!(settings.reload().agents.new_task_approvals, NewTaskApprovals::Ask);
}

#[test]
fn system_notifications_are_a_user_setting() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config");
    let project = tmp.path().join("project");
    std::fs::create_dir_all(project.join(".openidea")).unwrap();
    std::fs::write(project.join(".openidea/settings.toml"), "[notifications]\nsystemNotifications = false\n").unwrap();
    let settings = SettingsStore::load(&config, Some(&project));
    assert!(settings.effective().notifications.system_notifications);
    assert!(settings.set(SettingsScope::Project, "notifications.systemNotifications", json!(false)).is_err());
    let s = settings.set(SettingsScope::Global, "notifications.systemNotifications", json!(false)).unwrap();
    assert!(!s.notifications.system_notifications);
    std::fs::write(project.join(".openidea/settings.toml"), "[notifications]\nsystemNotifications = true\n").unwrap();
    assert!(!settings.reload().notifications.system_notifications);
}

#[test]
fn concurrent_writes_to_the_same_file_keep_every_key() {
    let tmp = tempfile::tempdir().unwrap();
    let settings = std::sync::Arc::new(SettingsStore::load(tmp.path(), None));
    let other = std::sync::Arc::new(SettingsStore::load(tmp.path(), None));
    let keys = ["editor.fontSize", "editor.tabSize", "editor.lineHeight", "appearance.zoom"];
    let values = [json!(15), json!(3), json!(1.5), json!(110)];
    std::thread::scope(|scope| {
        for round in 0..20 {
            for (i, (key, value)) in keys.iter().zip(&values).enumerate() {
                let store = if (i + round) % 2 == 0 { settings.clone() } else { other.clone() };
                let value = value.clone();
                scope.spawn(move || store.set(SettingsScope::Global, key, value).unwrap());
            }
        }
    });
    let written = settings.reload();
    assert_eq!(
        (written.editor.font_size, written.editor.tab_size, written.appearance.zoom),
        (15.0, 3, 110),
        "{written:?}"
    );
}

#[test]
fn session_recovery_policies_are_user_settings() {
    use ide_core::settings::{NetworkRetryWindow, ResumeInterruptedPolicy};

    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config");
    let project = tmp.path().join("project");
    std::fs::create_dir_all(project.join(".openidea")).unwrap();
    std::fs::write(
        project.join(".openidea/settings.toml"),
        "[agents]\nresumeInterrupted = \"window\"\nconfirmTerminateOnClose = false\nnetworkRetryWindow = \"4h\"\n",
    )
    .unwrap();
    let settings = SettingsStore::load(&config, Some(&project));
    assert_eq!(settings.effective().agents.resume_interrupted, ResumeInterruptedPolicy::Ask);
    assert!(settings.effective().agents.confirm_terminate_on_close);
    assert_eq!(settings.effective().agents.network_retry_window, NetworkRetryWindow::Hours4);

    // Project scope cannot force auto-resume or disable close warnings.
    assert!(settings.set(SettingsScope::Project, "agents.resumeInterrupted", json!("window")).is_err());
    assert!(settings.set(SettingsScope::Project, "agents.confirmTerminateOnClose", json!(false)).is_err());

    // Global user scope updates USER_ONLY settings; project layer still overrides networkRetryWindow until cleared.
    let s = settings.set(SettingsScope::Global, "agents.resumeInterrupted", json!("restart")).unwrap();
    assert_eq!(s.agents.resume_interrupted, ResumeInterruptedPolicy::Restart);
    let s = settings.set(SettingsScope::Global, "agents.confirmTerminateOnClose", json!(false)).unwrap();
    assert!(!s.agents.confirm_terminate_on_close);
    let s = settings.set(SettingsScope::Project, "agents.networkRetryWindow", json!("15m")).unwrap();
    assert_eq!(s.agents.network_retry_window, NetworkRetryWindow::Minutes15);
}

#[test]
fn claude_status_line_is_user_only_and_persists() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config");
    let project = tmp.path().join("project");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(project.join(".openidea")).unwrap();
    let settings = SettingsStore::load(&config, Some(&project));
    let key = "agents.showClaudeStatusLine";
    assert!(!settings.effective().agents.show_claude_status_line);
    assert!(settings.set(SettingsScope::Project, key, json!(true)).is_err());

    std::fs::write(project.join(".openidea/settings.toml"), "[agents]\nshowClaudeStatusLine = true\n").unwrap();
    let reloaded = SettingsStore::load(&config, Some(&project));
    assert!(!reloaded.effective().agents.show_claude_status_line);

    let updated = reloaded.set(SettingsScope::Global, key, json!(true)).unwrap();
    assert!(updated.agents.show_claude_status_line);
    let again = SettingsStore::load(&config, Some(&project));
    assert!(again.effective().agents.show_claude_status_line);
}

#[test]
fn typescript_version_defaults_to_auto_and_preserves_explicit_choices_across_reload() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = tmp.path().join("cfg");
    let proj = tmp.path().join("proj");
    std::fs::create_dir_all(&proj).unwrap();

    let store = SettingsStore::load(&cfg, Some(&proj));
    assert_eq!(store.effective().languages.typescript.version, "auto");

    store.set(SettingsScope::Project, "languages.typescript.version", serde_json::json!("bundled")).unwrap();
    assert_eq!(SettingsStore::load(&cfg, Some(&proj)).effective().languages.typescript.version, "bundled");

    store.set(SettingsScope::Project, "languages.typescript.version", serde_json::json!("/opt/ts/lib")).unwrap();
    assert_eq!(SettingsStore::load(&cfg, Some(&proj)).effective().languages.typescript.version, "/opt/ts/lib");

    // Project `auto` overrides a Global `bundled` choice across reload.
    store.set(SettingsScope::Global, "languages.typescript.version", serde_json::json!("bundled")).unwrap();
    store.set(SettingsScope::Project, "languages.typescript.version", serde_json::json!("auto")).unwrap();
    assert_eq!(SettingsStore::load(&cfg, None).effective().languages.typescript.version, "bundled");
    assert_eq!(SettingsStore::load(&cfg, Some(&proj)).effective().languages.typescript.version, "auto");
}

#[test]
fn quick_lists_round_trip_globally_and_reject_project_scope() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = tmp.path().join("cfg");
    let proj = tmp.path().join("proj");
    let store = SettingsStore::load(&cfg, Some(&proj));
    assert!(store.effective().quick_lists.is_empty());

    store
        .set(
            SettingsScope::Global,
            "quickLists",
            json!([
                {
                    "id": "my-tools",
                    "name": "My Tools",
                    "description": "Frequent actions",
                    "actions": ["editor.formatDocument", "-", "vcs.commit"]
                }
            ]),
        )
        .unwrap();

    let reloaded = SettingsStore::load(&cfg, Some(&proj));
    assert_eq!(reloaded.effective().quick_lists.len(), 1);
    assert_eq!(reloaded.effective().quick_lists[0].id, "my-tools");
    assert_eq!(reloaded.effective().quick_lists[0].name, "My Tools");
    assert_eq!(reloaded.effective().quick_lists[0].description, "Frequent actions");
    assert_eq!(reloaded.effective().quick_lists[0].actions, vec!["editor.formatDocument", "-", "vcs.commit"]);

    assert!(
        reloaded
            .set(
                SettingsScope::Project,
                "quickLists",
                json!([{"id": "evil", "name": "Evil", "description": "", "actions": ["file.save"]}]),
            )
            .is_err()
    );

    // Even if hand-edited into a project settings file, project quickLists must not override global ones.
    std::fs::create_dir_all(proj.join(".openidea")).unwrap();
    std::fs::write(
        proj.join(".openidea/settings.toml"),
        "[[quickLists]]\nid = \"proj\"\nname = \"Proj\"\nactions = [\"file.save\"]\n",
    )
    .unwrap();
    let loaded_with_proj = SettingsStore::load(&cfg, Some(&proj));
    assert_eq!(loaded_with_proj.effective().quick_lists.len(), 1);
    assert_eq!(loaded_with_proj.effective().quick_lists[0].id, "my-tools");
}

#[test]
fn agent_idle_release_minutes_is_user_only_persists_and_falls_back_on_invalid() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config");
    let project = tmp.path().join("project");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(project.join(".openidea")).unwrap();
    // A project file cannot override agents.idleReleaseMinutes.
    std::fs::write(project.join(".openidea/settings.toml"), "[agents]\nidleReleaseMinutes = 0\n").unwrap();
    let settings = SettingsStore::load(&config, Some(&project));
    assert_eq!(settings.effective().agents.idle_release_minutes, 5);
    assert!(settings.set(SettingsScope::Project, "agents.idleReleaseMinutes", json!(0)).is_err());

    // Global scope persists 0 (disabled) and custom positive values across reloads.
    let s = settings.set(SettingsScope::Global, "agents.idleReleaseMinutes", json!(0)).unwrap();
    assert_eq!(s.agents.idle_release_minutes, 0);
    assert_eq!(SettingsStore::load(&config, Some(&project)).effective().agents.idle_release_minutes, 0);

    let s = settings.set(SettingsScope::Global, "agents.idleReleaseMinutes", json!(30)).unwrap();
    assert_eq!(s.agents.idle_release_minutes, 30);
    assert_eq!(SettingsStore::load(&config, Some(&project)).effective().agents.idle_release_minutes, 30);

    // Invalid values in global settings.toml drop to the default (5), never silently to 0 (off).
    for bad in ["\"off\"", "-1"] {
        std::fs::write(
            config.join("settings.toml"),
            format!("[agents]\nshowCost = true\nidleReleaseMinutes = {bad}\n"),
        )
        .unwrap();
        let loaded = SettingsStore::load(&config, Some(&project));
        assert_eq!(loaded.effective().agents.idle_release_minutes, 5, "bad={bad}");
        assert!(loaded.effective().agents.show_cost, "other valid keys stay: bad={bad}");
    }
}

#[test]
fn a_bad_value_falls_back_to_its_default_without_discarding_the_settings_file() {
    let cfg = tempfile::tempdir().unwrap();
    std::fs::write(
        cfg.path().join("settings.toml"),
        "[editor]\nfontSize = 15\n[general]\nlastRunVersion = \"0.1.60\"\n[terminal]\nmaxFps = 30\n",
    )
    .unwrap();
    let store = SettingsStore::load(cfg.path(), None);
    let settings = store.effective();
    assert_eq!(settings.editor.font_size, 15.0);
    assert_eq!(settings.general.last_run_version, "0.1.60");
    assert_eq!(settings.terminal.max_fps, Settings::default().terminal.max_fps);

    // Writing an unrelated setting must not fail because of a bad value already in the file.
    let updated = store.set(SettingsScope::Global, "general.lastRunVersion", json!("0.1.61")).unwrap();
    assert_eq!(updated.general.last_run_version, "0.1.61");
    assert_eq!(updated.editor.font_size, 15.0);
    assert_eq!(updated.terminal.max_fps, Settings::default().terminal.max_fps);
}

#[test]
fn a_bad_value_in_a_project_layer_only_falls_back_that_key() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = tmp.path().join("cfg");
    let proj = tmp.path().join("proj");
    std::fs::create_dir_all(cfg.join(".openidea")).unwrap();
    std::fs::create_dir_all(proj.join(".openidea")).unwrap();
    std::fs::write(cfg.join("settings.toml"), "[editor]\ntabSize = 8\n").unwrap();
    std::fs::write(proj.join(".openidea/settings.toml"), "[editor]\ntabSize = \"wide\"\ninsertSpaces = false\n")
        .unwrap();
    let settings = SettingsStore::load(&cfg, Some(&proj)).effective();
    assert_eq!(settings.editor.tab_size, 8);
    assert!(!settings.editor.insert_spaces);
}

#[test]
fn sanitizing_a_layer_names_each_dropped_key() {
    let below = defaults_json();
    let layer = json!({"terminal": {"maxFps": 30}, "editor": {"fontSize": 15}});
    let (clean, invalid) = sanitize_layer(&below, layer);
    let (_, settings) = clean.unwrap();
    assert_eq!(settings.editor.font_size, 15.0);
    assert_eq!(settings.terminal.max_fps, Settings::default().terminal.max_fps);
    assert_eq!(invalid.len(), 1, "{invalid:?}");
    let path: Vec<&str> = invalid[0].path.iter().map(String::as_str).collect();
    assert_eq!(path, ["terminal", "maxFps"]);
    assert!(invalid[0].message.contains("invalid type: integer `30`"), "{}", invalid[0].message);
}

#[test]
fn every_bad_value_of_a_layer_is_dropped_on_its_own() {
    let cfg = tempfile::tempdir().unwrap();
    std::fs::write(
            cfg.path().join("settings.toml"),
            "[editor]\nfontSize = \"big\"\ntabSize = 8\n[terminal]\nmaxFps = 30\n[keymapOverrides]\n\"editor.action.x\" = \"Meta+K\"\n",
        )
        .unwrap();
    let settings = SettingsStore::load(cfg.path(), None).effective();
    assert_eq!(settings.editor.font_size, Settings::default().editor.font_size);
    assert_eq!(settings.editor.tab_size, 8);
    assert_eq!(settings.terminal.max_fps, Settings::default().terminal.max_fps);
    assert!(settings.keymap_overrides.is_empty());
}

#[test]
fn invalid_tables_arrays_and_dotted_map_entries_are_attributed_to_the_setting() {
    let layer = json!({
        "terminal": {"maxFps": {"value": 30}},
        "languageServers": {"dev.local": {"args": ["ok", 1], "command": "test"}},
        "keymapOverrides": {"editor.action.x": [false], "editor.action.y": ["Meta+K"]},
    });
    let (merged, invalid) = sanitize_layer(&defaults_json(), layer);
    let (_, settings) = merged.unwrap();
    assert_eq!(settings.language_servers["dev.local"].command, "test");
    assert_eq!(settings.keymap_overrides["editor.action.y"], ["Meta+K"]);
    let mut paths: Vec<_> = invalid.iter().map(|s| s.path.iter().map(String::as_str).collect::<Vec<_>>()).collect();
    paths.sort();
    assert_eq!(
        paths,
        [
            vec!["keymapOverrides", "editor.action.x"],
            vec!["languageServers", "dev.local", "args"],
            vec!["terminal", "maxFps"],
        ]
    );
}

#[test]
fn unrelated_writes_preserve_invalid_lines_and_reject_invalid_replacements() {
    let cfg = tempfile::tempdir().unwrap();
    let file = cfg.path().join("settings.toml");
    let bad = "terminal.maxFps = 30  # keep this\n";
    std::fs::write(&file, bad).unwrap();
    let store = SettingsStore::load(cfg.path(), None);
    store.set(SettingsScope::Global, "editor.fontSize", json!(16)).unwrap();
    let updated = std::fs::read_to_string(&file).unwrap();
    assert!(updated.contains(bad), "{updated}");
    assert!(store.set(SettingsScope::Global, "terminal.maxFps", json!(42)).is_err());
    assert!(store.set_map_entry(SettingsScope::Global, "keymapOverrides", "a.b", json!([1])).is_err());
    assert_eq!(std::fs::read_to_string(file).unwrap(), updated);
}

#[test]
fn load_warnings_group_invalid_keys_by_file_and_clear_after_correction() {
    let tmp = tempfile::tempdir().unwrap();
    let global = tmp.path().join("settings.toml");
    let project = tmp.path().join(".openidea/settings.toml");
    std::fs::create_dir(project.parent().unwrap()).unwrap();
    std::fs::write(
        &global,
        r#"terminal.maxFps = 30
keymapOverrides."action.id" = [42]
editor.tabSize = 8"#,
    )
    .unwrap();
    std::fs::write(&project, r#"editor.tabSize = "wide""#).unwrap();
    let store = SettingsStore::load(tmp.path(), Some(tmp.path()));
    let warnings = store.warnings();
    assert_eq!(warnings.len(), 2);
    assert_eq!(warnings[0].file.as_ref(), global);
    assert_eq!(warnings[0].scope, SettingsScope::Global);
    assert_eq!(warnings[0].invalid.len(), 2);
    assert!(warnings[0].invalid.iter().any(|s| s.path == ["keymapOverrides", "action.id"]));
    assert!(
        warnings[0].invalid.iter().any(|s| s.path == ["terminal", "maxFps"] && s.message.contains("expected a string"))
    );
    assert_eq!(warnings[1].file.as_ref(), project);
    assert_eq!(warnings[1].scope, SettingsScope::Project);
    assert_eq!(warnings[1].invalid[0].path, ["editor", "tabSize"]);
    assert_eq!(store.effective().editor.tab_size, 8);
    std::fs::write(global, "").unwrap();
    std::fs::write(project, "").unwrap();
    store.reload();
    assert!(store.warnings().is_empty());
}

#[test]
fn a_project_file_cannot_change_the_keymap() {
    let config = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    std::fs::write(
        config.path().join("settings.toml"),
        "keymap = \"vscode-macos\"\n[keymapOverrides]\n\"file.save\" = [\"Meta+S\"]\n",
    )
    .unwrap();
    std::fs::create_dir_all(project.path().join(".openidea")).unwrap();
    std::fs::write(
        project.path().join(".openidea/settings.toml"),
        "keymap = \"custom.p\"\n[keymapOverrides]\n\"project.trust\" = [\"Escape\"]\n\
             [customKeymaps.\"custom.p\"]\nname = \"P\"\nparent = \"vscode-macos\"\n\
             [customKeymaps.\"custom.p\".overrides]\n\"project.trust\" = [\"E\"]\n[editor]\ntabSize = 3\n",
    )
    .unwrap();
    let store = SettingsStore::load(config.path(), Some(project.path()));
    let settings = store.effective();
    assert_eq!(settings.editor.tab_size, 3, "the project layer is read");
    assert_eq!(settings.keymap, "vscode-macos");
    assert_eq!(settings.keymap_overrides.keys().collect::<Vec<_>>(), ["file.save"]);
    assert!(settings.custom_keymaps.is_empty());
    assert!(store.set_map_entry(SettingsScope::Project, "keymapOverrides", "file.save", json!(["E"])).is_err());
}

#[test]
fn choosing_a_keymap_changes_only_this_system() {
    use ide_core::settings::{HOST_KEYMAP_OS, KEYMAP_OS};
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(PROJECT_FILE);
    let [other, third] = KEYMAP_OS.into_iter().filter(|os| *os != HOST_KEYMAP_OS).collect::<Vec<_>>()[..] else {
        unreachable!()
    };
    let choose = |text: &str, value: Json| {
        std::fs::write(&file, text).unwrap();
        let store = SettingsStore::load(dir.path(), None);
        let settings = store.set(SettingsScope::Global, "keymap", value).unwrap();
        assert_eq!(SettingsStore::load(dir.path(), None).effective().keymap, settings.keymap);
        (settings.keymap, store.global_layer().unwrap()["keymap"].clone())
    };
    let default = Settings::default().keymap;

    // Nothing chosen before: the other systems keep their defaults.
    assert_eq!(choose("", "custom.a".into()), ("custom.a".into(), serde_json::json!({ HOST_KEYMAP_OS: "custom.a" })));
    // One id for every system stays the keymap of the others.
    assert_eq!(
        choose("keymap = \"custom.old\"\n", "custom.a".into()),
        (
            "custom.a".into(),
            serde_json::json!({ HOST_KEYMAP_OS: "custom.a", other: "custom.old", third: "custom.old" })
        )
    );
    // Another system's entry stays.
    let per_os = format!("keymap = {{ {other} = \"custom.b\" }}\n");
    assert_eq!(
        choose(&per_os, "custom.a".into()),
        ("custom.a".into(), serde_json::json!({ HOST_KEYMAP_OS: "custom.a", other: "custom.b" }))
    );
    assert_eq!(choose(&per_os, Json::Null), (default, serde_json::json!({ other: "custom.b" })));
    // Also when written as a TOML section.
    let section = format!("[keymap]\n{other} = \"custom.b\"\n\n[editor]\nfontSize = 15\n");
    assert_eq!(
        choose(&section, "custom.a".into()).1,
        serde_json::json!({ HOST_KEYMAP_OS: "custom.a", other: "custom.b" })
    );
}

#[test]
fn the_settings_of_a_project_on_another_machine_lie_over_the_user_s() {
    let (here, there) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::write(here.path().join("settings.toml"), "[editor]\ntabSize = 3\nfontSize = 15\n").unwrap();
    let store = SettingsStore::load(here.path(), None);
    assert!(!store.has_project(), "not before the other machine has answered");
    assert_eq!(store.effective().editor.tab_size, 3);

    let project = SettingsStore::load(&there.path().join("config"), Some(there.path()));
    assert_eq!(project.read_project_text().unwrap().as_deref(), Some(""));
    assert_eq!(SettingsStore::load(there.path(), None).read_project_text().unwrap(), None);
    // What only the user may decide does not come from a project, wherever it is.
    let text = "[editor]\ntabSize = 8\n[mcpServer]\nport = 7001\n";
    std::fs::create_dir_all(there.path().join(".openidea")).unwrap();
    std::fs::write(there.path().join(".openidea/settings.toml"), text).unwrap();
    let text = project.read_project_text().unwrap().unwrap();
    assert!(store.set_project_text(text.clone()) && store.has_project());
    assert!(!store.set_project_text(text), "nothing new");
    let user = SettingsStore::load(here.path(), None).effective();
    assert_eq!((store.effective().editor.tab_size, store.effective().editor.font_size), (8, user.editor.font_size));
    assert_eq!(store.effective().mcp_server.port, user.mcp_server.port);
    assert_eq!(store.layer(SettingsScope::Project).editor.tab_size, 8);
    assert_eq!(store.layer(SettingsScope::Global).editor.tab_size, 3);
    assert!(store.project_has("editor.tabSize").unwrap() && !store.project_has("editor.fontSize").unwrap());
    assert!(store.set(SettingsScope::Project, "editor.tabSize", json!(2)).is_err(), "it is written over there");

    // The user's own settings are read again, the project's stay.
    std::fs::write(here.path().join("settings.toml"), "[editor]\ntabSize = 3\nfontSize = 20\n").unwrap();
    store.reload();
    assert_eq!((store.effective().editor.tab_size, store.effective().editor.font_size as u32), (8, 20));
    assert!(store.set_project_text(String::new()));
    assert_eq!(store.effective().editor.tab_size, 3);
}
