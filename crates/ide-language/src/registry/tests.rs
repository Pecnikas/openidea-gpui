use super::*;
use std::collections::{HashMap, HashSet};

/// `name`s exported by `@codemirror/language-data` or built into `src/editor/core/cm/languages.ts`
/// (the UI resolves `ui-mode` against these).
const UI_MODES: &[&str] = &[
    "AsciiDoc",
    "Batch",
    "C",
    "C++",
    "CQL",
    "CSS",
    "Go",
    "Go HTML Template",
    "Go Template",
    "HTML",
    "Java",
    "JavaScript",
    "Jinja",
    "Jinja HTML",
    "JSON",
    "JSX",
    "LESS",
    "Liquid",
    "MariaDB SQL",
    "Markdown",
    "MS SQL",
    "MySQL",
    "PHP",
    "PLSQL",
    "PostgreSQL",
    "Python",
    "Rust",
    "Sass",
    "SCSS",
    "SQL",
    "SQLite",
    "TSX",
    "TypeScript",
    "WebAssembly",
    "XML",
    "YAML",
    "APL",
    "PGP",
    "ASN.1",
    "Asterisk",
    "Brainfuck",
    "Cobol",
    "C#",
    "Django Template",
    "Clojure",
    "ClojureScript",
    "Closure Stylesheets (GSS)",
    "CMake",
    "CoffeeScript",
    "Common Lisp",
    "Cypher",
    "Cython",
    "Crystal",
    "D",
    "Dart",
    "diff",
    "Dockerfile",
    "DTD",
    "Dylan",
    "EBNF",
    "ECL",
    "edn",
    "Eiffel",
    "Elm",
    "Erlang",
    "Esper",
    "Factor",
    "FCL",
    "Forth",
    "Fortran",
    "F#",
    "Gas",
    "Gherkin",
    "Groovy",
    "Haskell",
    "Haxe",
    "Helm Template",
    "HLSL",
    "HXML",
    "HTTP",
    "IDL",
    "JSON-LD",
    "Julia",
    "Kotlin",
    "LiveScript",
    "Log",
    "Lua",
    "mIRC",
    "Mathematica",
    "Modelica",
    "MUMPS",
    "Mbox",
    "Nginx",
    "NSIS",
    "NTriples",
    "Objective-C",
    "Objective-C++",
    "OCaml",
    "Octave",
    "Oz",
    "Pascal",
    "Perl",
    "Pig",
    "PowerShell",
    "Properties files",
    "ProtoBuf",
    "Protobuf Text Format",
    "Pug",
    "Puppet",
    "Q",
    "R",
    "RPM Changes",
    "RPM Spec",
    "reStructuredText",
    "Ruby",
    "SAS",
    "Scala",
    "Scheme",
    "ShaderLab",
    "Shell",
    "Sieve",
    "Smalltalk",
    "Solr",
    "SML",
    "SPARQL",
    "Spreadsheet",
    "Squirrel",
    "Stylus",
    "Swift",
    "sTeX",
    "LaTeX",
    "SystemVerilog",
    "Tcl",
    "Textile",
    "TiddlyWiki",
    "Tiki wiki",
    "TOML",
    "Troff",
    "TTCN",
    "TTCN_CFG",
    "Turtle",
    "Typst",
    "Web IDL",
    "VB.NET",
    "VBScript",
    "Velocity",
    "Verilog",
    "VHDL",
    "XQuery",
    "Yacas",
    "Z80",
    "MscGen",
    "Xù",
    "MsGenny",
    "Vue",
    "Angular Template",
    "Angular TypeScript",
    "Thymeleaf",
    "EJS",
    "ERB",
    "T4",
    "Blade",
    "Twig",
    "JSP",
    "Razor",
    "FreeMarker",
    "Astro",
    "GoMod",
];

fn reg() -> LanguageRegistry {
    LanguageRegistry::load(None).unwrap()
}

fn detect(reg: &LanguageRegistry, path: &str) -> String {
    reg.detect(Path::new(path), None).0
}

/// The .NET files get their SchemaStore schemas in the JSON server (#7729).
#[test]
fn dotnet_json_files_have_schemas() {
    let registry = LanguageRegistry::load(None).unwrap();
    for (path, url) in [
        ("app/global.json", "https://json.schemastore.org/global.json"),
        ("app/Properties/launchSettings.json", "https://json.schemastore.org/launchsettings.json"),
    ] {
        let language = registry.detect(Path::new(path), None);
        let config = registry.get(&language).unwrap();
        let settings = config.language_servers[0].settings.as_ref().unwrap();
        let name = Path::new(path).file_name().unwrap().to_str().unwrap();
        let schema = settings["json"]["schemas"].as_array().unwrap().iter().find(|s| s["fileMatch"][0] == name);
        assert_eq!(schema.unwrap()["url"], url, "{path}");
    }
}

#[test]
fn unity_assembly_definitions_get_schemas() {
    let registry = LanguageRegistry::load(None).unwrap();
    for (path, pattern) in [("Assets/Core/Game.asmdef", "*.asmdef"), ("Assets/Ref.asmref", "*.asmref")] {
        let language = registry.detect(Path::new(path), None);
        assert_eq!(language.as_str(), "jsonc", "{path}");
        let config = registry.get(&language).unwrap();
        let settings = config.language_servers[0].settings.as_ref().unwrap();
        let schema = settings["json"]["schemas"].as_array().unwrap().iter().find(|s| s["fileMatch"][0] == pattern);
        assert!(schema.unwrap()["schema"]["properties"].is_object(), "{path}");
    }
}

#[test]
fn unity_yaml_is_highlighting_only() {
    let reg = reg();
    let language = reg.get(&LanguageId::new("unity-yaml")).unwrap();
    assert_eq!(language.ui_mode.as_deref(), Some("YAML"));
    assert!(language.tree_sitter.is_none());
    assert!(language.language_servers.is_empty(), "Unity YAML must not start the generic YAML server");
    for path in [
        "Assets/Scenes/Main.unity",
        "Assets/Scenes/Main.scene",
        "Assets/Data/Hero.asset",
        "Assets/Prefabs/Player.prefab",
        "Assets/UI/Theme.mat",
        "Assets/Anim/Idle.anim",
        "Assets/Anim/Idle.controller",
        "Assets/Anim/Idle.overrideController",
        "Assets/Config/lighting.lighting",
        "Assets/Config/Default.shadervariants",
    ] {
        assert_eq!(detect(&reg, path), "unity-yaml", "{path}");
    }
}

#[test]
fn json_lines_need_no_server() {
    let reg = reg();
    let jsonl = reg.get(&LanguageId::new("jsonl")).unwrap();
    assert_eq!(jsonl.ui_mode.as_deref(), Some("JSON"));
    assert_eq!(jsonl.tree_sitter.as_deref(), Some("json"));
    assert!(jsonl.language_servers.is_empty(), "JSONL must not start the strict JSON server");
    for path in ["events.jsonl", "logs/rollout.ndjson", "trace.JSONL", "a.ldjson", "a.jsonlines", "places.geojsonl"] {
        assert_eq!(detect(&reg, path), "jsonl", "{path}");
    }
    // Plain JSON files still keep validation and their schemas.
    let json = reg.get(&LanguageId::new("json")).unwrap();
    assert!(!json.language_servers.is_empty());
    assert!(json.language_servers.iter().any(|s| s.name == "vscode-json-language-server"));
    assert_eq!(detect(&reg, "package.json"), "json");
    assert_eq!(detect(&reg, "places.geojson"), "json");
    assert_eq!(detect(&reg, "Assets/Core/Game.asmdef"), "jsonc");
}

#[test]
fn ui_toolkit_languages_are_built_in() {
    let reg = reg();
    let uss = reg.get(&LanguageId::new("uss")).unwrap();
    assert_eq!(uss.ui_mode.as_deref(), Some("CSS"));
    assert_eq!(uss.line_comment.as_deref(), Some("//"));
    assert!(uss.language_servers.is_empty(), "USS must not start a CSS server");
    assert_eq!(uss.tree_sitter, None);

    let uxml = reg.get(&LanguageId::new("uxml")).unwrap();
    assert_eq!(uxml.ui_mode.as_deref(), Some("XML"));
    assert_eq!(uxml.tree_sitter.as_deref(), Some("xml"));
    assert!(uxml.language_servers.is_empty(), "UXML must not start the generic XML server");

    assert_eq!(detect(&reg, "Assets/UI/Theme.uss"), "uss");
    assert_eq!(detect(&reg, "Assets/UI/Window.uxml"), "uxml");
}

