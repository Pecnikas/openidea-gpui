//! Settings › Languages & Frameworks.

use super::*;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct LanguagesSettings {
    /// Explicit plugin formatter, by language id. Empty entries use the normal formatter policy.
    pub plugin_formatters: BTreeMap<String, String>,
    pub python: PythonSettings,
    pub node: NodeSettings,
    pub php: PhpSettings,
    pub rust: RustSettings,
    pub go: GoSettings,
    pub typescript: TypeScriptSettings,
    pub prettier: ExternalFormatterSettings,
    pub oxfmt: ExternalFormatterSettings,
    pub biome: ExternalFormatterSettings,
    /// dprint formats every file its configuration covers: `languages` is unused.
    pub dprint: ExternalFormatterSettings,
    pub ruff: ExternalFormatterSettings,
    pub black: ExternalFormatterSettings,
    pub java: JavaSettings,
    pub kotlin: KotlinSettings,
    pub detekt: DetektSettings,
    pub ruby: RubySettings,
    pub markdown: MarkdownSettings,
    pub arduino: ArduinoSettings,
    pub zig: ZigSettings,
    pub flutter: FlutterSettings,
    pub swift: SwiftSettings,
    pub android: AndroidSettings,
    pub unity: UnitySettings,
    /// Build Tools › sbt.
    pub sbt: SbtSettings,
}

impl Default for LanguagesSettings {
    fn default() -> Self {
        Self {
            plugin_formatters: BTreeMap::new(),
            python: PythonSettings::default(),
            node: NodeSettings::default(),
            php: PhpSettings::default(),
            rust: RustSettings::default(),
            go: GoSettings::default(),
            typescript: TypeScriptSettings::default(),
            prettier: ExternalFormatterSettings::default(),
            oxfmt: ExternalFormatterSettings::default(),
            biome: ExternalFormatterSettings {
                languages: BIOME_LANGUAGES.iter().map(|&l| l.into()).collect(),
                ..ExternalFormatterSettings::default()
            },
            dprint: ExternalFormatterSettings { languages: Vec::new(), ..ExternalFormatterSettings::default() },
            ruff: ExternalFormatterSettings {
                languages: vec!["python".into()],
                ..ExternalFormatterSettings::default()
            },
            black: ExternalFormatterSettings {
                languages: vec!["python".into()],
                ..ExternalFormatterSettings::default()
            },
            java: JavaSettings::default(),
            kotlin: KotlinSettings::default(),
            detekt: DetektSettings::default(),
            ruby: RubySettings::default(),
            markdown: MarkdownSettings::default(),
            arduino: ArduinoSettings::default(),
            zig: ZigSettings::default(),
            flutter: FlutterSettings::default(),
            swift: SwiftSettings::default(),
            android: AndroidSettings::default(),
            unity: UnitySettings::default(),
            sbt: SbtSettings::default(),
        }
    }
}

/// Arduino tool discovery paths and default board FQBN, configured in `settings.toml`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct ArduinoSettings {
    pub cli: String,
    pub clangd: String,
    pub language_server: String,
    pub cli_config: String,
    pub fqbn: String,
}

/// Languages & Frameworks › Markdown. Like IDEA's, it is application-level only.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct MarkdownSettings {
    pub preview_layout: MarkdownPreviewLayout,
    /// Preview (and notebook Markdown cell) font size in px; unset follows the editor font size.
    pub preview_font_size: Option<u32>,
    /// Whether `.mdx` previews ask before running JSX components/imports, run automatically in
    /// trusted projects, or stay in static safe mode.
    pub mdx_execution: MdxExecutionPolicy,
    /// "Detect commands that can be run right from Markdown files": gutter run icons on
    /// shell code blocks and on command lines in code blocks.
    pub run_commands: bool,
    /// Where those commands run; unset asks when the project and the file's folder differ.
    pub command_directory: Option<MarkdownCommandDirectory>,
}

