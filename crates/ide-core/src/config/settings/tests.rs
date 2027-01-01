use super::*;

#[test]
fn the_xcode_setting_becomes_a_developer_dir() {
    let dir = |xcode: &str| SwiftSettings { xcode: xcode.into() }.developer_dir();
    assert_eq!(dir(""), None);
    assert_eq!(dir("  "), None);
    assert_eq!(dir("/Applications/Xcode-beta.app"), Some("/Applications/Xcode-beta.app/Contents/Developer".into()));
    assert_eq!(
        dir("/Applications/Xcode.app/Contents/Developer"),
        Some("/Applications/Xcode.app/Contents/Developer".into())
    );
    let s: Settings = serde_json::from_str(r#"{"languages":{"swift":{"xcode":"/X.app"}}}"#).unwrap();
    assert_eq!(s.languages.swift.xcode, "/X.app");
}

#[test]
fn go_inlay_hints_default_to_constant_values_and_keep_that_when_partly_saved() {
    let on = |s: &Settings| {
        s.languages.go.inlay_hints.categories().into_iter().filter(|c| c.1).map(|c| c.0).collect::<Vec<_>>()
    };
    let old: Settings = serde_json::from_str(r#"{"languages":{"go":{"gofumpt":true}}}"#).unwrap();
    assert_eq!(on(&old), ["constantValues"]);
    let partial: Settings =
        serde_json::from_str(r#"{"languages":{"go":{"inlayHints":{"rangeVariableTypes":true}}}}"#).unwrap();
    assert_eq!(on(&partial), ["constantValues", "rangeVariableTypes"]);
    let off: Settings =
        serde_json::from_str(r#"{"languages":{"go":{"inlayHints":{"constantValues":false}}}}"#).unwrap();
    assert!(on(&off).is_empty());
    let saved = serde_json::to_value(&partial).unwrap();
    assert_eq!(saved["languages"]["go"]["inlayHints"]["rangeVariableTypes"], true);
}

#[test]
fn php_formatter_choice_defaults_to_auto_and_an_unknown_one_keeps_the_other_php_settings() {
    let old: Settings =
        serde_json::from_str(r#"{"languages":{"php":{"phpstanConfig":"build/phpstan.neon"}}}"#).unwrap();
    assert_eq!(old.languages.php.formatter, PhpFormatterChoice::Auto);
    assert_eq!(old.languages.php.pint_config, "");
    assert_eq!(old.languages.php.composer_json, "");
    let composer: Settings =
        serde_json::from_str(r#"{"languages":{"php":{"composerJson":"www/local/composer.json"}}}"#).unwrap();
    assert_eq!(composer.languages.php.composer_json, "www/local/composer.json");
    assert_eq!(serde_json::to_value(&composer).unwrap()["languages"]["php"]["composerJson"], "www/local/composer.json");
    let pint: Settings =
        serde_json::from_str(r#"{"languages":{"php":{"formatter":"pint","pintConfig":"build/pint.json"}}}"#).unwrap();
    assert_eq!(pint.languages.php.formatter, PhpFormatterChoice::Pint);
    assert_eq!(pint.languages.php.pint_config, "build/pint.json");
    assert_eq!(serde_json::to_value(&pint).unwrap()["languages"]["php"]["pintConfig"], "build/pint.json");
    let unknown: Settings = serde_json::from_str(
        r#"{"languages":{"php":{"formatter":"tidy","pintConfig":"pint.json","phpstanConfig":"phpstan.neon"}}}"#,
    )
    .unwrap();
    assert_eq!(unknown.languages.php.formatter, PhpFormatterChoice::Auto);
    assert_eq!(unknown.languages.php.pint_config, "pint.json");
    assert_eq!(unknown.languages.php.phpstan_config, "phpstan.neon");
    for (choice, name) in [
        (PhpFormatterChoice::Auto, "auto"),
        (PhpFormatterChoice::PhpCsFixer, "phpCsFixer"),
        (PhpFormatterChoice::Pint, "pint"),
        (PhpFormatterChoice::LanguageServer, "languageServer"),
    ] {
        assert_eq!(serde_json::to_value(choice).unwrap(), name);
        assert_eq!(serde_json::from_value::<PhpFormatterChoice>(name.into()).unwrap(), choice);
    }
}

#[test]
fn ruff_safe_fixes_on_save_default_off_and_round_trip() {
    let old: Settings = serde_json::from_str(r#"{"languages":{"ruff":{"runOnSave":true}}}"#).unwrap();
    assert!(old.languages.ruff.run_on_save);
    assert!(!old.languages.ruff.fix_on_save);
    let on: Settings = serde_json::from_str(r#"{"languages":{"ruff":{"fixOnSave":true}}}"#).unwrap();
    assert!(on.languages.ruff.fix_on_save);
    assert_eq!(serde_json::to_value(&on).unwrap()["languages"]["ruff"]["fixOnSave"], true);
}

#[test]
fn tsserver_log_reads_known_levels_and_drops_anything_else() {
    let log = |v: &str| {
        let s: Settings =
            serde_json::from_str(&format!(r#"{{"languages":{{"typescript":{{"tsserverLog":{v}}}}}}}"#)).unwrap();
        s.languages.typescript.tsserver_log
    };
    assert_eq!(log(r#""requestTime""#), TsServerLog::RequestTime);
    assert_eq!(log(r#""verbose""#), TsServerLog::Verbose);
    assert_eq!(log(r#""--trace""#), TsServerLog::Off);
    assert_eq!(log("3"), TsServerLog::Off);
    assert_eq!(serde_json::to_value(TsServerLog::RequestTime).unwrap(), "requestTime");
}

#[test]
fn python_interpreter_may_name_a_run_target() {
    let python = |interpreter: &str| PythonSettings { interpreter: interpreter.into(), ..Default::default() };
    assert_eq!(python("target:web").run_target(), Some("web"));
    assert_eq!(python(" target: web ").run_target(), Some("web"));
    for local in ["", "target:", "/usr/bin/python3", ".venv/bin/python", "targets/python"] {
        assert_eq!(python(local).run_target(), None, "{local}");
    }
}

#[test]
fn python_console_uses_ipython_by_default_and_keeps_an_explicit_opt_out() {
    assert!(PythonSettings::default().use_ipython);
    let old: Settings = serde_json::from_str(r#"{"languages":{"python":{"testRunner":"pytest"}}}"#).unwrap();
    assert!(old.languages.python.use_ipython);
    let off: Settings = serde_json::from_str(r#"{"languages":{"python":{"useIpython":false}}}"#).unwrap();
    assert!(!off.languages.python.use_ipython);
    assert_eq!(serde_json::to_value(&off).unwrap()["languages"]["python"]["useIpython"], false);
    let round: PythonSettings = serde_json::from_value(serde_json::to_value(&off.languages.python).unwrap()).unwrap();
    assert!(!round.use_ipython);
}

#[test]
fn removed_one_themes_read_as_islands_themes() {
    let settings: Settings = serde_json::from_str(
        r#"{"appearance":{"theme":"one-dark","preferredLightTheme":"one-light","preferredDarkTheme":"one-dark"}}"#,
    )
    .unwrap();
    let a = settings.appearance;
    assert_eq!((a.theme.as_str(), a.preferred_light_theme.as_str()), ("dark", "light"));
    assert_eq!(a.preferred_dark_theme, "dark");
    let kept: Settings = serde_json::from_str(r#"{"appearance":{"theme":"solarized-dark"}}"#).unwrap();
    assert_eq!(kept.appearance.theme, "solarized-dark");
}

#[test]
fn smooth_scrolling_defaults_on_and_round_trips() {
    let old: Settings = serde_json::from_str(r#"{"appearance":{"zoom":110}}"#).unwrap();
    assert!(old.appearance.smooth_scrolling);
    let off: Settings = serde_json::from_str(r#"{"appearance":{"smoothScrolling":false}}"#).unwrap();
    assert!(!off.appearance.smooth_scrolling);
    let json = serde_json::to_value(&off).unwrap();
    assert_eq!(json["appearance"]["smoothScrolling"], false);
}

#[test]
fn data_grid_colours_are_off_in_older_settings_and_round_trip() {
    let old: Settings = serde_json::from_str(r#"{"database":{"inEditorResults":true}}"#).unwrap();
    let old = serde_json::to_value(&old).unwrap();
    assert_eq!(old["database"]["alternateRowColors"], false);
    assert_eq!(old["database"]["tableColorMapping"], "off");
    assert_eq!(old["database"]["tableColorMappingScope"], "table");
    assert_eq!(old["database"]["colorBooleanColumns"], true);

    let json = r#"{"database":{"alternateRowColors":true,"tableColorMapping":"diverging","tableColorMappingScope":"column","colorBooleanColumns":false}}"#;
    let set = serde_json::to_value(serde_json::from_str::<Settings>(json).unwrap()).unwrap();
    assert_eq!(set["database"]["alternateRowColors"], true);
    assert_eq!(set["database"]["tableColorMapping"], "diverging");
    assert_eq!(set["database"]["tableColorMappingScope"], "column");
    assert_eq!(set["database"]["colorBooleanColumns"], false);

    // A value this version does not know reads as the default and leaves the rest readable.
    let json = r#"{"database":{"tableColorMapping":"rainbow","alternateRowColors":true}}"#;
    let unknown = serde_json::to_value(serde_json::from_str::<Settings>(json).unwrap()).unwrap();
    assert_eq!(unknown["database"]["tableColorMapping"], "off");
    assert_eq!(unknown["database"]["alternateRowColors"], true);
}

#[test]
fn database_output_destination_defaults_and_round_trips() {
    let old: Settings = serde_json::from_str(r#"{"database":{"inEditorResults":true}}"#).unwrap();
    assert_eq!(old.database.output_destination, DatabaseOutputDestination::DatabaseOutput);
    assert!(old.database.in_editor_results);

    let services: Settings = serde_json::from_str(r#"{"database":{"outputDestination":"services"}}"#).unwrap();
    assert_eq!(services.database.output_destination, DatabaseOutputDestination::Services);
    let saved = serde_json::to_value(&services).unwrap();
    assert_eq!(saved["database"]["outputDestination"], "services");
    assert_eq!(serde_json::from_value::<Settings>(saved).unwrap().database, services.database);
}

#[test]
fn window_close_settings_default_off_and_round_trip() {
    for old in [r#"{}"#, r#"{"general":{"confirmExit":false}}"#] {
        let settings: Settings = serde_json::from_str(old).unwrap();
        assert!(!settings.general.close_without_welcome);
        assert!(!settings.general.close_tabs_with_window);
    }
    for close_window in [false, true] {
        for close_tabs in [false, true] {
            let mut settings = Settings::default();
            settings.general.close_without_welcome = close_window;
            settings.general.close_tabs_with_window = close_tabs;
            let json = serde_json::to_value(&settings).unwrap();
            assert_eq!(json["general"]["closeWithoutWelcome"], close_window);
            assert_eq!(json["general"]["closeTabsWithWindow"], close_tabs);
            assert_eq!(serde_json::from_value::<Settings>(json).unwrap().general, settings.general);
        }
    }
}

#[test]
fn markdown_preview_layout_defaults_and_round_trips() {
    let old: Settings = serde_json::from_str(r#"{"languages":{"markdown":{"previewFontSize":16}}}"#).unwrap();
    assert_eq!(old.languages.markdown.preview_layout, MarkdownPreviewLayout::SideBySide);
    assert_eq!(old.languages.markdown.preview_font_size, Some(16));

    let stacked: Settings = serde_json::from_str(r#"{"languages":{"markdown":{"previewLayout":"stacked"}}}"#).unwrap();
    assert_eq!(stacked.languages.markdown.preview_layout, MarkdownPreviewLayout::Stacked);
    let saved = serde_json::to_value(&stacked).unwrap();
    assert_eq!(saved["languages"]["markdown"]["previewLayout"], "stacked");
    assert_eq!(serde_json::from_value::<Settings>(saved).unwrap().languages.markdown, stacked.languages.markdown);
}

#[test]
fn cmake_profile_argument_arrays_round_trip() {
    let mut settings = Settings::default();
    assert!(settings.cmake.profiles.is_none());
    assert!(CMakeProfile::default().cmake_args.is_empty());
    assert!(CMakeProfile::default().build_args.is_empty());
    let profile = CMakeProfile {
        cmake_args: ["-DMESSAGE=two words", "-DQUOTE=\"hello\"", ""].map(String::from).into(),
        build_args: ["-j", "8", "--", "LABEL=it's a build"].map(String::from).into(),
        ..Default::default()
    };
    settings.cmake.profiles = Some(vec![profile.clone()]);
    let value = serde_json::to_value(&settings).unwrap();
    assert_eq!(value["cmake"]["profiles"][0]["cmakeArgs"], serde_json::json!(profile.cmake_args));
    assert_eq!(value["cmake"]["profiles"][0]["buildArgs"], serde_json::json!(profile.build_args));
    assert_eq!(serde_json::from_value::<Settings>(value).unwrap(), settings);
}

#[test]
fn data_written_before_docker_toolchains_still_loads_and_the_new_fields_round_trip() {
    // A toolchain and a profile as the previous version saved them.
    let old: Settings = serde_json::from_str(
        r#"{"toolchains":[{"name":"MinGW","kind":"mingw","path":"C:/msys64/mingw64","buildTool":"mingw32-make"}],
                "cmake":{"profiles":[{"name":"Debug","buildType":"Debug","toolchain":"MinGW","buildArgs":["-j","8"]}]}}"#,
    )
    .unwrap();
    let toolchain = &old.toolchains[0];
    assert_eq!(toolchain.kind, ToolchainKind::MinGw);
    assert!(toolchain.image.is_empty() && toolchain.docker_connection.is_empty());
    assert!(toolchain.run_options.is_empty() && !toolchain.image_user);
    let profile = &old.cmake.profiles.as_ref().unwrap()[0];
    assert!(!profile.container, "resolved state is never read from a file");
    let docker = Toolchain {
        name: "Ubuntu".into(),
        kind: ToolchainKind::Docker,
        image: "ubuntu:24.04".into(),
        docker_connection: "remote".into(),
        run_options: "--network host".into(),
        image_user: true,
        ..Default::default()
    };
    let saved = serde_json::to_value(&docker).unwrap();
    assert_eq!(saved["kind"], serde_json::json!("docker"));
    assert_eq!(serde_json::from_value::<Toolchain>(saved).unwrap(), docker);
}

#[test]
fn cache_variables_written_into_build_options_move_to_the_configure() {
    let args = |values: &[&str]| values.iter().map(|v| (*v).to_owned()).collect::<Vec<_>>();
    let (defines, build) = split_build_args(&args(&["-j", "8", "--clean-first"]));
    assert!(defines.is_empty());
    assert_eq!(build, ["-j", "8", "--clean-first"]);
    // `cmake --build` fails on `-D`; a CLion profile puts cache variables in this field.
    let (defines, build) =
        split_build_args(&args(&["-DCMAKE_TOOLCHAIN_FILE=/w/t.cmake", "-j", "8", "-DDEBUG=0", "--", "VERBOSE=1"]));
    assert_eq!(defines, ["-DCMAKE_TOOLCHAIN_FILE=/w/t.cmake", "-DDEBUG=0"]);
    assert_eq!(build, ["-j", "8", "--", "VERBOSE=1"], "what follows -- is the native tool's, kept as written");
    // After `--` nothing is CMake's, so a stray `-D` stays with the native build tool.
    let (defines, build) = split_build_args(&args(&["--", "-DSOMETHING=else"]));
    assert!(defines.is_empty());
    assert_eq!(build, ["--", "-DSOMETHING=else"]);
}

#[test]
fn a_configure_is_skipped_only_when_the_cache_already_holds_the_defines() {
    let args = |values: &[&str]| values.iter().map(|v| (*v).to_owned()).collect::<Vec<_>>();
    let cache = "# a comment\nCMAKE_BUILD_TYPE:STRING=Debug\nDEBUG:BOOL=0\nQUOTED:STRING=\"a;b\"\n";
    assert!(cache_holds(cache, &[]), "no defines needs no configure");
    assert!(cache_holds(cache, &args(&["-DDEBUG=0"])), "the value it holds");
    assert!(cache_holds(cache, &args(&["-DDEBUG:BOOL=0"])), "a typed name names the same entry");
    assert!(cache_holds(cache, &args(&["-DQUOTED=a;b"])), "quotes are the cache's, not the value's");
    // What makes a configure necessary: a new value, one the cache never had, a name that only
    // shares a prefix, and an empty `-D`.
    assert!(!cache_holds(cache, &args(&["-DDEBUG=1"])));
    assert!(!cache_holds(cache, &args(&["-DUNSET=1"])));
    assert!(!cache_holds(cache, &args(&["-DDEBU=0"])));
    assert!(!cache_holds(cache, &args(&["-DDEBUG=0", "-DUNSET=1"])), "every define counts");
}

#[test]
fn file_icon_theme_options_default_empty_and_round_trip() {
    let old: Settings = serde_json::from_str(r#"{"appearance":{"fileIconTheme":"p/t"}}"#).unwrap();
    assert!(old.appearance.file_icon_theme_options.is_empty());
    let json = serde_json::json!({"appearance":{"fileIconThemeOptions":{"p/t":{
        "groups":{"tests":true},"choices":{"arrows":"plusminus"},"hideFiles":true,"hideFolders":false,"hollowFolders":true,"hideUiIcons":true,"hidePsiIcons":false,
        "monochrome":"#546e7a","saturation":5,"opacity":80,"iconSize":20,"rowHeight":30,"accent":"#009688"}}}});
    let settings: Settings = serde_json::from_value(json.clone()).unwrap();
    let options = &settings.appearance.file_icon_theme_options["p/t"];
    assert!(options.hide_files && options.hollow_folders && !options.hide_folders);
    assert!(options.hide_ui_icons && !options.hide_psi_icons);
    assert!(options.groups["tests"]);
    assert_eq!(options.choices["arrows"], "plusminus");
    assert_eq!(
        (options.saturation, options.opacity, options.icon_size, options.row_height),
        (Some(5), Some(80), Some(20), Some(30))
    );
    assert_eq!(options.monochrome.as_deref(), Some("#546e7a"));
    assert_eq!(options.accent.as_deref(), Some("#009688"));
    let value = serde_json::to_value(&settings).unwrap();
    let restored: Settings = serde_json::from_value(value).unwrap();
    assert_eq!(restored, settings);
    let plain = serde_json::to_value(FileIconThemeOptions::default()).unwrap();
    assert_eq!(plain["hideFiles"], false);
    assert_eq!(plain["hideUiIcons"], false);
    assert_eq!(plain["hidePsiIcons"], false);
    assert_eq!(plain["monochrome"], serde_json::Value::Null);
    assert_eq!(plain["groups"], serde_json::json!({}));
}

#[test]
fn ui_font_fallback_defaults_empty_and_round_trips() {
    let old: Settings = serde_json::from_str(r#"{"appearance":{"useCustomFont":true}}"#).unwrap();
    assert!(old.appearance.ui_font_fallback.is_empty());
    for family in ["", "Songti SC", "Maple Mono NF CN"] {
        let mut settings = Settings::default();
        settings.appearance.ui_font_fallback = family.into();
        let json = serde_json::to_value(&settings).unwrap();
        assert_eq!(json["appearance"]["uiFontFallback"], family);
        let restored: Settings = serde_json::from_value(json).unwrap();
        assert_eq!(restored.appearance.ui_font_fallback, family);
    }
}

#[test]
fn rainbow_bracket_options_default_and_round_trip() {
    let old: Settings = serde_json::from_str(r#"{"editor":{"rainbowBrackets":true}}"#).unwrap();
    assert!(old.editor.rainbow_brackets);
    assert_eq!(old.editor.rainbow_bracket_kinds, RainbowBracketKinds::default());
    assert_eq!(old.editor.rainbow_bracket_colors, 3);
    let defaults = Settings::default().editor;
    assert!(!defaults.rainbow_brackets);
    let kinds = defaults.rainbow_bracket_kinds;
    assert!(kinds.round && kinds.square && kinds.curly && !kinds.angle);

    let mut settings = Settings::default();
    settings.editor.rainbow_bracket_kinds =
        RainbowBracketKinds { round: false, square: true, curly: true, angle: true };
    settings.editor.rainbow_bracket_colors = 5;
    let json = serde_json::to_value(&settings).unwrap();
    assert_eq!(json["editor"]["rainbowBracketKinds"]["angle"], true);
    assert_eq!(json["editor"]["rainbowBracketColors"], 5);
    let restored: Settings = serde_json::from_value(json).unwrap();
    assert_eq!(restored.editor.rainbow_bracket_kinds, settings.editor.rainbow_bracket_kinds);
    assert_eq!(restored.editor.rainbow_bracket_colors, 5);
}

#[test]
fn only_monospaced_fonts_defaults_on_and_round_trips() {
    let old: Settings = serde_json::from_str(r#"{"editor":{"ligatures":true}}"#).unwrap();
    assert!(old.editor.only_monospaced_fonts);
    let mut settings = Settings::default();
    settings.editor.only_monospaced_fonts = false;
    let json = serde_json::to_value(&settings).unwrap();
    assert_eq!(json["editor"]["onlyMonospacedFonts"], false);
    let restored: Settings = serde_json::from_value(json).unwrap();
    assert!(!restored.editor.only_monospaced_fonts);
}

#[test]
fn docstring_format_defaults_and_round_trips() {
    let old: Settings = serde_json::from_str(r#"{"editor":{"semanticHighlighting":true}}"#).unwrap();
    assert_eq!(old.editor.docstring_format, "rest");
    assert_eq!(Settings::default().editor.docstring_format, "rest");
    for format in ["plain", "rest", "epytext", "google", "numpy"] {
        let mut settings = Settings::default();
        settings.editor.docstring_format = format.into();
        let json = serde_json::to_value(&settings).unwrap();
        assert_eq!(json["editor"]["docstringFormat"], format);
        let restored: Settings = serde_json::from_value(json).unwrap();
        assert_eq!(restored.editor.docstring_format, format);
    }
}

#[test]
fn docstring_type_placeholders_default_off_and_round_trip() {
    let old: Settings = serde_json::from_str(r#"{"editor":{"docstringFormat":"google"}}"#).unwrap();
    assert!(!old.editor.docstring_type_placeholders);
    assert!(!Settings::default().editor.docstring_type_placeholders);
    let mut settings = Settings::default();
    settings.editor.docstring_type_placeholders = true;
    let json = serde_json::to_value(&settings).unwrap();
    assert_eq!(json["editor"]["docstringTypePlaceholders"], true);
    let restored: Settings = serde_json::from_value(json).unwrap();
    assert!(restored.editor.docstring_type_placeholders);
}

#[test]
fn dim_inactive_code_defaults_on_and_round_trips() {
    let mut settings = Settings::default();
    assert!(settings.editor.dim_inactive_code);
    settings.editor.dim_inactive_code = false;
    let json = serde_json::to_value(&settings).unwrap();
    assert_eq!(json["editor"]["dimInactiveCode"], false);
    let restored: Settings = serde_json::from_value(json).unwrap();
    assert!(!restored.editor.dim_inactive_code);
    // Settings written before the option existed keep clangd's inactive-code grey.
    let old: Settings = serde_json::from_str(r#"{"editor":{"semanticHighlighting":true}}"#).unwrap();
    assert!(old.editor.dim_inactive_code);
}

#[test]
fn tool_window_badges_default_on_and_round_trip() {
    let old: Settings = serde_json::from_str(r#"{"appearance":{"showToolWindowNames":true}}"#).unwrap();
    assert!(old.appearance.show_tool_window_badges);
    assert!(Settings::default().appearance.show_tool_window_badges);
    for enabled in [false, true] {
        let mut settings = Settings::default();
        settings.appearance.show_tool_window_badges = enabled;
        let json = serde_json::to_value(&settings).unwrap();
        assert_eq!(json["appearance"]["showToolWindowBadges"], enabled);
        let restored: Settings = serde_json::from_value(json).unwrap();
        assert_eq!(restored.appearance.show_tool_window_badges, enabled);
    }
}

#[test]
fn toggle_tool_windows_on_shortcut_defaults_off_and_round_trips() {
    let old: Settings = serde_json::from_str(r#"{"appearance":{"showToolWindowNames":true}}"#).unwrap();
    assert!(!old.appearance.toggle_tool_windows_on_shortcut);
    assert!(!Settings::default().appearance.toggle_tool_windows_on_shortcut);
    for enabled in [true, false] {
        let mut settings = Settings::default();
        settings.appearance.toggle_tool_windows_on_shortcut = enabled;
        let json = serde_json::to_value(&settings).unwrap();
        assert_eq!(json["appearance"]["toggleToolWindowsOnShortcut"], enabled);
        let restored: Settings = serde_json::from_value(json).unwrap();
        assert_eq!(restored.appearance.toggle_tool_windows_on_shortcut, enabled);
    }
}

#[test]
fn tree_sticky_scroll_defaults_off_and_loads_from_old_settings() {
    let defaults = AppearanceSettings::default();
    assert!(!defaults.tree_sticky_scroll);
    assert_eq!(defaults.tree_sticky_scroll_max_rows, 5);
    let old: Settings = serde_json::from_str(r#"{"appearance":{"smallTreeIndents":true}}"#).unwrap();
    assert!(!old.appearance.tree_sticky_scroll);
    assert_eq!(old.appearance.tree_sticky_scroll_max_rows, 5);
    let json = serde_json::to_value(Settings::default()).unwrap();
    assert_eq!(json["appearance"]["treeStickyScroll"], false);
    assert_eq!(json["appearance"]["treeStickyScrollMaxRows"], 5);
}

#[test]
fn double_click_opens_diff_is_unset_by_default_and_round_trips() {
    let old: Settings = serde_json::from_str(r#"{"vcs":{"commit":{"nonModal":true}}}"#).unwrap();
    assert_eq!(old.vcs.commit.double_click_opens_diff, None);
    // The unset value shows up as `null` in the defaults: `SettingsStore::set` only
    // accepts a key path it finds there.
    let json = serde_json::to_value(Settings::default()).unwrap();
    assert_eq!(json["vcs"]["commit"]["doubleClickOpensDiff"], serde_json::Value::Null);
    for on in [true, false] {
        let mut settings = Settings::default();
        settings.vcs.commit.double_click_opens_diff = Some(on);
        let json = serde_json::to_value(&settings).unwrap();
        assert_eq!(json["vcs"]["commit"]["doubleClickOpensDiff"], on);
        let restored: Settings = serde_json::from_value(json).unwrap();
        assert_eq!(restored.vcs.commit.double_click_opens_diff, Some(on));
    }
    // Explicit `null` reads back as unset.
    let cleared: Settings = serde_json::from_str(r#"{"vcs":{"commit":{"doubleClickOpensDiff":null}}}"#).unwrap();
    assert_eq!(cleared.vcs.commit.double_click_opens_diff, None);
}

#[test]
fn claude_status_line_default_and_round_trip() {
    let mut settings: Settings = serde_json::from_str(r#"{"agents":{"showCost":true}}"#).unwrap();
    assert!(!settings.agents.show_claude_status_line);
    assert!(!Settings::default().agents.show_claude_status_line);

    settings.agents.show_claude_status_line = true;
    let json = serde_json::to_value(&settings).unwrap();
    assert_eq!(json["agents"]["showClaudeStatusLine"], true);
    let restored: Settings = serde_json::from_value(json).unwrap();
    assert!(restored.agents.show_claude_status_line);
}

#[test]
fn agent_meters_default_and_round_trip() {
    let old: Settings = serde_json::from_str(r#"{"agents":{"showCost":true,"foldTurns":true}}"#).unwrap();
    assert!(old.agents.show_cost);
    assert!(old.agents.show_context_usage && old.agents.show_work_time && old.agents.show_usage_limits);
    assert!(!old.agents.fit_window_width);
    assert!(!Settings::default().agents.show_cost);
    assert!(!Settings::default().agents.fit_window_width);
    let mut settings = Settings::default();
    settings.agents.show_usage_limits = false;
    settings.agents.fit_window_width = true;
    let json = serde_json::to_value(&settings).unwrap();
    assert_eq!(json["agents"]["showUsageLimits"], false);
    assert_eq!(json["agents"]["fitWindowWidth"], true);
    let restored: Settings = serde_json::from_value(json).unwrap();
    assert_eq!(restored.agents, settings.agents);
}

#[test]
fn hand_edited_agent_values_it_does_not_know_keep_the_rest() {
    let settings: Settings = serde_json::from_str(
        r#"{"editor":{"fontSize":17},"agents":{"thinking":"open","sendWith":"modEnter",
                "defaults":{"claude":{"model":"opus","effort":3},"codex":"x"},
                "customModels":{"codex":["relay/glm-6"]}}}"#,
    )
    .unwrap();
    assert_eq!(settings.editor.font_size, 17.0);
    assert_eq!(settings.agents.thinking, ThinkingDisplay::Auto);
    assert_eq!(settings.agents.send_with, SendKey::ModEnter);
    assert_eq!(
        settings.agents.defaults,
        BTreeMap::from([("claude".into(), BTreeMap::from([("model".into(), "opus".into())]))])
    );
    assert_eq!(settings.agents.custom_models, BTreeMap::from([("codex".into(), vec!["relay/glm-6".into()])]));
}

#[test]
fn main_menu_style_defaults_and_round_trips() {
    let old: Settings = serde_json::from_str(r#"{"appearance":{"compactMode":true}}"#).unwrap();
    assert_eq!(old.appearance.main_menu_style, "hamburger");
    assert!(old.appearance.main_menu_alt);
    let merged: Settings = serde_json::from_str(r#"{"appearance":{"mainMenuStyle":"merged"}}"#).unwrap();
    assert_eq!(merged.appearance.main_menu_style, "merged");
    assert_eq!(serde_json::to_value(merged).unwrap()["appearance"]["mainMenuStyle"], "merged");
    let off: Settings = serde_json::from_str(r#"{"appearance":{"mainMenuAlt":false}}"#).unwrap();
    assert!(!off.appearance.main_menu_alt);
    assert_eq!(serde_json::to_value(off).unwrap()["appearance"]["mainMenuAlt"], false);
}

#[test]
fn settings_open_in_a_separate_window_unless_turned_off() {
    let old: Settings = serde_json::from_str(r#"{"appearance":{"compactMode":true}}"#).unwrap();
    assert!(old.appearance.settings_in_separate_window);
    let off: Settings = serde_json::from_str(r#"{"appearance":{"settingsInSeparateWindow":false}}"#).unwrap();
    assert!(!off.appearance.settings_in_separate_window);
    assert_eq!(serde_json::to_value(off).unwrap()["appearance"]["settingsInSeparateWindow"], false);
}

#[test]
fn editor_font_weights_default_to_regular_and_bold() {
    let json = serde_json::to_value(Settings::default()).unwrap();
    assert_eq!(json["editor"]["fontWeight"], 400);
    assert_eq!(json["editor"]["boldFontWeight"], 700);
    let s: Settings = serde_json::from_str(r#"{"editor":{"fontWeight":300,"boldFontWeight":600}}"#).unwrap();
    assert_eq!((s.editor.font_weight, s.editor.bold_font_weight), (300, 600));
    assert_eq!(s.editor.font_size, 13.0);
}

#[test]
fn keymap_per_os_table_resolves_to_the_host_os_entry() {
    let table = serde_json::json!({ "keymap": { HOST_KEYMAP_OS: "custom.x", "other": "custom.y" } });
    assert_eq!(serde_json::from_value::<Settings>(table).unwrap().keymap, "custom.x");
    let without = serde_json::json!({ "keymap": { "other": "custom.y" } });
    assert_eq!(serde_json::from_value::<Settings>(without).unwrap().keymap, default_keymap());
    let plain = serde_json::json!({ "keymap": "eclipse-windows" });
    assert_eq!(serde_json::from_value::<Settings>(plain).unwrap().keymap, "eclipse-windows");
}

#[test]
fn keymap_overrides_are_camel_case_and_default_empty() {
    let s: Settings =
        serde_json::from_str(r#"{"keymapOverrides":{"file.save":["Meta+S","Ctrl+S"],"vcs.commit":[]}}"#).unwrap();
    assert_eq!(s.keymap_overrides["file.save"], vec!["Meta+S", "Ctrl+S"]);
    assert!(s.keymap_overrides["vcs.commit"].is_empty());
    assert_eq!(s.keymap, default_keymap());
    let json = serde_json::to_value(Settings::default()).unwrap();
    assert_eq!(json["keymapOverrides"], serde_json::json!({}));
}

#[test]
fn custom_keymaps_round_trip() {
    let s: Settings = serde_json::from_str(
        r#"{"keymap":"custom.mine","customKeymaps":{"custom.mine":{"name":"Mine","parent":"vscode-macos","overrides":{"file.save":[]}}}}"#,
    )
    .unwrap();
    let k = &s.custom_keymaps["custom.mine"];
    assert_eq!((k.name.as_str(), k.parent.as_str()), ("Mine", "vscode-macos"));
    assert!(k.overrides["file.save"].is_empty());
    assert_eq!(serde_json::to_value(Settings::default()).unwrap()["customKeymaps"], serde_json::json!({}));
}

#[test]
fn action_abbreviations_round_trip() {
    let s: Settings =
        serde_json::from_str(r#"{"actionAbbreviations":{"file.save":["save","s"],"vcs.commit":[]}}"#).unwrap();
    assert_eq!(s.action_abbreviations["file.save"], vec!["save", "s"]);
    assert!(s.action_abbreviations["vcs.commit"].is_empty());
    let json = serde_json::to_value(Settings::default()).unwrap();
    assert_eq!(json["actionAbbreviations"], serde_json::json!({}));
}

#[test]
fn exclude_files_patterns_join_the_file_excludes() {
    let s: Settings = serde_json::from_str(
        r#"{"files":{"exclude":[],"ignoredNames":[]},"projectStructure":{"excludeFiles":" *.log ; tmp*;;"}}"#,
    )
    .unwrap();
    assert_eq!(s.project_structure.exclude_file_patterns(), vec!["*.log", "tmp*"]);
    assert_eq!(s.file_excludes(), vec!["*.log", "tmp*"]);
    assert!(Settings::default().files.file_types.is_empty());
}

#[test]
fn project_structure_modules_libraries_facets_and_artifacts_round_trip() {
    let old: Settings = serde_json::from_str(r#"{"projectStructure":{"sourceRoots":["src"]}}"#).unwrap();
    assert!(old.project_structure.compiler_output.is_empty());
    assert!(old.project_structure.modules.is_empty());
    assert!(old.project_structure.libraries.is_empty());
    assert!(old.project_structure.facets.is_empty());
    assert!(old.project_structure.artifacts.is_empty());
    assert!(old.languages.java.language_level.is_empty());

    let mut settings = Settings::default();
    settings.languages.java.language_level = "21".into();
    settings.project_structure.compiler_output = "out/production".into();
    settings.project_structure.modules.insert(
        "backend".into(),
        ModuleStructureSettings {
            jdk: "/opt/jdk-21".into(),
            language_level: "21".into(),
            compiler_output: "backend/target/classes".into(),
            test_compiler_output: "backend/target/test-classes".into(),
            dependencies: vec![ModuleDependency {
                kind: "library".into(),
                target: "custom-lib".into(),
                scope: DependencyScope::Compile,
                exported: true,
            }],
        },
    );
    settings.project_structure.libraries.push(ProjectLibrary {
        name: "custom-lib".into(),
        classes: vec!["lib/custom.jar".into()],
        sources: vec!["lib/custom-sources.jar".into()],
        javadocs: Vec::new(),
        scope: DependencyScope::Compile,
    });
    settings.project_structure.facets.push(FacetConfig {
        kind: "web".into(),
        module: "backend".into(),
        descriptor: "src/main/webapp/WEB-INF/web.xml".into(),
        web_root: "src/main/webapp".into(),
    });
    settings.project_structure.artifacts.push(ArtifactConfig {
        name: "backend:war exploded".into(),
        kind: ArtifactKind::WarExploded,
        module: "backend".into(),
        output_directory: "out/artifacts/backend_war_exploded".into(),
        main_class: String::new(),
        include_libraries: vec!["custom-lib".into()],
        extract_libraries: false,
    });

    let value = serde_json::to_value(&settings).unwrap();
    assert_eq!(value["languages"]["java"]["languageLevel"], "21");
    assert_eq!(value["projectStructure"]["compilerOutput"], "out/production");
    assert_eq!(value["projectStructure"]["artifacts"][0]["kind"], "warExploded");
    assert!(value["projectStructure"]["artifacts"][0].get("extractLibraries").is_none());
    let restored: Settings = serde_json::from_value(value).unwrap();
    assert_eq!(restored, settings);

    // Old artifact JSON without `extractLibraries` defaults to false; true round-trips.
    let legacy: ArtifactConfig =
        serde_json::from_str(r#"{"name":"app","kind":"jar","module":".","includeLibraries":["deps"]}"#).unwrap();
    assert!(!legacy.extract_libraries);
    let fat = ArtifactConfig { extract_libraries: true, ..legacy };
    let fat_val = serde_json::to_value(&fat).unwrap();
    assert_eq!(fat_val["extractLibraries"], true);
    assert_eq!(serde_json::from_value::<ArtifactConfig>(fat_val).unwrap(), fat);
}

#[test]
fn a_web_facet_serves_its_web_root_or_the_folder_of_its_descriptor() {
    let mut facet = FacetConfig {
        kind: "web".into(),
        module: ".".into(),
        descriptor: "src/main/webapp/WEB-INF/web.xml".into(),
        web_root: String::new(),
    };
    assert_eq!(facet.web_dir(), "src/main/webapp");
    facet.web_root = " WebRoot ".into();
    assert_eq!(facet.web_dir(), "WebRoot");
    // A descriptor that is not a `WEB-INF/web.xml` names no folder at all.
    facet.web_root = String::new();
    facet.descriptor = "src/main/resources/META-INF/persistence.xml".into();
    assert_eq!(facet.web_dir(), "");
}

#[test]
fn background_projects_default_to_off_with_no_paths_30_idle_minutes_and_a_limit_of_8() {
    for settings in [Settings::default(), serde_json::from_str(r#"{"mcpServer":{"enabled":true}}"#).unwrap()] {
        let mcp = settings.mcp_server;
        assert_eq!(mcp.background_projects, McpBackgroundProjects::Off);
        assert!(mcp.background_project_paths.is_empty());
        assert_eq!((mcp.background_idle_minutes, mcp.background_project_limit), (30, 8));
    }
}

#[test]
fn a_bad_background_mode_or_path_list_reads_as_its_default_and_keeps_the_rest() {
    for (key, bad) in
        [("backgroundProjects", serde_json::json!("bogus")), ("backgroundProjectPaths", serde_json::json!(5))]
    {
        let mut json = serde_json::json!({
            "appearance": { "theme": "solarized-dark" },
            "mcpServer": {
                "enabled": true,
                "port": 7000,
                "backgroundProjects": "listed",
                "backgroundProjectPaths": ["/projects/inventory"],
                "backgroundIdleMinutes": 10,
                "backgroundProjectLimit": 3,
            },
        });
        json["mcpServer"][key] = bad;
        let settings: Settings = serde_json::from_value(json).unwrap_or_else(|e| panic!("{key}: {e}"));
        let mcp = settings.mcp_server;
        let (mode, paths) = if key == "backgroundProjects" {
            (McpBackgroundProjects::Off, vec!["/projects/inventory".to_owned()])
        } else {
            (McpBackgroundProjects::Listed, Vec::new())
        };
        assert_eq!((mcp.background_projects, mcp.background_project_paths), (mode, paths), "{key}");
        assert_eq!((mcp.enabled, mcp.port), (true, 7000), "{key}");
        assert_eq!((mcp.background_idle_minutes, mcp.background_project_limit), (10, 3), "{key}");
        assert_eq!(settings.appearance.theme, "solarized-dark", "{key}");
    }
}

#[test]
fn background_project_settings_round_trip() {
    for mode in [McpBackgroundProjects::Off, McpBackgroundProjects::Trusted, McpBackgroundProjects::Listed] {
        let mut settings = Settings::default();
        settings.mcp_server.background_projects = mode;
        settings.mcp_server.background_project_paths = vec!["/projects/inventory".into(), "/projects/billing".into()];
        settings.mcp_server.background_idle_minutes = 0;
        settings.mcp_server.background_project_limit = 32;
        let json = serde_json::to_string(&settings).unwrap();
        assert!(json.contains(r#""backgroundProjects":""#), "{json}");
        let restored: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.mcp_server, settings.mcp_server);
    }
}

#[test]
fn agent_idle_release_minutes_defaults_to_5_round_trips_and_clamps_delay() {
    for settings in [Settings::default(), serde_json::from_str(r#"{"agents":{}}"#).unwrap()] {
        assert_eq!(settings.agents.idle_release_minutes, DEFAULT_AGENT_IDLE_RELEASE_MINUTES);
        assert_eq!(settings.agents.idle_release_minutes, 5);
    }
    for minutes in [0, 5, 30, MAX_AGENT_IDLE_RELEASE_MINUTES] {
        let mut settings = Settings::default();
        settings.agents.idle_release_minutes = minutes;
        let json = serde_json::to_string(&settings).unwrap();
        assert!(json.contains(&format!(r#""idleReleaseMinutes":{minutes}"#)), "{json}");
        let restored: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.agents.idle_release_minutes, minutes);
    }
    assert_eq!(agent_idle_release_delay(0), None);
    assert_eq!(agent_idle_release_delay(5), Some(std::time::Duration::from_secs(5 * 60)));
    assert_eq!(agent_idle_release_delay(60), Some(std::time::Duration::from_secs(60 * 60)));
    assert_eq!(
        agent_idle_release_delay(MAX_AGENT_IDLE_RELEASE_MINUTES + 500),
        Some(std::time::Duration::from_secs(u64::from(MAX_AGENT_IDLE_RELEASE_MINUTES) * 60))
    );
}