#[test]
fn builtins_parse_and_detect() {
    let reg = reg();
    assert_eq!(detect(&reg, "src/main.rs"), "rust");
    assert_eq!(detect(&reg, "a/b.TS"), "typescript");
    for path in ["guide.adoc", "guide.asciidoc", "GUIDE.ADOC"] {
        assert_eq!(detect(&reg, path), "asciidoc");
    }
    let asciidoc = reg.get(&LanguageId::new("asciidoc")).unwrap();
    assert_eq!(asciidoc.ui_mode.as_deref(), Some("AsciiDoc"));
    assert_eq!(asciidoc.line_comment.as_deref(), Some("//"));
    for path in ["guide.rst", "README.RST"] {
        assert_eq!(detect(&reg, path), "restructuredtext");
    }
    let rst = reg.get(&LanguageId::new("restructuredtext")).unwrap();
    assert_eq!(rst.ui_mode.as_deref(), Some("reStructuredText"));
    assert_eq!(rst.line_comment.as_deref(), Some(".."));
    assert_eq!(reg.detect(Path::new("script"), Some("#!/usr/bin/env python3")).as_str(), "python");
    assert_eq!(detect(&reg, "README"), "plaintext");
    assert_eq!(detect(&reg, "unknown.zzz"), "plaintext");
    assert_eq!(reg.get(&LanguageId::new("bat")).unwrap().line_comment.as_deref(), Some("@REM"));
    let json = reg.get(&LanguageId::new("json")).unwrap();
    assert_eq!(json.line_comment.as_deref(), Some("//"));
    assert_eq!(json.block_comment, Some(("/*".to_owned(), "*/".to_owned())));
    let rust = reg.get(&LanguageId::new("rust")).unwrap();
    assert_eq!(rust.language_servers[0].name, "rust-analyzer");
}

#[test]
fn detects_extensionless_cpp_toolchain_headers() {
    let reg = reg();
    for path in [
        "/usr/include/c++/13/vector",
        "/sdk/usr/include/c++/v1/__algorithm/copy",
        "C:/Program Files/LLVM/include/c++/v1/iostream",
        "C:/Program Files/Microsoft Visual Studio/VC/Tools/MSVC/14.40.33807/include/vector",
    ] {
        assert_eq!(detect(&reg, path), "cpp", "{path}");
    }
    assert_eq!(detect(&reg, "/project/vector"), "plaintext");
    assert_eq!(detect(&reg, "/project/include/vector"), "plaintext");
    assert_eq!(detect(&reg, "/usr/include/c++/13/README"), "plaintext");
}

#[test]
fn detects_cpp_header_signatures_outside_toolchain_trees() {
    let reg = reg();
    for line in [
        "// <vector> -*- C++ -*-",
        "// The -*- C++ -*- standard stream header.",
        "/* -*- mode: c++; tab-width: 4 -*- */",
        "// vector standard header",
        "// cstdint standard header (core)",
    ] {
        assert_eq!(reg.detect(Path::new("/copied/headers/vector"), Some(line)).as_str(), "cpp", "{line}");
    }

    for line in [
        "// -*- C -*-",
        "// -*- Objective-C++ -*-",
        "Emacs uses -*- C++ -*- mode markers.",
        "// vector internal header",
        "1.2.3",
    ] {
        assert_eq!(reg.detect(Path::new("/project/include/vector"), Some(line)).as_str(), "plaintext", "{line}");
    }

    assert_eq!(reg.detect(Path::new("/usr/include/c++/13/vector"), Some("/* Copyright */")).as_str(), "cpp");
    assert_eq!(reg.detect(Path::new("/usr/include/c++/13/vector"), Some("#!/usr/bin/env python3")).as_str(), "python");
    assert_eq!(reg.detect(Path::new("compat.h"), Some("// -*- C++ -*-")).as_str(), "c");
}

#[test]
fn razor_shares_the_csharp_roslyn_server() {
    let reg = reg();
    let razor = reg.get(&LanguageId::new("razor")).unwrap();
    assert_eq!(razor.ui_mode.as_deref(), Some("Razor"));
    assert_eq!(razor.block_comment, Some(("@*".to_owned(), "*@".to_owned())));
    assert!(razor.debugger.is_some(), "breakpoints go into views");
    // One instance per project serves both: the server keys instances by name and root,
    // and the first file opened decides its configuration.
    let csharp = reg.get(&LanguageId::new("csharp")).unwrap();
    let roslyn = |cfg: &crate::LanguageConfig| {
        cfg.language_servers.iter().find(|s| s.name == "roslyn-language-server").cloned().unwrap()
    };
    let (a, b) = (roslyn(&razor), roslyn(&csharp));
    assert_eq!(
        (&a.command, &a.args, &a.root_markers, &a.settings),
        (&b.command, &b.args, &b.root_markers, &b.settings)
    );
    assert!(!razor.language_servers.iter().any(|s| s.name == "csharp-ls"), "csharp-ls has no Razor");
}

#[test]
fn rainbow_bracket_nodes_reach_the_ui() {
    let reg = reg();
    let tsx = reg.get(&LanguageId::new("typescriptreact")).unwrap();
    assert_eq!(tsx.rainbow_brackets.angle, ["TypeArgList", "TypeParamList"]);
    assert!(tsx.rainbow_brackets.tags.iter().any(|t| t == "JSXOpenTag"));
    let info = crate::LanguageInfo::from(&reg.get(&LanguageId::new("html")).unwrap());
    assert_eq!(info.rainbow_brackets.tags, ["OpenTag", "CloseTag", "SelfClosingTag"]);
    let json = serde_json::to_value(&info).unwrap();
    assert_eq!(json["rainbowBrackets"]["tags"][0], "OpenTag");
    // Definitions without the table, as most are, get none.
    assert_eq!(reg.get(&LanguageId::new("python")).unwrap().rainbow_brackets, Default::default());
}

#[test]
fn alternative_servers_are_fallbacks() {
    let reg = reg();
    for (lang, servers) in [
        ("python", vec!["basedpyright", "pyright", "ty", "pyrefly"]),
        ("typescript", vec!["vtsls", "typescript-language-server"]),
        ("java", vec!["jdtls", "java-analyzer", "kmp-lsp"]),
        ("kotlin", vec!["kotlin-lsp", "kotlin-language-server", "kmp-lsp"]),
    ] {
        let cfg = reg.get(&LanguageId::new(lang)).unwrap();
        let got: Vec<(&str, bool)> = cfg
            .language_servers
            .iter()
            .filter(|s| !s.require_root_marker && s.features.is_empty())
            .map(|s| (s.name.as_str(), s.fallback))
            .collect();
        let expected: Vec<(&str, bool)> = servers.iter().enumerate().map(|(i, name)| (*name, i > 0)).collect();
        assert_eq!(got, expected);
    }
}

#[test]
fn java_analyzer_does_not_fill_empty_files() {
    let reg = reg();
    let java = reg.get(&LanguageId::new("java")).unwrap();
    let analyzer = java.language_servers.iter().find(|s| s.name == "java-analyzer").unwrap();
    assert_eq!(
        analyzer.initialization_options.as_ref().and_then(|v| v.get("newFileTemplate")).and_then(toml::Value::as_bool),
        Some(false)
    );
}

#[test]
fn angular_server_joins_typescript_and_html_in_angular_projects() {
    let reg = reg();
    let names = |lang: &str| -> Vec<String> {
        reg.get(&LanguageId::new(lang)).unwrap().language_servers.iter().map(|s| s.name.clone()).collect()
    };
    // After the TypeScript fallback (an available server before it would hide
    // it); before the HTML server (hover, rename and symbols take the first).
    assert_eq!(
        names("typescript"),
        [
            "vtsls",
            "typescript-language-server",
            "angular-language-server",
            "oxlint",
            "eslint",
            "biome",
            "tailwindcss-language-server"
        ]
    );
    assert_eq!(
        names("html"),
        ["angular-language-server", "vscode-html-language-server", "eslint", "tailwindcss-language-server"]
    );
    for lang in ["typescript", "html"] {
        let cfg = reg.get(&LanguageId::new(lang)).unwrap();
        let angular = cfg.language_servers.iter().find(|s| s.name == "angular-language-server").unwrap();
        assert!(angular.require_root_marker && !angular.fallback, "{lang}");
        assert_eq!(angular.root_markers, ["angular.json", "node_modules/@angular/core"], "{lang}");
    }
}

#[test]
fn jsp_uses_the_web_project_root_inside_a_git_repository() {
    let reg = reg();
    let jsp = reg.get(&LanguageId::new("jsp")).unwrap();
    let [server] = jsp.language_servers.as_slice() else { panic!("expected one JSP server") };
    assert_eq!(server.command, "openidea-jsp-lsp");
    assert_eq!(server.args, ["--stdio"]);
    assert!(!server.require_root_marker);

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir(root.join(".git")).unwrap();
    for marker in ["pom.xml", "build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts"] {
        let web = root.join(format!("web-{marker}"));
        std::fs::create_dir(&web).unwrap();
        std::fs::write(web.join(marker), "").unwrap();
        let found = crate::marked_root(Some(root), &web.join("view.jsp"), &server.root_markers);
        assert_eq!(found, Some(web), "{marker}");
    }
}

#[test]
fn oxlint_serves_js_files_only_below_its_config() {
    let reg = reg();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("apps/web/src")).unwrap();
    std::fs::write(root.join("apps/web/.oxlintrc.json"), "{}").unwrap();
    for lang in ["javascript", "javascriptreact", "typescript", "typescriptreact", "vue", "svelte", "astro"] {
        let cfg = reg.get(&LanguageId::new(lang)).unwrap();
        let oxlint = cfg.language_servers.iter().find(|s| s.name == "oxlint").unwrap();
        assert_eq!((oxlint.command.as_str(), oxlint.args.as_slice()), ("oxlint", ["--lsp".to_string()].as_slice()));
        assert!(oxlint.require_root_marker && !oxlint.fallback, "{lang}");
        let served = |file: &str| crate::marked_root(Some(root), &root.join(file), &oxlint.root_markers);
        assert_eq!(served("apps/web/src/main.ts"), Some(root.join("apps/web")), "{lang}");
        assert_eq!(served("apps/api/main.ts"), None, "{lang}");
    }
}