impl Default for MarkdownSettings {
    fn default() -> Self {
        Self {
            preview_layout: MarkdownPreviewLayout::default(),
            preview_font_size: None,
            mdx_execution: MdxExecutionPolicy::default(),
            run_commands: true,
            command_directory: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum MdxExecutionPolicy {
    #[default]
    Ask,
    Trusted,
    Off,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum MarkdownPreviewLayout {
    #[default]
    SideBySide,
    Stacked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum MarkdownCommandDirectory {
    /// The project's root folder.
    Project,
    /// The Markdown file's parent folder.
    File,
}

impl LanguagesSettings {
    pub fn formatter(&self, tool: ExternalFormatter) -> &ExternalFormatterSettings {
        match tool {
            ExternalFormatter::Prettier => &self.prettier,
            ExternalFormatter::Oxfmt => &self.oxfmt,
            ExternalFormatter::Biome => &self.biome,
            ExternalFormatter::Dprint => &self.dprint,
            ExternalFormatter::Ruff => &self.ruff,
            ExternalFormatter::Black => &self.black,
        }
    }
}

/// A formatter that runs outside the language servers, with its own settings group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum ExternalFormatter {
    Prettier,
    Oxfmt,
    Biome,
    Dprint,
    Ruff,
    Black,
}

impl ExternalFormatter {
    /// The name of the tool in the tool registry.
    pub fn name(self) -> &'static str {
        match self {
            Self::Prettier => "prettier",
            Self::Oxfmt => "oxfmt",
            Self::Biome => "biome",
            Self::Dprint => "dprint",
            Self::Ruff => "ruff",
            Self::Black => "black",
        }
    }
}

/// The languages Biome formats (of those Prettier formats).
pub const BIOME_LANGUAGES: [&str; 8] =
    ["css", "graphql", "javascript", "javascriptreact", "typescript", "typescriptreact", "json", "jsonc"];

/// An external formatter (Prettier, oxfmt, Biome, dprint, Ruff, Black) and the languages it formats.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct ExternalFormatterSettings {
    /// Empty path: project node_modules (Prettier/oxfmt/Biome/dprint), managed installation, then PATH.
    pub path: String,
    /// Ruff only: directory containing its configuration, or a configuration file.
    pub configuration_directory: String,
    pub languages: Vec<String>,
    /// Prefer this formatter even when a language server offers formatting.
    pub prefer: bool,
    pub run_on_save: bool,
    /// Ruff only: apply safe lint fixes (`ruff check --fix-only`) on save, independently of formatting.
    pub fix_on_save: bool,
}

impl Default for ExternalFormatterSettings {
    fn default() -> Self {
        Self {
            path: String::new(),
            configuration_directory: String::new(),
            languages: [
                "markdown",
                "yaml",
                "css",
                "scss",
                "less",
                "html",
                "graphql",
                "javascript",
                "javascriptreact",
                "typescript",
                "typescriptreact",
                "json",
                "jsonc",
                "vue",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            prefer: false,
            run_on_save: false,
            fix_on_save: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct PythonSettings {
    /// Project interpreter executable; empty = auto-detect (project venv, else `python3`);
    /// `target:<run-target-id>` = the Python of a Docker or Compose run target.
    pub interpreter: String,
    /// Activate the interpreter's virtualenv in new terminal sessions.
    pub activate_virtualenv: bool,
    /// Interpreters the user added to Settings › Python › All Interpreters (executable paths).
    /// Detection contributes the rest; `hidden_interpreters` removes some of them.
    pub interpreters: Vec<String>,
    /// Interpreters the user removed from that list, as executable paths: detection does
    /// not list them again.
    pub hidden_interpreters: Vec<String>,
    /// Hide interpreters that belong to another project (a virtualenv inside its folder).
    pub hide_other_project_interpreters: bool,
    /// Show each interpreter's path under its name on the interpreters page.
    pub show_interpreter_paths: bool,
    /// Folders the user added to an interpreter's `sys.path` (All Interpreters › Show Paths),
    /// by interpreter executable; absolute or `~/`.
    pub interpreter_paths: BTreeMap<String, Vec<String>>,
    /// Default test runner (Settings › Python › Testing): `auto` (pytest when the project uses
    /// it, else unittest), `pytest` or `unittest`.
    pub test_runner: String,
    /// What Profile runs Python under (Settings › Python › Profiler): `auto` (py-spy where it
    /// is installed and samples without root, else cProfile), `cprofile`, `py-spy` or `yappi`.
    pub profiler: String,
    /// Show matplotlib figures of Python runs in the Plots tool window (the IDE sets `MPLBACKEND`
    /// unless the run sets it); off: matplotlib's own window.
    pub show_plots_in_tool_window: bool,
    /// Where External Documentation opens the names of a module or package, by its dotted name: an address with
    /// `{qname}`, `{module}` and `{name}`. They come before the pages the IDE knows itself.
    pub external_docs: BTreeMap<String, String>,
    /// Run the Python Console in IPython when the interpreter has it installed; off: a plain interpreter.
    pub use_ipython: bool,
}

impl Default for PythonSettings {
    fn default() -> Self {
        Self {
            interpreter: String::new(),
            activate_virtualenv: true,
            interpreters: Vec::new(),
            hidden_interpreters: Vec::new(),
            hide_other_project_interpreters: false,
            show_interpreter_paths: true,
            interpreter_paths: BTreeMap::new(),
            test_runner: "auto".into(),
            profiler: "auto".into(),
            show_plots_in_tool_window: true,
            external_docs: BTreeMap::new(),
            use_ipython: true,
        }
    }
}

impl PythonSettings {
    /// What `interpreter` starts with when the project interpreter is a run target's.
    pub const TARGET_PREFIX: &str = "target:";

    /// The run target whose Python is the project interpreter (`target:<id>`), if one is.
    pub fn run_target(&self) -> Option<&str> {
        let id = self.interpreter.trim().strip_prefix(Self::TARGET_PREFIX)?.trim();
        (!id.is_empty()).then_some(id)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct PhpSettings {
    /// `php` CLI executable; empty = the one on `PATH`.
    pub interpreter: String,
    /// Run PHP/Composer or Node/package-manager commands in this target; empty = project default, `local` = local.
    pub run_target: String,
    /// PHP version the language server checks the code against (`7.4`); empty = from
    /// `composer.json` (`config.platform.php`, else the lowest version `require.php` allows).
    pub language_level: String,
    /// Folders outside the project whose code the language server indexes too (a platform a
    /// module extends); absolute, `~/`, or relative to the project.
    pub include_paths: Vec<String>,
    /// Intelephense stub sets loaded on top of its defaults and the `ext-*` entries of
    /// `composer.json` (`wordpress`).
    pub stubs: Vec<String>,
    /// `composer.json` file (or its folder) used for the Composer install check, Auto PHP
    /// language level, and Intelephense `ext-*` stubs; empty = automatic discovery. Absolute,
    /// `~/`, or relative to the project.
    pub composer_json: String,
    /// PHPStan configuration file for checking saved files; empty = the `phpstan.neon`,
    /// `phpstan.neon.dist` or `phpstan.dist.neon` PHPStan finds in the project root. Absolute,
    /// `~/`, or relative to the project.
    pub phpstan_config: String,
    /// Laravel Pint configuration file for Reformat Code; empty = the `pint.json` beside the
    /// `vendor` folder of `vendor/bin/pint`. Absolute, `~/`, or relative to the project.
    pub pint_config: String,
    /// What Reformat Code formats PHP files with.
    #[serde(deserialize_with = "or_default")]
    #[specta(type = PhpFormatterChoice)]
    pub formatter: PhpFormatterChoice,
}

/// The formatter of PHP files. `Auto`: PHP-CS-Fixer when the project has its configuration, else
/// Laravel Pint when it has `pint.json`, else the language server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum PhpFormatterChoice {
    #[default]
    Auto,
    PhpCsFixer,
    Pint,
    LanguageServer,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct RubySettings {
    /// Project interpreter executable; empty = auto-detect (`.ruby-version`, mise / asdf, else `ruby` on PATH).
    pub interpreter: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct NodeSettings {
    /// `node` executable; empty = the one on `PATH`.
    pub interpreter: String,
    /// Run PHP/Composer or Node/package-manager commands in this target; empty = project default, `local` = local.
    pub run_target: String,
    /// `npm` | `pnpm` | `yarn`; empty = detect from the lock file / `packageManager`.
    pub package_manager: String,
    /// Runtime for running JavaScript / TypeScript files: `node` | `bun` | `deno`; empty = from the
    /// project (`deno.json` → Deno, `bun.lock` → Bun, else Node.js).
    pub runtime: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct RustSettings {
    /// Directory holding `cargo` / `rustc`; empty = `PATH` / rustup default.
    pub toolchain: String,
    /// Standard library sources (`RUST_SRC_PATH`); empty = from the toolchain.
    pub stdlib: String,
    /// Run the external linter on save (rust-analyzer `checkOnSave`).
    pub check_on_save: bool,
    /// Save the open Rust file a moment after typing stops, without the actions on save, so the external linter
    /// runs on the edited text; needs `check_on_save`.
    pub check_on_the_fly: bool,
    /// `check` | `clippy` (rust-analyzer `check.command`).
    pub check_command: String,
    /// Extra arguments for the external linter (rust-analyzer `check.extraArgs`), space-separated.
    pub check_args: String,
    /// Extra arguments for rustfmt (rust-analyzer `rustfmt.extraArgs`), space-separated.
    pub rustfmt_args: String,
    pub inlay_hints: RustInlayHints,
    /// `cargo` | `nextest`: what runs the tests of the gutter and Rerun Failed (`cargo test` or `cargo nextest run`).
    pub test_runner: String,
    /// Features chosen in the Cargo tool window, as `package/feature`: rust-analyzer's `cargo.features`, and
    /// `--features` of the gutter, detected and Cargo window runs of their package.
    pub features: Vec<String>,
    /// `dev` | `release`: the profile of the gutter, detected and Cargo window runs (`--release`).
    pub profile: String,
    /// The debugger shows Rust values as laid out in memory, without the toolchain's formatters for `Vec`, `String`,
    /// `HashMap`, `Option`… (Show Raw Rust Values in the Debug window's More menu).
    pub debug_raw_view: bool,
}

impl Default for RustSettings {
    fn default() -> Self {
        Self {
            toolchain: String::new(),
            stdlib: String::new(),
            check_on_save: true,
            check_on_the_fly: false,
            check_command: "check".into(),
            check_args: String::new(),
            rustfmt_args: String::new(),
            inlay_hints: RustInlayHints::default(),
            test_runner: "cargo".into(),
            features: Vec::new(),
            profile: "dev".into(),
            debug_raw_view: false,
        }
    }
}

/// The inlay hints of rust-analyzer that Settings › Editor › Inlay Hints does not tell apart (`inlayHints`). The
/// defaults are the server's.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct RustInlayHints {
    /// The type after each line of a method chain.
    pub chaining: bool,
    /// What a closing brace ends, in blocks of 25 lines and more.
    pub closing_braces: bool,
    /// The return type of every closure, not only of those with a block.
    pub closure_return_types: bool,
    /// What a closure captures, and how.
    pub closure_captures: bool,
    /// Elided lifetimes of functions.
    pub lifetimes: bool,
    /// The dereferences and borrows the compiler adds: `&mut *`.
    pub adjustments: bool,
    /// `ref` and `&` that a pattern leaves out.
    pub binding_modes: bool,
    /// The values of enum variants without fields.
    pub discriminants: bool,
}

impl Default for RustInlayHints {
    fn default() -> Self {
        Self {
            chaining: true,
            closing_braces: true,
            closure_return_types: false,
            closure_captures: false,
            lifetimes: false,
            adjustments: false,
            binding_modes: false,
            discriminants: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct ZigSettings {
    /// Directory holding the `zig` executable; empty = the one on `PATH`.
    pub zig: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct SwiftSettings {
    /// The Xcode (`Xcode.app` or its `Contents/Developer`) whose tools the project's sourcekit-lsp,
    /// `xcodebuild`, `xcrun` and terminals use, as `DEVELOPER_DIR`. Empty = the `xcode-select` one.
    pub xcode: String,
}

impl SwiftSettings {
    /// [`Self::xcode`] as a `DEVELOPER_DIR` value (`Xcode.app` gets `/Contents/Developer`); `None` when unset.
    pub fn developer_dir(&self) -> Option<std::path::PathBuf> {
        let xcode = self.xcode.trim();
        if xcode.is_empty() {
            return None;
        }
        let path = std::path::Path::new(xcode);
        Some(if path.extension().is_some_and(|e| e == "app") { path.join("Contents/Developer") } else { path.into() })
    }
}

/// Android Studio's "Android SDK Location", build variants, and layout preview defaults.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct AndroidSettings {
    /// Android SDK folder given to the project's children as `ANDROID_HOME`. Empty = `sdk.dir`
    /// of the project's `local.properties`, then `ANDROID_HOME` / `ANDROID_SDK_ROOT`, then the
    /// default folder.
    pub sdk: String,
    /// The build variant of each Android module, by Gradle path (`":app": "freeDebug"`); a
    /// module missing here uses its first `debug` variant.
    pub build_variants: BTreeMap<String, String>,
    /// Default device preset id for Android Layout Preview (empty = `"pixel_8"`).
    pub preview_device: String,
    /// Default theme for Android Layout Preview (empty = `"auto"`, from `AndroidManifest.xml`).
    pub preview_theme: String,
}

/// The Flutter plugin's "Flutter SDK path".
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct FlutterSettings {
    /// Flutter SDK root (holding `bin/flutter`); its `flutter` and Dart replace the ones on
    /// `PATH`. Empty = `PATH`.
    pub sdk: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct UnitySettings {
    /// The running Unity Editor imports changes after a file of the project is saved, as its own
    /// Auto Refresh preference allows.
    pub refresh_on_save: bool,
}

impl Default for UnitySettings {
    fn default() -> Self {
        Self { refresh_on_save: true }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct GoSettings {
    /// Empty = the `go` on `PATH`.
    pub goroot: String,
    /// Empty = `go env GOPATH`.
    pub gopath: String,
    /// Format with gofumpt, a stricter gofmt (gopls `gofumpt`).
    pub gofumpt: bool,
    /// Run staticcheck's analyzers in gopls (gopls `staticcheck`).
    pub staticcheck: bool,
    /// gopls analyzers turned on or off by name, e.g. `unusedresult = false`; the others keep gopls' default.
    pub analyses: BTreeMap<String, bool>,
    pub inlay_hints: GoInlayHints,
    pub build_tags: GoBuildTags,
    pub modules: GoModules,
}

/// The inlay hint categories gopls produces, named as gopls names them (`hints` setting).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct GoInlayHints {
    pub assign_variable_types: bool,
    pub composite_literal_fields: bool,
    pub composite_literal_types: bool,
    pub constant_values: bool,
    pub function_type_parameters: bool,
    pub ignored_error: bool,
    pub parameter_names: bool,
    pub range_variable_types: bool,
}

impl Default for GoInlayHints {
    fn default() -> Self {
        Self {
            assign_variable_types: false,
            composite_literal_fields: false,
            composite_literal_types: false,
            constant_values: true,
            function_type_parameters: false,
            ignored_error: false,
            parameter_names: false,
            range_variable_types: false,
        }
    }
}

impl GoInlayHints {
    pub fn categories(&self) -> [(&'static str, bool); 8] {
        [
            ("assignVariableTypes", self.assign_variable_types),
            ("compositeLiteralFields", self.composite_literal_fields),
            ("compositeLiteralTypes", self.composite_literal_types),
            ("constantValues", self.constant_values),
            ("functionTypeParameters", self.function_type_parameters),
            ("ignoredError", self.ignored_error),
            ("parameterNames", self.parameter_names),
            ("rangeVariableTypes", self.range_variable_types),
        ]
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct GoModules {
    pub env: BTreeMap<String, String>,
    pub auto_vendor: bool,
}

impl Default for GoModules {
    fn default() -> Self {
        Self { env: BTreeMap::new(), auto_vendor: true }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct GoBuildTags {
    /// Empty values inherit the selected toolchain's defaults.
    pub os: String,
    pub arch: String,
    pub version: String,
    pub compiler: String,
    /// Empty = automatic, "1" = enabled, "0" = disabled.
    pub cgo: String,
    pub custom: String,
    pub experiments: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct JavaSettings {
    /// Project JDK home; empty = per module, the installed JDK matching the
    /// Java version it targets.
    pub jdk: String,
    /// Project Java language level (`8`, `11`, `17`, `21`, `25`); empty = SDK default.
    pub language_level: String,
    /// JDK home the Java language server (jdtls) runs on, apart from the project
    /// JDK (IDEA's "JDK for importer"); empty = the project JDK when new enough,
    /// else the first installed one that is.
    pub jdtls_jdk: String,
    /// Extra JVM options for the Java language server (jdtls), space-separated
    /// (VS Code's `java.jdt.ls.vmargs`).
    pub jdtls_vm_args: String,
    /// Share one JDT LS across builds in an ordinary project window; other windows remain separate.
    pub jdtls_shared: bool,
    /// JDK homes added by hand (Platform Settings › SDKs › Add JDK from Disk…), listed with the
    /// detected ones.
    pub added_jdks: Vec<String>,
    /// Build Tools › Maven.
    pub maven: MavenSettings,
    /// Build Tools › Gradle.
    pub gradle: GradleSettings,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct TypeScriptSettings {
    /// `auto` (`node_modules/typescript` in trusted projects, else bundled),
    /// `bundled` (the server's own TypeScript), `workspace` (`node_modules/typescript`),
    /// or a path to a TypeScript `lib` directory.
    pub version: String,
    /// tsserver heap limit in MB. `0` = automatic: 8192 when vtsls hosts the Vue
    /// plugin (hybrid mode; a Vue project's program alone needs ~3 GiB, and the
    /// vtsls default 3072 dies in a GC death spiral), else unset (vtsls default).
    pub tsserver_max_memory: u32,
    /// tsserver's log (`typescript.tsserver.log`). TypeScript: Open TS Server Log opens it.
    #[serde(deserialize_with = "or_default")]
    #[specta(type = TsServerLog)]
    pub tsserver_log: TsServerLog,
    /// Problems › TypeScript project errors: the project's own `tsc --watch` per root
    /// `tsconfig.json` reports the errors of files that are not open.
    pub watch_problems: bool,
    /// Typing `;` or `}` in TypeScript formats the statement or block (`textDocument/onTypeFormatting`).
    pub format_on_type: bool,
}

impl Default for TypeScriptSettings {
    fn default() -> Self {
        Self {
            version: "auto".into(),
            tsserver_max_memory: 0,
            tsserver_log: TsServerLog::Off,
            watch_problems: false,
            format_on_type: false,
        }
    }
}

/// tsserver's log verbosity, as vtsls' `typescript.tsserver.log` spells it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum TsServerLog {
    #[default]
    Off,
    Terse,
    Normal,
    RequestTime,
    Verbose,
}