#[test]
fn biome_lints_files_below_its_config_or_installation() {
    let reg = reg();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for dir in ["apps/web/src", "apps/admin/node_modules/@biomejs/biome", "apps/api"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    std::fs::write(root.join("apps/web/biome.jsonc"), "{}").unwrap();
    for lang in ["javascript", "javascriptreact", "typescript", "typescriptreact", "json", "jsonc", "css", "graphql"] {
        let cfg = reg.get(&LanguageId::new(lang)).unwrap();
        let biome = cfg.language_servers.iter().find(|s| s.name == "biome").unwrap();
        assert_eq!((biome.command.as_str(), biome.args.as_slice()), ("biome", ["lsp-proxy".to_string()].as_slice()));
        assert!(biome.require_root_marker && !biome.fallback, "{lang}");
        // Reformat Code runs `biome format`: the server's formatting would race the language's own.
        assert_eq!(biome.features, ["code-action", "diagnostics"], "{lang}");
        let served = |file: &str| crate::marked_root(Some(root), &root.join(file), &biome.root_markers);
        assert_eq!(served("apps/web/src/main.ts"), Some(root.join("apps/web")), "{lang}");
        assert_eq!(served("apps/admin/main.ts"), Some(root.join("apps/admin")), "{lang}");
        assert_eq!(served("apps/api/main.ts"), None, "{lang}");
    }
}

#[test]
fn eslint_serves_js_files_only_below_its_config() {
    let reg = reg();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for dir in ["apps/web/src", "apps/admin/src", "apps/api"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    std::fs::write(root.join("apps/web/eslint.config.mjs"), "export default [];").unwrap();
    std::fs::write(root.join("apps/admin/package.json"), r#"{"eslintConfig": {"root": true}}"#).unwrap();
    std::fs::write(root.join("apps/api/package.json"), r#"{"name": "api"}"#).unwrap();
    // HTML too: ESLint with a template parser lints Angular component templates (#10594).
    for lang in ["html", "javascript", "javascriptreact", "typescript", "typescriptreact", "vue", "svelte", "astro"] {
        let cfg = reg.get(&LanguageId::new(lang)).unwrap();
        let eslint = cfg.language_servers.iter().find(|s| s.name == "eslint").unwrap();
        assert_eq!(eslint.command, "vscode-eslint-language-server", "{lang}");
        assert!(eslint.require_root_marker && !eslint.fallback, "{lang}");
        let settings = eslint.settings.as_ref().unwrap();
        assert_eq!(settings.get("validate"), Some(&"on".into()), "{lang}");
        // The server reads `experimental.useFlatConfig` and fails every request without the object.
        assert!(settings.get("experimental").is_some_and(serde_json::Value::is_object), "{lang}");
        let served = |file: &str| crate::marked_root(Some(root), &root.join(file), &eslint.root_markers);
        assert_eq!(served("apps/web/src/main.ts"), Some(root.join("apps/web")), "{lang}");
        assert_eq!(served("apps/admin/src/main.ts"), Some(root.join("apps/admin")), "{lang}");
        assert_eq!(served("apps/api/main.ts"), None, "{lang}: package.json without eslintConfig");
    }
}

#[test]
fn tailwind_serves_web_files_only_in_tailwind_projects() {
    let reg = reg();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for dir in ["v3/src", "v4/src", "plain/src"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    std::fs::write(root.join("v3/tailwind.config.js"), "module.exports = {};").unwrap();
    std::fs::write(root.join("v4/package.json"), r#"{"devDependencies": {"tailwindcss": "^4.1.0"}}"#).unwrap();
    std::fs::write(root.join("plain/package.json"), r#"{"devDependencies": {"vite": "^7.0.0"}}"#).unwrap();
    for lang in
        ["html", "css", "javascript", "javascriptreact", "typescript", "typescriptreact", "vue", "svelte", "astro"]
    {
        let cfg = reg.get(&LanguageId::new(lang)).unwrap();
        // Last: the language's own servers answer hover first.
        let tailwind = cfg.language_servers.last().unwrap();
        assert_eq!(tailwind.name, "tailwindcss-language-server", "{lang}");
        assert_eq!(tailwind.args, ["--stdio"], "{lang}");
        assert!(tailwind.require_root_marker && !tailwind.fallback, "{lang}");
        let served = |file: &str| crate::marked_root(Some(root), &root.join(file), &tailwind.root_markers);
        assert_eq!(served("v3/src/app.css"), Some(root.join("v3")), "{lang}");
        assert_eq!(served("v4/src/app.css"), Some(root.join("v4")), "{lang}");
        assert_eq!(served("plain/src/app.css"), None, "{lang}: package.json without tailwindcss");
    }
}

#[test]
fn sourcekit_lsp_serves_xcode_projects() {
    let reg = reg();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for dir in ["App/App.xcodeproj", "Suite/Suite.xcworkspace", "Bsp/.bsp", "Plain/Sources"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    let cfg = reg.get(&LanguageId::new("swift")).unwrap();
    let sourcekit = cfg.language_servers.iter().find(|s| s.name == "sourcekit-lsp").unwrap();
    let served = |file: &str| crate::marked_root(Some(root), &root.join(file), &sourcekit.root_markers);
    assert_eq!(served("App/Sources/View.swift"), Some(root.join("App")));
    assert_eq!(served("Suite/Sources/View.swift"), Some(root.join("Suite")));
    assert_eq!(served("Bsp/View.swift"), Some(root.join("Bsp")));
    assert_eq!(served("Plain/Sources/View.swift"), None);
}

#[test]
fn stylelint_serves_style_sheets_only_below_its_config() {
    let reg = reg();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for dir in ["apps/web/src", "apps/admin/src", "apps/api"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    std::fs::write(root.join("apps/web/stylelint.config.mjs"), "export default {};").unwrap();
    std::fs::write(root.join("apps/admin/package.json"), r#"{"stylelint": {"extends": []}}"#).unwrap();
    std::fs::write(root.join("apps/api/package.json"), r#"{"name": "api"}"#).unwrap();
    for lang in ["css", "scss", "less"] {
        let cfg = reg.get(&LanguageId::new(lang)).unwrap();
        let stylelint = cfg.language_servers.iter().find(|s| s.name == "stylelint").unwrap();
        assert_eq!(stylelint.command, "stylelint-language-server", "{lang}");
        assert!(stylelint.require_root_marker && !stylelint.fallback, "{lang}");
        assert_eq!(stylelint.features, ["code-action", "diagnostics"], "{lang}");
        // The server lints only the languages in `validate` (CSS alone by default).
        let validate = stylelint.settings.as_ref().unwrap().get("validate").unwrap();
        assert_eq!(validate, &serde_json::json!(["css", "scss", "less"]), "{lang}");
        let served = |file: &str| crate::marked_root(Some(root), &root.join(file), &stylelint.root_markers);
        assert_eq!(served("apps/web/src/app.css"), Some(root.join("apps/web")), "{lang}");
        assert_eq!(served("apps/admin/src/app.css"), Some(root.join("apps/admin")), "{lang}");
        assert_eq!(served("apps/api/app.css"), None, "{lang}: package.json without stylelint");
    }
}

#[test]
fn laravel_lsp_serves_php_files_only_below_artisan() {
    let reg = reg();
    let cfg = reg.get(&LanguageId::new("php")).unwrap();
    let names: Vec<&str> = cfg.language_servers.iter().map(|s| s.name.as_str()).collect();
    // After the fallback: hover, rename and symbols stay with Intelephense.
    assert_eq!(names, ["intelephense", "phpantom", "phpactor", "phoxite", "devsense-php-ls", "laravel-lsp"]);
    // Intelephense itself suggests `$parameter_bag` for a property or promoted parameter.
    let options = serde_json::to_value(&cfg.language_servers[0].initialization_options).unwrap();
    assert_eq!(options["completion"]["propertyCase"], "camel");
    let phpantom = &cfg.language_servers[1];
    assert!(phpantom.fallback && phpantom.args.is_empty());
    assert_eq!(phpantom.command, "phpantom_lsp");
    // Phoxite answers the Laravel strings itself.
    let phoxite = cfg.language_servers.iter().find(|s| s.name == "phoxite").unwrap();
    assert!(phoxite.fallback && phoxite.replaces == ["laravel-lsp"]);
    // DEVSENSE runs without Node or PHP of its own (the npm launcher needs Node) and
    // answers the Laravel strings itself. https://docs.devsense.com/other/lsp/docs/
    let devsense = cfg.language_servers.iter().find(|s| s.name == "devsense-php-ls").unwrap();
    assert!(devsense.fallback && devsense.replaces == ["laravel-lsp"]);
    assert_eq!(devsense.command.as_str(), "devsense-php-ls");
    assert_eq!(devsense.install_hint.as_deref(), Some("npm i -g devsense-php-ls"));
    let lsp = cfg.language_servers.iter().find(|s| s.name == "laravel-lsp").unwrap();
    assert_eq!(lsp.command.as_str(), "laravel-lsp");
    // Its `lsp` command takes no options and speaks over stdio; `--stdio` stops it at startup.
    assert!(lsp.args.is_empty(), "{:?}", lsp.args);
    assert!(lsp.require_root_marker && !lsp.fallback);
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for dir in ["shop", "lib"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    std::fs::write(root.join("shop/artisan"), "").unwrap();
    let served = |file: &str| crate::marked_root(Some(root), &root.join(file), &lsp.root_markers);
    assert_eq!(served("shop/app/Models/Order.php"), Some(root.join("shop")));
    assert_eq!(served("lib/src/Parser.php"), None);
}

#[test]
fn a_blade_view_is_served_by_the_php_servers_which_know_it_as_php() {
    let reg = reg();
    let (php, blade) = (LanguageId::new("php"), LanguageId::new("blade"));
    let detect = |path: &str| reg.detect(Path::new(path), None);
    assert_eq!(detect("resources/views/orders/show.blade.php"), blade);
    assert_eq!(detect("resources/views/orders/SHOW.BLADE.PHP"), blade);
    assert_eq!(detect("app/Models/Blade.php"), php);
    // The same servers, defined the same way, so each runs once for both languages.
    let strip = |language: &LanguageId| -> Vec<crate::LanguageServerConfig> {
        let mut servers = reg.get(language).unwrap().language_servers;
        for server in &mut servers {
            server.language_id = None;
            server.install_hint = None;
        }
        servers
    };
    assert_eq!(strip(&blade), strip(&php));
    for server in reg.get(&blade).unwrap().language_servers {
        // Phoxite has Blade support of its own; the others read the view as PHP.
        let told = if server.name == "phoxite" { "blade" } else { "php" };
        assert_eq!(reg.server_language_id(&blade, &server.name), told, "{}", server.name);
        assert_eq!(reg.server_language_id(&php, &server.name), "php", "{}", server.name);
    }
    assert_eq!(reg.server_language_id(&blade, "a-server-of-the-user"), "blade");
}

#[test]
fn phoxite_reads_templates_env_and_translation_files_where_it_serves_php() {
    let reg = reg();
    let php = reg.get(&LanguageId::new("php")).unwrap();
    let of_php = php.language_servers.iter().find(|s| s.name == "phoxite").unwrap();
    for (language, files) in [("twig", &[][..]), ("dotenv", &[][..]), ("json", &["**/lang/**/*.json"][..])] {
        let cfg = reg.get(&LanguageId::new(language)).unwrap();
        let phoxite = cfg.language_servers.iter().find(|s| s.name == "phoxite").unwrap();
        assert_eq!(phoxite.joins.as_deref(), Some("php"), "{language}");
        assert_eq!(phoxite.files, files, "{language}");
        // The same program and roots as PHP's, so one process serves them all.
        assert_eq!(
            (&phoxite.command, &phoxite.args, &phoxite.root_markers),
            (&of_php.command, &of_php.args, &of_php.root_markers),
            "{language}"
        );
        assert_eq!(reg.server_language_id(&cfg.id, "phoxite"), language);
    }
    // No other language starts a PHP server.
    for lang in reg.all() {
        for server in lang.language_servers.iter().filter(|s| s.joins.as_deref() == Some("php")) {
            assert_eq!(server.name, "phoxite", "{}", lang.id);
        }
    }
    assert!(php.language_servers.iter().all(|s| s.joins.is_none() && s.files.is_empty()));
}

#[test]
fn java_analyzer_reads_spring_configuration_where_it_serves_java() {
    let reg = reg();
    let server = |language: &str| {
        let cfg = reg.get(&LanguageId::new(language)).unwrap();
        cfg.language_servers.into_iter().find(|s| s.name == "java-analyzer").unwrap()
    };
    let (of_yaml, of_java) = (server("yaml"), server("java"));
    assert_eq!(of_yaml.joins.as_deref(), Some("java"));
    // The same program and roots as Java's, so one process serves both.
    assert_eq!(
        (&of_yaml.command, &of_yaml.args, &of_yaml.root_markers),
        (&of_java.command, &of_java.args, &of_java.root_markers)
    );
}

#[test]
fn pylsp_adds_only_rope_refactorings_to_python() {
    let reg = reg();
    let cfg = reg.get(&LanguageId::new("python")).unwrap();
    let pylsp = cfg.language_servers.iter().find(|s| s.name == "pylsp").unwrap();
    assert!(!pylsp.fallback && !pylsp.require_root_marker);
    assert_eq!(pylsp.features, ["code-action"]);
    assert_eq!(pylsp.code_action_kinds, ["refactor"]);
    let plugins = pylsp.initialization_options.as_ref().unwrap()["pylsp"]["plugins"].as_table().unwrap();
    assert_eq!(plugins["jedi_completion"]["enabled"].as_bool(), Some(false));
    assert!(plugins.values().all(|p| p["enabled"].as_bool() == Some(false)));
}

#[test]
fn ruff_serves_python_files_only_below_its_config() {
    let reg = reg();
    let cfg = reg.get(&LanguageId::new("python")).unwrap();
    let names: Vec<&str> = cfg.language_servers.iter().map(|s| s.name.as_str()).collect();
    // After the fallbacks: hover, rename and symbols stay with the type checker.
    assert_eq!(names, ["basedpyright", "pyright", "ty", "pyrefly", "ruff", "pylsp"]);
    let ruff = cfg.language_servers.iter().find(|s| s.name == "ruff").unwrap();
    assert_eq!((ruff.command.as_str(), ruff.args.as_slice()), ("ruff", ["server".to_string()].as_slice()));
    assert!(ruff.require_root_marker && !ruff.fallback);
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for dir in ["lint", "dot", "pyproject", "plain"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    std::fs::write(root.join("lint/ruff.toml"), "").unwrap();
    std::fs::write(root.join("dot/.ruff.toml"), "").unwrap();
    std::fs::write(root.join("pyproject/pyproject.toml"), "[tool.ruff]\nline-length = 100\n").unwrap();
    std::fs::write(root.join("plain/pyproject.toml"), "[project]\nname = \"plain\"\n").unwrap();
    let served = |file: &str| crate::marked_root(Some(root), &root.join(file), &ruff.root_markers);
    for dir in ["lint", "dot", "pyproject"] {
        assert_eq!(served(&format!("{dir}/pkg/main.py")), Some(root.join(dir)), "{dir}");
    }
    assert_eq!(served("plain/main.py"), None);
}

#[test]
fn angular_projects_use_framework_modes() {
    let reg = reg();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mode = |lang: &str, file: &str| reg.framework_ui_mode(&LanguageId::new(lang), &root.join(file), Some(root));
    std::fs::create_dir_all(root.join("apps/web/node_modules/@angular/core")).unwrap();
    std::fs::create_dir_all(root.join("apps/admin")).unwrap();
    std::fs::write(root.join("apps/admin/angular.json"), "{}").unwrap();
    assert_eq!(mode("html", "apps/web/src/app/app.html").as_deref(), Some("Angular Template"));
    assert_eq!(mode("html", "apps/admin/src/index.html").as_deref(), Some("Angular Template"));
    assert_eq!(mode("html", "docs/index.html"), None);
    for file in ["apps/web/src/app/app.ts", "apps/admin/src/app.mts", "apps/admin/src/app.cts"] {
        assert_eq!(mode("typescript", file).as_deref(), Some("Angular TypeScript"), "{file}");
    }
    assert_eq!(mode("typescript", "docs/example.ts"), None);
    assert_eq!(mode("javascript", "apps/web/src/app/app.js"), None);
    assert_eq!(mode("typescriptreact", "apps/web/src/app/app.tsx"), None);
    assert!(reg.is_framework_marker(&root.join("apps/admin/angular.json")));
    assert!(!reg.is_framework_marker(&root.join("apps/admin/package.json")));
}

#[test]
fn spring_template_folders_make_html_thymeleaf() {
    let reg = reg();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mode = |file: &str| reg.framework_ui_mode(&LanguageId::new("html"), &root.join(file), Some(root));
    std::fs::create_dir_all(root.join("web/src/main/resources/templates/fragments")).unwrap();
    std::fs::create_dir_all(root.join("docs")).unwrap();
    for file in ["web/src/main/resources/templates/index.html", "web/src/main/resources/templates/fragments/nav.html"] {
        assert_eq!(mode(file).as_deref(), Some("Thymeleaf"), "{file}");
    }
    assert_eq!(mode("docs/index.html"), None);
    assert!(reg.is_framework_marker(&root.join("web/src/main/resources/templates")));
}

#[test]
fn django_projects_make_html_in_templates_folders_templates() {
    let reg = reg();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let detect = |file: &str| reg.detect(&root.join(file), None).as_str().to_owned();
    std::fs::create_dir_all(root.join("src/orders/templates/orders/email")).unwrap();
    std::fs::create_dir_all(root.join("site/templates")).unwrap();
    std::fs::write(root.join("src/manage.py"), "").unwrap();
    assert_eq!(detect("src/orders/templates/orders/detail.html"), "django-html");
    assert_eq!(detect("src/orders/templates/orders/email/body.TXT"), "django-html");
    assert_eq!(detect("src/templates/base.html"), "django-html");
    assert_eq!(detect("src/orders/templates/orders/data.json"), "json");
    assert_eq!(detect("src/orders/static/orders/page.html"), "html");
    // No `manage.py` above this `templates` folder.
    assert_eq!(detect("site/templates/index.html"), "html");
    assert_eq!(detect("page.djhtml"), "django-html");
    assert!(reg.is_framework_marker(&root.join("src/manage.py")));
}

#[test]
fn html_in_templates_of_a_jinja_project_is_jinja_html() {
    let registry = reg();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let detect = |rel: &str| registry.detect(&root.join(rel), None).as_str().to_owned();
    for dir in ["web/app/templates/auth", "web/static", "other/templates", "site/templates"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    assert_eq!(detect("web/app/templates/index.html"), "html");
    std::fs::write(root.join("web/pyproject.toml"), "[project]\ndependencies = [\"flask>=3\"]\n").unwrap();
    assert!(registry.is_framework_marker(&root.join("web/pyproject.toml")));
    assert_eq!(detect("web/app/templates/index.html"), "jinja-html");
    assert_eq!(detect("web/app/templates/auth/login.HTML"), "jinja-html");
    // Only HTML under `templates`, only below the project that declares the package.
    assert_eq!(detect("web/static/index.html"), "html");
    assert_eq!(detect("web/app/templates/mail.txt"), "plaintext");
    assert_eq!(detect("other/templates/index.html"), "html");
    assert!(registry.is_content_marker(&root.join("web/pyproject.toml")));
    assert!(!registry.is_content_marker(&root.join("web/manage.py")));
    // `.htm` is left alone, as by Django's rule.
    assert_eq!(detect("web/app/templates/old.htm"), "html");
    // A Django project, with or without manage.py above, keeps its templates.
    std::fs::write(root.join("site/requirements.txt"), "django\njinja2\n").unwrap();
    assert_eq!(detect("site/templates/index.html"), "html");
    std::fs::write(root.join("site/manage.py"), "").unwrap();
    assert_eq!(detect("site/templates/index.html"), "django-html");
    assert_eq!(detect("site/templates/old.htm"), "html");
}

#[test]
fn jinja_rule_stops_at_the_nearest_project() {
    let registry = reg();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let detect = |rel: &str| registry.detect(&root.join(rel), None).as_str().to_owned();
    for dir in ["web/src/templates", "lib/templates", "repo/.git", "repo/templates", "api/templates"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    std::fs::write(root.join("requirements.txt"), "fastapi\n").unwrap();
    assert_eq!(detect("api/templates/a.html"), "jinja-html");
    // An Angular or other JavaScript package, and another repository, are not the Python project.
    std::fs::write(root.join("web/package.json"), "{}").unwrap();
    assert_eq!(detect("web/src/templates/x.component.html"), "html");
    assert_eq!(detect("repo/templates/a.html"), "html");
    // A nearer Django declaration (a reusable app) wins over the root's.
    std::fs::write(root.join("lib/pyproject.toml"), "[project]\ndependencies = [\"django\", \"jinja2\"]\n").unwrap();
    assert_eq!(detect("lib/templates/a.html"), "html");
    // The user's association of the extension wins.
    let mut types = FileTypes::default();
    types.associations.insert("django-html".into(), assoc(&["*.html"], &[], &[]));
    registry.set_file_types(types);
    assert_eq!(detect("api/templates/a.html"), "django-html");
}

#[test]
fn jinja_templates_are_html_only_by_inner_extension() {
    let reg = reg();
    let detect = |file: &str| reg.detect(Path::new(file), None).as_str().to_owned();
    assert_eq!(detect("templates/base.jinja"), "jinja");
    assert_eq!(detect("roles/web/templates/nginx.conf.J2"), "jinja");
    assert_eq!(detect("templates/values.yaml.j2"), "jinja");
    assert_eq!(detect("templates/page.html.jinja2"), "jinja-html");
    assert_eq!(detect("templates/page.HTML.j2"), "jinja-html");
    assert_eq!(detect("templates/mail.htm.jinja"), "jinja-html");
    // The HTML and Tailwind servers only serve the HTML ones.
    let servers = |id: &str| reg.get(&LanguageId::new(id)).unwrap().language_servers.len();
    assert_eq!((servers("jinja"), servers("jinja-html")), (0, 2));
}

#[test]
fn helm_charts_make_yaml_and_notes_in_templates_folders_helm_templates() {
    let reg = reg();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let detect = |file: &str| reg.detect(&root.join(file), None).as_str().to_owned();
    std::fs::create_dir_all(root.join("charts/podinfo/templates/tests")).unwrap();
    std::fs::create_dir_all(root.join("k8s/templates")).unwrap();
    std::fs::write(root.join("charts/podinfo/Chart.yaml"), "apiVersion: v2\nname: podinfo\n").unwrap();
    std::fs::write(root.join("manage.py"), "").unwrap();
    for file in [
        "deployment.yaml",
        "tests/connection.yml",
        "_helpers.tpl",
        "NOTES.txt",
        "dashboard.json",
        "config.yaml.gotmpl",
        "config.yaml.go.tmpl",
        "tests/templates/check.YAML",
    ] {
        let path = format!("charts/podinfo/templates/{file}");
        assert_eq!(detect(&path), "helm-template", "{path}");
    }
    for (path, language) in [
        ("charts/podinfo/Chart.yaml", "yaml"),
        ("charts/podinfo/values.yaml", "yaml"),
        ("charts/podinfo/docs/templates/deployment.yaml", "yaml"),
        ("charts/podinfo/docs/templates/_helpers.tpl", "plaintext"),
        ("charts/podinfo/docs/templates/sample.tmpl", "gotmpl"),
        ("charts/podinfo/docs/templates/notes.txt", "django-html"),
        ("k8s/templates/deployment.yaml", "yaml"),
        ("site/index.tpl", "plaintext"),
    ] {
        assert_eq!(detect(path), language, "{path}");
    }
    assert!(reg.is_framework_marker(&root.join("charts/podinfo/Chart.yaml")));
    assert!(reg.is_framework_marker(&root.join("charts/podinfo/Chart.yml")));
}

#[test]
fn standalone_go_templates_are_detected_by_extension() {
    let reg = reg();
    for (path, language) in [
        ("common.gotmpl", "gotmpl"),
        ("email.tmpl", "gotmpl"),
        ("config.go.tmpl", "gotmpl"),
        ("config.GO.TMPL", "gotmpl"),
        ("docker-stack.yaml.tmpl", "gotmpl"),
        ("templates/base.gohtml", "gohtml"),
        ("templates/BASE.GOHTML", "gohtml"),
        ("page.html.gotmpl", "gohtml"),
        ("page.htm.gotmpl", "gohtml"),
        ("page.html.tmpl", "html"),
        ("docker-stack.yaml", "yaml"),
        ("main.go", "go"),
    ] {
        assert_eq!(reg.detect(Path::new(path), None).as_str(), language, "{path}");
    }
    // gopls takes both for Go templates, by the id it knows.
    for language in ["gotmpl", "gohtml"] {
        assert_eq!(reg.server_language_id(&LanguageId::new(language), "gopls"), "gotmpl");
    }
}

#[test]
fn the_django_fixture_has_templates_and_a_page() {
    let reg = reg();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/django-app");
    let detect = |file: &str| reg.detect(&fixture.join(file), None).as_str().to_owned();
    assert_eq!(detect("shop/templates/shop/product_list.html"), "django-html");
    assert_eq!(detect("shop/templates/shop/email/order.txt"), "django-html");
    assert_eq!(detect("pages/promo.html"), "html");
    // No `[debugger]` of its own: `find_config` would take it for debugpy instead of Python's.
    assert!(reg.get(&LanguageId::new("django-html")).unwrap().debugger.is_none());
}

/// #4061: the project root is canonical; a template reached under another
/// spelling of it is still the project's.
#[test]
fn templates_spelt_differently_from_the_project_use_framework_modes() {
    let reg = reg();
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap().join("Develop/shop");
    std::fs::create_dir_all(root.join("node_modules/@angular/core")).unwrap();
    let template = root.join("apps/myapp/src/app/example.component.html");
    std::fs::create_dir_all(template.parent().unwrap()).unwrap();
    std::fs::write(&template, "<button (click)=\"onConfirm()\">Confirm</button>\n").unwrap();
    let mode = |path: &Path| reg.framework_ui_mode(&LanguageId::new("html"), path, Some(&root));
    let links = tempfile::tempdir().unwrap();
    let mut spellings = Vec::new();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&root, links.path().join("shop")).unwrap();
        spellings.push(links.path().join("shop").join(template.strip_prefix(&root).unwrap()));
    }
    // Only on a case-insensitive disk (macOS, Windows): `develop` for `Develop`.
    let lower = PathBuf::from(template.to_string_lossy().replace("Develop", "develop"));
    if lower.exists() {
        spellings.push(lower);
    }
    for path in &spellings {
        assert_eq!(mode(path).as_deref(), Some("Angular Template"), "{}", path.display());
    }
    // Still nothing for files that are elsewhere under every spelling.
    std::fs::create_dir_all(links.path().join("other")).unwrap();
    assert_eq!(mode(&links.path().join("other/index.html")), None);
}

#[test]
fn markers_outside_the_project_do_not_make_angular_templates() {
    let reg = reg();
    let tmp = tempfile::tempdir().unwrap();
    // A stray `~/node_modules/@angular/core` above an unrelated project.
    std::fs::create_dir_all(tmp.path().join("node_modules/@angular/core")).unwrap();
    let project = tmp.path().join("work/site");
    let page = project.join("index.html");
    assert_eq!(reg.framework_ui_mode(&LanguageId::new("html"), &page, Some(&project)), None);
    // Loose files (LightEdit) have no project to stop at.
    let loose = reg.framework_ui_mode(&LanguageId::new("html"), &page, None);
    assert_eq!(loose.as_deref(), Some("Angular Template"));
}

#[test]
fn every_builtin_file_is_registered_and_parses() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../languages");
    let on_disk: HashSet<String> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.strip_suffix(".toml").map(str::to_owned))
        .collect();
    let registered: HashSet<String> = BUILTIN.iter().map(|(n, _)| (*n).to_owned()).collect();
    assert_eq!(on_disk, registered, "languages/*.toml and BUILTIN differ");
    for (name, src) in BUILTIN {
        let cfg = parse(src).unwrap_or_else(|e| panic!("languages/{name}.toml: {e}"));
        assert!(!cfg.name.is_empty(), "{name}: empty name");
        if let Some(re) = &cfg.first_line {
            regex_lite::Regex::new(re).unwrap_or_else(|e| panic!("{name}: bad first-line: {e}"));
        }
        for ls in &cfg.language_servers {
            assert!(!ls.command.is_empty() && ls.install_hint.is_some(), "{name}: {} incomplete", ls.name);
            if let Some(addr) = &ls.connect {
                assert!(addr.parse::<std::net::SocketAddr>().is_ok(), "{name}: bad connect address {addr}");
            }
        }
        if let Some(d) = &cfg.debugger {
            assert!(matches!(d.transport.as_str(), "stdio" | "tcp"), "{name}: bad transport");
            assert!(d.install_hint.is_some(), "{name}: debugger without install hint");
            if let Some(addr) = &d.connect {
                assert_eq!(d.transport, "tcp", "{name}: `connect` needs the tcp transport");
                assert!(addr.parse::<std::net::SocketAddr>().is_ok(), "{name}: bad connect address {addr}");
            }
        }
        if let Some(t) = &cfg.scratch_template {
            assert_eq!(t.matches("$END$").count(), 1, "{name}: scratch-template needs one $END$");
            assert!(!cfg.extensions.is_empty(), "{name}: scratch-template without an extension");
        }
        for ext in &cfg.extensions {
            assert_eq!(ext, &ext.to_ascii_lowercase(), "{name}: extensions must be lower case");
            assert!(!ext.starts_with('.'), "{name}: extension {ext} must not start with a dot");
        }
    }
}

#[test]
fn ids_are_unique() {
    let mut seen = HashSet::new();
    for (name, src) in BUILTIN {
        let cfg = parse(src).unwrap();
        assert!(seen.insert(cfg.id.0.clone()), "duplicate id {} ({name})", cfg.id);
    }
}

#[test]
fn extensions_and_filenames_do_not_collide() {
    let mut exts: HashMap<String, String> = HashMap::new();
    let mut names: HashMap<String, String> = HashMap::new();
    for (_, src) in BUILTIN {
        let cfg = parse(src).unwrap();
        for ext in &cfg.extensions {
            if let Some(other) = exts.insert(ext.clone(), cfg.id.0.clone()) {
                panic!("extension .{ext} claimed by {other} and {}", cfg.id);
            }
        }
        for n in &cfg.filenames {
            if let Some(other) = names.insert(n.clone(), cfg.id.0.clone()) {
                panic!("file name {n} claimed by {other} and {}", cfg.id);
            }
        }
    }
}

#[test]
fn ui_modes_exist_in_codemirror_language_data() {
    for (name, src) in BUILTIN {
        let cfg = parse(src).unwrap();
        let framework_modes = cfg.framework_ui_modes.iter().map(|f| &f.ui_mode);
        for mode in cfg.ui_mode.iter().chain(framework_modes) {
            assert!(UI_MODES.contains(&mode.as_str()), "{name}: ui-mode {mode:?} is not a language-data name");
        }
    }
}

#[test]
fn tree_sitter_names_are_bundled() {
    let grammars: HashSet<&str> = crate::Syntax::grammar_names().collect();
    for (name, src) in BUILTIN {
        let cfg = parse(src).unwrap();
        if let Some(ts) = &cfg.tree_sitter {
            assert!(grammars.contains(ts.as_str()), "{name}: tree-sitter grammar {ts:?} is not bundled");
        }
    }
}

#[test]
fn detects_the_catalogue() {
    let reg = reg();
    let cases = [
        ("lib.rs", "rust"),
        ("index.d.ts", "typescript"),
        ("App.tsx", "typescriptreact"),
        ("Index.ets", "arkts"),
        ("a.mjs", "javascript"),
        ("Button.jsx", "javascriptreact"),
        ("stub.pyi", "python"),
        ("main.go", "go"),
        ("go.mod", "go.mod"),
        ("go.sum", "go.sum"),
        ("go.work.sum", "go.sum"),
        ("Main.java", "java"),
        ("Main.kt", "kotlin"),
        ("build.gradle.kts", "kotlin"),
        ("build.gradle", "groovy"),
        ("Jenkinsfile", "groovy"),
        ("App.scala", "scala"),
        ("build.sbt", "scala"),
        ("x.c", "c"),
        ("x.h", "c"),
        ("x.hpp", "cpp"),
        ("x.cc", "cpp"),
        ("kernel.cu", "cpp"),
        ("t/basic.t", "perl"),
        ("kernel.cuh", "cpp"),
        ("blink.ino", "arduino"),
        ("P.cs", "csharp"),
        ("Views/Home/Index.cshtml", "razor"),
        ("Components/Pages/Counter.razor", "razor"),
        ("V.swift", "swift"),
        ("AppDelegate.m", "objective-c"),
        ("App.entitlements", "xml"),
        ("PrivacyInfo.xcprivacy", "xml"),
        ("Localizable.xcstrings", "json"),
        ("Debug.xcconfig", "xcconfig"),
        ("en.lproj/Localizable.strings", "strings"),
        ("a.rb", "ruby"),
        ("Gemfile", "ruby"),
        ("show.html.erb", "erb"),
        ("index.ejs", "ejs"),
        ("Model.tt", "t4"),
        ("Shared.ttinclude", "t4"),
        ("index.ftl", "freemarker"),
        ("page.ftlh", "freemarker"),
        ("index.php", "php"),
        ("resources/views/welcome.blade.php", "blade"),
        ("templates/base.html.twig", "twig"),
        ("init.lua", "lua"),
        ("main.dart", "dart"),
        ("build.zig", "zig"),
        ("main.odin", "odin"),
        ("main.gleam", "gleam"),
        ("config.fish", "fish"),
        ("Application.cfc", "cfml"),
        ("index.cfm", "cfml"),
        ("tasks.cfs", "cfscript"),
        ("mix.exs", "elixir"),
        ("Main.hs", "haskell"),
        ("a.ml", "ocaml"),
        ("a.mli", "ocaml.interface"),
        ("Program.fs", "fsharp"),
        ("build.fsx", "fsharp"),
        ("Library.fsi", "fsharp.signature"),
        ("analysis.R", "r"),
        ("a.jl", "julia"),
        ("deploy.sh", "shellscript"),
        (".zshrc", "shellscript"),
        ("Build.ps1", "powershell"),
        ("build.bat", "bat"),
        ("run.cmd", "bat"),
        ("schema.sql", "sql"),
        ("api.http", "http"),
        ("api.rest", "http"),
        ("index.html", "html"),
        ("a.css", "css"),
        ("a.scss", "scss"),
        ("a.less", "less"),
        ("App.vue", "vue"),
        ("App.svelte", "svelte"),
        ("index.jsp", "jsp"),
        ("WEB-INF/tags/card.tag", "jsp"),
        ("index.astro", "astro"),
        ("package.json", "json"),
        ("tsconfig.json", "jsonc"),
        ("tsconfig.app.json", "jsonc"),
        ("Assets/Core/Game.asmdef", "jsonc"),
        ("Assets/Ref.asmref", "jsonc"),
        ("ci.yml", "yaml"),
        ("Cargo.toml", "toml"),
        ("Cargo.lock", "toml"),
        ("pom.xml", "xml"),
        ("Views/MainWindow.axaml", "axaml"),
        ("MainWindow.xaml", "xml"),
        ("README.md", "markdown"),
        ("Intro.mdx", "mdx"),
        ("Dockerfile", "dockerfile"),
        ("Dockerfile.dev", "dockerfile"),
        ("Makefile", "makefile"),
        ("rules.mk", "makefile"),
        ("justfile", "just"),
        (".justfile", "just"),
        ("ci/release.just", "just"),
        ("CMakeLists.txt", "cmake"),
        ("api.proto", "proto"),
        ("schema.graphql", "graphql"),
        ("checkout.feature", "gherkin"),
        ("schema.prisma", "prisma"),
        ("page.templ", "templ"),
        ("main.tf", "terraform"),
        ("prod.tfvars", "terraform-vars"),
        ("network.tfcomponent.hcl", "terraform-stack"),
        ("prod.tfdeploy.hcl", "terraform-deploy"),
        ("tests/web.tftest.hcl", "terraform-test"),
        ("tests/aws.tfmock.hcl", "terraform-mock"),
        ("find.tfquery.hcl", "terraform-search"),
        ("job.nomad", "hcl"),
        ("terragrunt.hcl", "hcl"),
        ("tfcomponent.hcl", "hcl"),
        ("flake.nix", "nix"),
        ("setup.cfg", "ini"),
        ("app.conf", "ini"),
        ("src/main/resources/application.conf", "hocon"),
        ("application.prod.conf", "hocon"),
        ("application-test.conf", "hocon"),
        ("reference.conf", "hocon"),
        ("base.hocon", "hocon"),
        ("deploy/library.service", "systemd"),
        ("library.timer", "systemd"),
        ("library.service.d/local.conf", "systemd"),
        ("library.desktop", "ini"),
        ("deploy/nginx.conf", "nginx"),
        ("nginx.dev.conf", "nginx"),
        ("nginx/conf.d/default.conf", "nginx"),
        ("app.properties", "properties"),
        (".env", "dotenv"),
        (".env.local", "dotenv"),
        (".gitignore", "ignore"),
        (".worktreeinclude", "ignore"),
        ("Dockerfile.dockerignore", "ignore"),
        ("Dockerfile.dev.dockerignore", "ignore"),
        ("api.Dockerfile.dockerignore", "ignore"),
        ("Containerfile.dockerignore", "ignore"),
        ("Dockerfile.containerignore", "ignore"),
        ("Containerfile.dev.containerignore", "ignore"),
        ("Dockerfile.ignore", "dockerfile"),
        (".gitattributes", "gitattributes"),
        (".github/CODEOWNERS", "codeowners"),
        ("server.log", "log"),
        ("player.gd", "gdscript"),
        ("main.tscn", "godot-resource"),
        ("theme.tres", "godot-resource"),
        ("project.godot", "godot-resource"),
        ("icon.svg.import", "godot-resource"),
        ("export_presets.cfg", "godot-resource"),
        ("water.gdshader", "gdshader"),
        ("Unlit.shader", "shaderlab"),
        ("Lighting.hlsl", "hlsl"),
        ("UnityCG.cginc", "hlsl"),
        ("Blur.compute", "hlsl"),
        ("Assets/Scenes/Main.unity", "unity-yaml"),
        ("Assets/Data/Hero.asset", "unity-yaml"),
        ("Assets/Prefabs/Player.prefab", "unity-yaml"),
        ("Assets/UI/Theme.mat", "unity-yaml"),
        ("Assets/Anim/Idle.anim", "unity-yaml"),
        ("Assets/Anim/Idle.controller", "unity-yaml"),
        ("Assets/Anim/Idle.overrideController", "unity-yaml"),
        ("app-window.slint", "slint"),
        ("notes.txt", "plaintext"),
    ];
    for (path, id) in cases {
        assert_eq!(detect(&reg, path), id, "{path}");
    }
}

#[test]
fn avalonia_xaml_is_xml_with_its_own_server() {
    let reg = reg();
    let axaml = reg.get(&LanguageId::new("axaml")).unwrap();
    assert_eq!(axaml.tree_sitter.as_deref(), Some("xml"));
    assert_eq!(axaml.ui_mode.as_deref(), Some("XML"));
    let servers: Vec<_> = axaml.language_servers.iter().map(|s| (s.name.as_str(), s.fallback)).collect();
    assert_eq!(servers, [("axsg-lsp", false), ("lemminx", true)]);
}

#[test]
fn gdscript_definition() {
    let reg = reg();
    let gd = reg.get(&LanguageId::new("gdscript")).unwrap();
    assert_eq!(gd.line_comment.as_deref(), Some("#"));
    let indent = gd.indent.unwrap();
    assert!(!indent.insert_spaces, "Godot indents with tabs");
    assert_eq!(gd.tree_sitter.as_deref(), Some("gdscript"));
    let ls = &gd.language_servers[0];
    assert_eq!((ls.name.as_str(), ls.command.as_str()), ("godot", "godot"));
    assert_eq!(ls.connect.as_deref(), Some("127.0.0.1:6005"));
    assert_eq!(ls.root_markers, ["project.godot"]);
    assert!(ls.args.iter().any(|a| a == "${port}") && ls.args.iter().any(|a| a == "${root}"));
    let dbg = gd.debugger.as_ref().unwrap();
    assert_eq!((dbg.adapter.as_str(), dbg.transport.as_str()), ("godot", "tcp"));
    assert_eq!(dbg.connect.as_deref(), Some("127.0.0.1:6006"));
    assert!(dbg.args.iter().any(|a| a == "--dap-port"));
    let res = reg.get(&LanguageId::new("godot-resource")).unwrap();
    assert_eq!(res.line_comment.as_deref(), Some(";"));
}

#[test]
fn powershell_starts_from_bundle_or_module_directory() {
    let reg = reg();
    let server = &reg.get(&LanguageId::new("powershell")).unwrap().language_servers[0];
    assert_eq!(server.requires_env, ["PSES_BUNDLE_PATH"]);
    let (script, flags) = server.args.split_last().unwrap();
    assert_eq!(flags, ["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"]);
    // Keep the script a single argument without embedded Windows command-line quotes.
    assert!(!script.contains('"'));

    let tmp = tempfile::tempdir().unwrap();
    // PowerShell answers with the long name of a folder that Windows' TEMP names in its short form.
    let bundle = dunce::canonicalize(tmp.path()).unwrap().join("PSES [test] & tools");
    let module = bundle.join("PowerShellEditorServices");
    std::fs::create_dir_all(&module).unwrap();
    std::fs::write(
        module.join("Start-EditorServices.ps1"),
        "param($BundledModulesPath, [switch]$Stdio)\nif ($Stdio) { $BundledModulesPath }",
    )
    .unwrap();
    for path in [&bundle, &module] {
        let result =
            std::process::Command::new(&server.command).args(&server.args).env("PSES_BUNDLE_PATH", path).output();
        let output = match result {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return, // PowerShell is optional.
            other => other.unwrap(),
        };
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), bundle.to_str().unwrap());
    }
}

#[test]
fn go_enables_semantic_tokens_when_the_server_initializes() {
    let reg = reg();
    let go = reg.get(&LanguageId::new("go")).unwrap();
    assert_eq!(
        go.language_servers[0]
            .initialization_options
            .as_ref()
            .and_then(|options| options.get("semanticTokens"))
            .and_then(toml::Value::as_bool),
        Some(true)
    );
}

#[test]
fn indented_sass_has_its_own_server() {
    let reg = reg();
    let names = |lang: &str| -> Vec<String> {
        reg.get(&LanguageId::new(lang)).unwrap().language_servers.iter().map(|s| s.name.clone()).collect()
    };
    assert_eq!(names("sass"), ["some-sass-language-server"]);
    let sass = &reg.get(&LanguageId::new("sass")).unwrap().language_servers[0];
    assert_eq!(sass.settings.as_ref().and_then(|s| s.get("somesass")), Some(&serde_json::json!({})));
    for lang in ["scss", "css", "less"] {
        let names = names(lang);
        assert_eq!(names[0], "vscode-css-language-server", "{lang}");
        assert!(!names.iter().any(|n| n == "some-sass-language-server"), "{lang}");
    }
}

#[test]
fn astro_server_leaves_typescript_sdk_resolution_to_the_launcher() {
    let reg = reg();
    let ls = &reg.get(&LanguageId::new("astro")).unwrap().language_servers[0];
    let tsdk = ls.initialization_options.as_ref().and_then(|o| o.get("typescript")?.get("tsdk")?.as_str());
    assert_eq!(tsdk, None);
}

#[test]
fn detects_shebangs() {
    let reg = reg();
    let cases = [
        ("#!/bin/bash", "shellscript"),
        ("#!/usr/bin/env zsh", "shellscript"),
        ("#!/bin/sh -e", "shellscript"),
        ("#!/usr/bin/env fish", "fish"),
        ("#!/usr/bin/env node", "javascript"),
        ("#!/usr/bin/env ruby", "ruby"),
        ("#!/usr/bin/perl -w", "perl"),
        ("<?php", "php"),
        ("<?xml version=\"1.0\"?>", "xml"),
        ("<!DOCTYPE html>", "html"),
    ];
    for (line, id) in cases {
        assert_eq!(reg.detect(Path::new("noext"), Some(line)).as_str(), id, "{line}");
    }
}

#[test]
fn wildcard_matching() {
    assert!(wildcard_match("Dockerfile.*", "Dockerfile.dev"));
    assert!(!wildcard_match("Dockerfile.*", "Dockerfile"));
    assert!(wildcard_match("tsconfig.*.json", "tsconfig.base.json"));
    assert!(!wildcard_match("tsconfig.*.json", "tsconfig.json"));
    assert!(wildcard_match("*.Dockerfile", "web.Dockerfile"));
    assert!(wildcard_match("a*b*c", "aXbYc"));
    assert!(!wildcard_match("a*b*c", "aXcYb"));
    assert!(wildcard_match("file?.txt", "file1.txt"));
    assert!(!wildcard_match("file?.txt", "file.txt"));
    assert!(wildcard_match("*", ""));
    assert!(wildcard_match("a**", "abc"));
    assert!(wildcard_match("file?.txt", "fileé.txt"));
    assert!(!wildcard_match("file??.txt", "fileé.txt"));
    assert!(wildcard_match("é.*", "é.dev"));
    assert!(!wildcard_match("é.*", "e.dev"));
    assert!(!wildcard_match("a??c", "aéc"));
    assert!(wildcard_match("a?c", "aéc"));
}

fn assoc(patterns: &[&str], removed: &[&str], hashbangs: &[&str]) -> FileTypeAssociation {
    let v = |xs: &[&str]| xs.iter().map(|s| (*s).to_owned()).collect();
    FileTypeAssociation { patterns: v(patterns), removed_patterns: v(removed), hashbangs: v(hashbangs) }
}

#[test]
fn user_file_types_add_remove_and_win() {
    let reg = reg();
    let mut ft = FileTypes::default();
    ft.associations.insert("python".into(), assoc(&["*.foo", "Pipfile.lock", "build_*.cfg", "*.LOG"], &[], &["mypy"]));
    ft.associations.insert("groovy".into(), assoc(&[], &["Jenkinsfile"], &[]));
    ft.associations.insert("shellscript".into(), assoc(&["Jenkinsfile"], &[], &[]));
    ft.associations.insert("rust".into(), assoc(&[], &["*.rs"], &[]));
    assert!(reg.set_file_types(ft.clone()));
    assert!(!reg.set_file_types(ft), "unchanged file types report no change");
    assert_eq!(detect(&reg, "a/x.foo"), "python");
    assert_eq!(detect(&reg, "x.FOO"), "python");
    assert_eq!(detect(&reg, "Pipfile.lock"), "python");
    assert_eq!(detect(&reg, "build_dev.cfg"), "python");
    assert_eq!(detect(&reg, "setup.cfg"), "ini");
    assert_eq!(detect(&reg, "server.log"), "python", "a user extension overrides a built-in one");
    assert_eq!(detect(&reg, "Jenkinsfile"), "shellscript");
    assert_eq!(detect(&reg, "main.rs"), "plaintext");
    assert_eq!(reg.detect(Path::new("tool"), Some("#!/usr/bin/env mypy --strict")).as_str(), "python");
    assert_eq!(reg.detect(Path::new("tool"), Some("#!/usr/bin/env mypyc")).as_str(), "plaintext");
    reg.set_file_types(FileTypes::default());
    assert_eq!(detect(&reg, "main.rs"), "rust");
    assert_eq!(detect(&reg, "x.foo"), "plaintext");
}

#[test]
fn the_content_tells_conf_files_apart_unless_the_user_did() {
    let reg = reg().fork();
    let hocon = "app {\n  port = ${?PORT}\n}\n";
    let of = |path: &str, text: &str| reg.detect(Path::new(path), Some(text)).as_str().to_owned();
    assert_eq!(of("service.conf", hocon), "hocon");
    assert_eq!(of("service.conf", "app {"), "ini", "the first line alone says little");
    assert_eq!(of("service.conf", "[a]\nb = 1\n"), "ini");
    let mut ft = FileTypes::default();
    ft.associations.insert("ini".into(), assoc(&["*.conf"], &[], &[]));
    reg.set_file_types(ft.clone());
    for path in ["service.conf", "application.conf", "application.dev.conf", "nginx.conf", "nginx/conf.d/a.conf"] {
        assert_eq!(of(path, hocon), "ini", "{path}");
    }
    ft.associations.insert("nginx".into(), assoc(&["application.conf"], &[], &[]));
    reg.set_file_types(ft);
    assert_eq!(of("application.conf", hocon), "nginx");
}

#[test]
fn a_custom_file_type_is_a_language_while_it_is_defined() {
    let reg = reg().fork();
    let custom = |start: &str, end: &str| CustomFileType {
        name: "Acme rules".into(),
        line_comment: " ;; ".into(),
        block_comment_start: start.into(),
        block_comment_end: end.into(),
        ..Default::default()
    };
    let mut files = FileSettings {
        file_types: [("custom-acme".to_owned(), assoc(&["*.acme", "Rulefile", "*.toml"], &[], &["acme"]))].into(),
        custom_file_types: [
            ("custom-acme".to_owned(), custom("(*", "*)")),
            ("rust".to_owned(), custom("", "")),
            ("custom-half".to_owned(), custom("<!", " ")),
        ]
        .into(),
        file_type_overrides: [("notes.txt".to_owned(), "custom-acme".to_owned())].into(),
        ..Default::default()
    };
    let apply = |files: &FileSettings| reg.set_file_types(FileTypes::from_settings(files, Some(Path::new("/proj"))));
    assert!(apply(&files));
    for path in ["a/x.acme", "Rulefile", "Cargo.toml", "/proj/notes.txt"] {
        assert_eq!(detect(&reg, path), "custom-acme", "{path}");
    }
    assert_eq!(reg.detect(Path::new("run"), Some("#!/usr/bin/env acme")).as_str(), "custom-acme");
    let acme = reg.get(&LanguageId::new("custom-acme")).unwrap();
    assert_eq!((acme.name.as_str(), acme.line_comment.as_deref()), ("Acme rules", Some(";;")));
    assert_eq!(acme.block_comment, Some(("(*".into(), "*)".into())));
    assert_eq!(reg.get(&LanguageId::new("custom-half")).unwrap().block_comment, None, "one delimiter is not enough");
    assert_eq!(reg.get(&LanguageId::new("rust")).unwrap().name, "Rust", "a definition's id is not taken over");

    files.custom_file_types.clear();
    assert!(apply(&files));
    assert!(reg.get(&LanguageId::new("custom-acme")).is_none());
    assert_eq!(detect(&reg, "x.acme"), "plaintext");
    assert_eq!(detect(&reg, "Cargo.toml"), "toml");
    assert_eq!(detect(&reg, "/proj/notes.txt"), "plaintext");
}

#[test]
fn override_file_type_per_file() {
    let reg = reg().fork();
    let files = FileSettings {
        file_type_overrides: [
            ("notes.txt".to_owned(), "markdown".to_owned()),
            ("/abs/run".to_owned(), "python".to_owned()),
            ("bad.txt".to_owned(), "no-such-language".to_owned()),
        ]
        .into(),
        ..Default::default()
    };
    reg.set_file_types(FileTypes::from_settings(&files, Some(Path::new("/proj"))));
    assert_eq!(detect(&reg, "/proj/notes.txt"), "markdown");
    assert_eq!(detect(&reg, "/other/notes.txt"), "plaintext");
    assert_eq!(detect(&reg, "/abs/run"), "python");
    assert_eq!(detect(&reg, "/proj/bad.txt"), "plaintext");
}

#[test]
fn lldb_dap_hints_that_name_an_installer_name_the_windows_one() {
    for (name, src) in BUILTIN {
        let Some(d) = parse(src).unwrap().debugger.filter(|d| d.command == "lldb-dap") else { continue };
        let hint = d.install_hint.unwrap_or_default();
        if hint.contains("brew install") {
            assert!(hint.contains("winget install LLVM.LLVM"), "{name}: {hint}");
        }
    }
}

#[test]
fn a_users_terraform_definition_keeps_its_test_files() {
    let dir = tempfile::tempdir().unwrap();
    let user = "id = \"terraform\"\nname = \"OpenTofu\"\nextensions = [\"tf\", \"tofu\", \"tftest.hcl\"]\n";
    std::fs::write(dir.path().join("terraform.toml"), user).unwrap();
    let reg = LanguageRegistry::load(Some(dir.path())).unwrap();
    assert_eq!(detect(&reg, "web.tftest.hcl"), "terraform");
    assert_eq!(detect(&reg, "aws.tfmock.hcl"), "terraform-mock");
}

#[test]
fn user_overrides_replace_builtins() {
    let dir = std::env::temp_dir().join(format!("openidea-lang-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("rust.toml"), "id = \"rust\"\nname = \"My Rust\"\nextensions = [\"rs\", \"rsx\"]\n")
        .unwrap();
    std::fs::write(dir.join("broken.toml"), "id = ").unwrap();
    let reg = LanguageRegistry::load(Some(&dir)).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    assert_eq!(reg.get(&LanguageId::new("rust")).unwrap().name, "My Rust");
    assert_eq!(detect(&reg, "x.rsx"), "rust");
    assert_eq!(reg.all().iter().filter(|l| l.id.as_str() == "rust").count(), 1);
}
