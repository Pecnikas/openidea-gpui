//! User-facing settings. Layered: defaults → global `settings.toml` →
//! project `.openidea/settings.toml`. Loading/merging lives in `ide-workspace`.

mod agents;
mod appearance;
mod build_tools;
mod editor;
mod languages;
mod project_structure;
pub use agents::{
    AgentAutomationSettings, AgentMcpServer, AgentMemoryEntryPolicy, AgentMemoryMode, AgentMemorySettings,
    AgentPluginEntryPolicy, AgentPluginSettings, AgentProviderMemoryPolicy, AgentSettings, AgentSkillMode,
    AgentSkillPolicy, AutoMemoryMode, AutomationMisfirePolicy, AutomationPreventSleep,
    DEFAULT_AGENT_IDLE_RELEASE_MINUTES, DEFAULT_MCP_ADDRESS, DEFAULT_MCP_PORT, MAX_AGENT_IDLE_RELEASE_MINUTES,
    McpBackgroundProjects, McpServerSettings, McpToolProfile, McpTransport, NetworkRetryWindow, NewTaskApprovals,
    ResumeInterruptedPolicy, SendKey, ThinkingDisplay, ToolCallDisplay, WhileRunning, agent_idle_release_delay,
};
pub use appearance::{
    AppearanceSettings, BackgroundImageSettings, CustomColorScheme, DateFormatSettings, FileColor, FileColorSettings,
    FileIconThemeOptions, GeneralSettings, MainToolbarSettings, NavigationBarPosition, NotificationGroupSettings,
    NotificationSettings, PresentationAssistantSettings, REMOVED_THEMES,
};
pub use build_tools::{
    CMakePresetRef, CMakeProfile, CMakeSettings, DetektSettings, GradleDistribution, GradleRunUsing, GradleSettings,
    KotlinSettings, MavenRunTestsUsing, MavenSettings, SbtSettings, Toolchain, ToolchainKind, cache_holds,
    split_build_args,
};
pub use editor::{
    ComposeFileOverride, CustomFileType, DEFAULT_CODE_INSIGHT_LIMIT_MB, EditorSettings, FileSettings,
    FileTypeAssociation, MAX_CODE_INSIGHT_LIMIT_MB, RainbowBracketKinds,
};
pub use languages::{
    AndroidSettings, ArduinoSettings, BIOME_LANGUAGES, ExternalFormatter, ExternalFormatterSettings, FlutterSettings,
    GoBuildTags, GoInlayHints, GoModules, GoSettings, JavaSettings, LanguagesSettings, MarkdownCommandDirectory,
    MarkdownPreviewLayout, MarkdownSettings, MdxExecutionPolicy, NodeSettings, PhpFormatterChoice, PhpSettings,
    PythonSettings, RubySettings, RustInlayHints, RustSettings, SwiftSettings, TsServerLog, TypeScriptSettings,
    UnitySettings, ZigSettings,
};
pub use project_structure::{
    ArtifactConfig, ArtifactKind, DependencyScope, FacetConfig, ModuleDependency, ModuleStructureSettings,
    ProjectLibrary, ProjectStructureSettings, jar_files, split_jar_glob,
};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::BTreeMap;

pub use crate::editor_settings::*;
pub use crate::inspection_settings::*;
pub use crate::proxy_settings::{ProxyKind, ProxyMode, ProxySettings};
pub use crate::remote_settings::*;
pub use crate::workflow_settings::*;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub general: GeneralSettings,
    pub appearance: AppearanceSettings,
    pub editor: EditorSettings,
    /// The active keymap of this operating system (see [`keymap_for_host_os`]).
    #[serde(deserialize_with = "keymap_for_host_os")]
    pub keymap: String,
    pub files: FileSettings,
    /// Per-action keybinding overrides on top of the `keymap` preset: action id →
    /// bindings (`Meta+Shift+O`, chords space-separated). An empty list unbinds.
    pub keymap_overrides: BTreeMap<String, Vec<String>>,
    /// User keymaps (Keymap › Duplicate…): id → name, parent preset and the
    /// keymap's own overrides. `keymap` may name one of these ids.
    pub custom_keymaps: BTreeMap<String, CustomKeymap>,
    /// Keymap › action abbreviations (global only): action id → short codes that
    /// find the action in Search Everywhere and Find Action.
    pub action_abbreviations: BTreeMap<String, Vec<String>>,
    pub notifications: NotificationSettings,
    /// System Settings › HTTP Proxy (global only).
    pub proxy: ProxySettings,
    /// Interpreters / toolchains per language (Python, Node.js, Rust, Go, TypeScript).
    pub languages: LanguagesSettings,
    /// Project Structure: source / test / resource / excluded folders (project-relative).
    pub project_structure: ProjectStructureSettings,
    /// Version Control (Git, Commit, Confirmation, Issue Navigation).
    pub vcs: VcsSettings,
    /// Build, Execution, Deployment › Compiler (Build tool window).
    pub build: BuildSettings,
    /// Build, Execution, Deployment › Console.
    pub console: ConsoleSettings,
    pub debugger: DebuggerSettings,
    pub run: RunSettings,
    /// Tools › Terminal.
    pub terminal: TerminalSettings,
    pub actions_on_save: ActionsOnSaveSettings,
    pub external_tools: Vec<ExternalTool>,
    /// Tools › Diff & Merge › External Diff Tools.
    pub external_diff: ExternalDiffSettings,
    /// Language servers / debug adapters at a user-chosen location, by the
    /// command the language definition launches (`elixir-ls`, `codelldb`).
    pub tools: BTreeMap<String, ToolSettings>,
    /// Per language server, by name (`rust-analyzer`): launch and protocol
    /// options on top of the language definition, or a server defined here.
    pub language_servers: BTreeMap<String, LanguageServerSettings>,
    /// Languages & Frameworks › JSON Schema Mappings: schemas for JSON and YAML files.
    pub json_schemas: Vec<JsonSchemaMapping>,
    /// Tools › Download sources: a mirror prefix for the release archives the installer fetches.
    pub tool_downloads: ToolDownloadSettings,
    /// Editor › Inspections profiles.
    pub inspections: InspectionSettings,
    /// Editor › Natural Languages › Spelling.
    pub spelling: SpellingSettings,
    /// Tools › SSH Configurations.
    pub ssh: SshSettings,
    pub remote_development: RemoteDevelopmentSettings,
    /// Build, Execution, Deployment › Deployment.
    pub deployment: DeploymentSettings,
    /// Build, Execution, Deployment › Run Targets.
    pub run_targets: Vec<RunTarget>,
    /// Appearance & Behavior › Quick Lists: user-defined popup menus of actions.
    pub quick_lists: Vec<QuickList>,
    pub cmake: CMakeSettings,
    /// Build, Execution, Deployment › Toolchains; the first is the default.
    pub toolchains: Vec<Toolchain>,
    /// Settings › Agents.
    pub agents: AgentSettings,
    /// Agents › MCP Server (global only).
    pub mcp_server: McpServerSettings,
    /// Tools › Agents: Command Execution Policy.
    pub agent_security: AgentSecuritySettings,
    /// Appearance & Behavior › Scopes: named file sets other settings refer to.
    pub scopes: Vec<NamedScope>,
    /// Appearance & Behavior › File Colors.
    pub file_colors: FileColorSettings,
    /// Editor › TODO.
    pub todo: TodoSettings,
    /// Database › Query Execution, Languages & Frameworks › SQL Resolution Scopes.
    pub database: DatabaseSettings,
    /// Settings › Settings Sync (global only, never synced itself).
    pub settings_sync: SettingsSyncSettings,
    /// Plugin settings (`[contributes.settings]`): plugin id → its values by key.
    #[specta(type = BTreeMap<String, BTreeMap<String, specta_typescript::Unknown>>)]
    pub plugins: BTreeMap<String, serde_json::Map<String, serde_json::Value>>,
}

/// A hand-edited value these settings don't know reads as the default, rather than
/// failing the whole settings file.
pub(crate) fn or_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned + Default,
{
    Ok(serde_json::from_value(serde_json::Value::deserialize(d)?).unwrap_or_default())
}

/// Tools › Download sources: mirrors the installer tries, in order, when `github.com` is slow
/// or unreachable.
///
/// A mirror is a proxy prefix: the official URL is appended to it unchanged
/// (`https://mirror.example/https://github.com/o/r/releases/download/…`), which is what the
/// public GitHub proxies speak. Only `github.com` downloads are affected — those proxies
/// hard-code that host, so Eclipse JDT LS and Open VSX keep their official addresses. Empty by
/// default, so every download stays on its official host until the user opts in.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct ToolDownloadSettings {
    /// Proxy prefixes prepended to `https://github.com/…` archive addresses only, separated by
    /// commas or whitespace and tried in order before the official host; empty keeps every
    /// download on its official host.
    pub github_mirror: String,
    /// Package registries only as configured (a company Nexus or Artifactory): npm and pnpm
    /// installs and update checks never retry against the public npm registry, and the IDE
    /// fetches nothing from public package registries itself (the JUnit Platform launcher from
    /// Maven Central, dependency version completion from Maven Central, npm, PyPI and
    /// crates.io). Off by default.
    pub configured_registries_only: bool,
    /// The managed Vue Language Server release. Empty selects it from the project's Vue dependency.
    pub vue_language_server_version: String,
}

/// Settings › Settings Sync: the Git repository the IDE settings sync through, and what syncs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct SettingsSyncSettings {
    /// Clone URL (a secret GitHub Gist's works too, though anyone with its link can read it);
    /// empty = sync off.
    pub repository: String,
    /// Folder of the Git repository the settings files live in; empty = its root.
    pub repository_folder: String,
    /// Git and WebDAV keep separate destinations. The password lives in the OS credential store.
    pub use_webdav: bool,
    pub webdav_url: String,
    pub webdav_login: String,
    /// Sync on startup and after the settings change, besides Sync Now.
    pub auto: bool,
    pub appearance: bool,
    /// Editor settings, color schemes, code style, inspections and spelling.
    pub editor: bool,
    pub keymaps: bool,
    /// Every other setting that is not machine-specific.
    pub other: bool,
    /// Live, file and postfix templates.
    pub templates: bool,
    pub macros: bool,
    /// Tool window layouts and view options.
    pub ui: bool,
    /// The list of installed plugins: missing ones are offered, never installed or removed.
    pub plugins: bool,
}

impl Default for SettingsSyncSettings {
    fn default() -> Self {
        Self {
            repository: String::new(),
            repository_folder: String::new(),
            use_webdav: false,
            webdav_url: String::new(),
            webdav_login: String::new(),
            auto: true,
            appearance: true,
            editor: true,
            keymaps: true,
            other: true,
            templates: true,
            macros: true,
            ui: true,
            plugins: true,
        }
    }
}

/// A user-defined Quick List (Appearance & Behavior › Quick Lists).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct QuickList {
    pub id: String,
    pub name: String,
    pub description: String,
    /// Action ids in display order, or `"-"` for a separator.
    pub actions: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct ToolSettings {
    /// Executable to launch instead of the managed / `PATH` one; empty = auto-detect.
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct LanguageServerSettings {
    /// `false` keeps the server from starting for any language.
    pub enabled: bool,
    /// Executable to launch instead of the definition's; required for a server
    /// defined here (one with `languages`).
    pub command: String,
    /// Replaces the definition's arguments.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub args: Option<Vec<String>>,
    /// Added to the server's environment.
    pub env: BTreeMap<String, String>,
    /// Merged over the definition's `initializationOptions` (sent once at startup).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[specta(optional, type = Option<specta_typescript::Unknown>)]
    pub initialization_options: Option<serde_json::Value>,
    /// Answers the server's `workspace/configuration` requests; changes are pushed
    /// with `workspace/didChangeConfiguration` without a restart.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[specta(optional, type = Option<specta_typescript::Unknown>)]
    pub settings: Option<serde_json::Value>,
    /// Language ids a server defined here serves (`python`); empty for the servers
    /// of the language definitions.
    pub languages: Vec<String>,
    /// Files marking a workspace root for a server defined here (`pyproject.toml`).
    pub root_markers: Vec<String>,
    /// Replaces the definition's `features`: what the server is used for
    /// (`code-action`, `hover`, …); an empty list means everything.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub features: Option<Vec<String>>,
    /// Replaces the definition's `code-action-kinds` (`refactor`); an empty
    /// list keeps every kind.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub code_action_kinds: Option<Vec<String>>,
}

impl Default for LanguageServerSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            command: String::new(),
            args: None,
            env: BTreeMap::new(),
            initialization_options: None,
            settings: None,
            languages: Vec::new(),
            root_markers: Vec::new(),
            features: None,
            code_action_kinds: None,
        }
    }
}

impl LanguageServerSettings {
    /// A server defined in settings rather than by a language definition.
    pub fn is_custom(&self) -> bool {
        !self.languages.is_empty()
    }
}

impl Settings {
    /// The configured executable for `command`, if any (`~/` not yet expanded).
    pub fn tool_path(&self, command: &str) -> Option<&str> {
        self.tools.get(command).map(|t| t.path.trim()).filter(|p| !p.is_empty())
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            general: GeneralSettings::default(),
            appearance: AppearanceSettings::default(),
            editor: EditorSettings::default(),
            keymap: default_keymap().into(),
            files: FileSettings::default(),
            keymap_overrides: BTreeMap::new(),
            custom_keymaps: BTreeMap::new(),
            action_abbreviations: BTreeMap::new(),
            notifications: NotificationSettings::default(),
            proxy: ProxySettings::default(),
            languages: LanguagesSettings::default(),
            project_structure: ProjectStructureSettings::default(),
            vcs: VcsSettings::default(),
            build: BuildSettings::default(),
            console: ConsoleSettings::default(),
            debugger: DebuggerSettings::default(),
            run: RunSettings::default(),
            terminal: TerminalSettings::default(),
            external_diff: ExternalDiffSettings::default(),
            actions_on_save: ActionsOnSaveSettings::default(),
            external_tools: Vec::new(),
            tools: BTreeMap::new(),
            language_servers: BTreeMap::new(),
            tool_downloads: ToolDownloadSettings::default(),
            inspections: InspectionSettings::default(),
            spelling: SpellingSettings::default(),
            ssh: SshSettings::default(),
            remote_development: RemoteDevelopmentSettings::default(),
            deployment: DeploymentSettings::default(),
            run_targets: Vec::new(),
            quick_lists: Vec::new(),
            cmake: CMakeSettings::default(),
            toolchains: Vec::new(),
            agents: AgentSettings::default(),
            mcp_server: McpServerSettings::default(),
            agent_security: AgentSecuritySettings::default(),
            scopes: Vec::new(),
            json_schemas: Vec::new(),
            file_colors: FileColorSettings::default(),
            todo: TodoSettings::default(),
            database: DatabaseSettings::default(),
            settings_sync: SettingsSyncSettings::default(),
            plugins: BTreeMap::new(),
        }
    }
}

/// IDEA's keymap for the OS (`src/platform/keymaps/`).
fn default_keymap() -> &'static str {
    if cfg!(target_os = "macos") { "intellij-macos" } else { "intellij-windows" }
}

/// The operating systems the settings file keeps an active keymap for.
pub const KEYMAP_OS: [&str; 3] = ["macos", "windows", "linux"];

/// This system's entry in the `keymap` table.
pub const HOST_KEYMAP_OS: &str = if cfg!(target_os = "macos") {
    "macos"
} else if cfg!(target_os = "windows") {
    "windows"
} else {
    "linux"
};

/// The file holds one id for every system, or an id per system (`keymap = { macos = "custom.x" }`),
/// so that a synced file doesn't switch the keymap of the others. A system without an entry has
/// its default.
fn keymap_for_host_os<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Value {
        Id(String),
        PerOs(BTreeMap<String, String>),
    }
    Ok(match Value::deserialize(d)? {
        Value::Id(id) => id,
        Value::PerOs(mut ids) => {
            ids.remove(HOST_KEYMAP_OS).filter(|id| !id.trim().is_empty()).unwrap_or_else(|| default_keymap().into())
        }
    })
}

/// A named set of files: `file:src//*.ts && !file:*.test.ts` (project-relative path patterns
/// joined with `||`, `&&`, `!` and parentheses).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct NamedScope {
    pub name: String,
    pub pattern: String,
}

/// A schema for the JSON and YAML files matching `files`; wins over a built-in SchemaStore mapping.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct JsonSchemaMapping {
    pub name: String,
    /// A URL, or a file path relative to the project.
    pub schema: String,
    /// Project-relative paths or glob patterns (`config/*.json`, `**/*.app.yaml`).
    pub files: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct CustomKeymap {
    pub name: String,
    /// Bundled preset the keymap derives from, e.g. `intellij-macos`.
    pub parent: String,
    /// Action id → bindings on top of `parent`; an empty list unbinds.
    pub overrides: BTreeMap<String, Vec<String>>,
}

fn default_true() -> bool {
    true
}

fn default_terminal_completion() -> String {
    "longRunning".to_owned()
}

fn default_terminal_threshold_seconds() -> u32 {
    10
}

impl Settings {
    /// `files.exclude`, the ignored names and the Project Structure excluded folders as globs.
    pub fn exclude_globs(&self) -> Vec<String> {
        let mut out = self.file_excludes();
        for dir in &self.project_structure.excluded {
            let dir = dir.trim().trim_matches('/');
            if !dir.is_empty() {
                out.push(format!("/{dir}"));
            }
        }
        out
    }

    /// `files.exclude`, `files.ignoredNames` and the Project Structure "Exclude files"
    /// patterns (a bare name matches at any depth).
    pub fn file_excludes(&self) -> Vec<String> {
        let mut out = self.files.exclude.clone();
        out.extend(self.files.ignored_names.iter().filter(|n| !n.trim().is_empty()).cloned());
        out.extend(self.project_structure.exclude_file_patterns().into_iter().filter(|p| !p.contains('/')));
        out
    }

    pub fn ignored_names(&self) -> crate::ignored::IgnoredNames {
        crate::ignored::IgnoredNames::new(&self.files.ignored_names)
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod maven_linkage_tests {
    use super::*;

    #[test]
    fn maven_runner_jre_defaults_and_round_trips() {
        let old: MavenSettings = serde_json::from_str(r#"{"home":"/opt/maven"}"#).unwrap();
        assert!(old.runner_jre.is_empty());
        assert!(old.vm_options.is_empty());
        assert!(!old.delegate_build);
        assert_eq!(old.run_tests_using, MavenRunTestsUsing::Ide);
        assert!(MavenSettings::default().runner_jre.is_empty());
        let settings = MavenSettings {
            runner_jre: "/opt/jdk-21".into(),
            vm_options: "-Xmx2g -Dfile.encoding=UTF-8".into(),
            delegate_build: true,
            ..old
        };
        let encoded = serde_json::to_string(&settings).unwrap();
        assert!(encoded.contains(r#""runnerJre":"/opt/jdk-21""#));
        assert!(encoded.contains(r#""vmOptions":"-Xmx2g -Dfile.encoding=UTF-8""#));
        assert!(encoded.contains(r#""delegateBuild":true"#));
        assert_eq!(serde_json::from_str::<MavenSettings>(&encoded).unwrap(), settings);
    }

    #[test]
    fn maven_linkage_defaults_and_round_trips() {
        let old: MavenSettings = serde_json::from_str(r#"{"home":"/opt/maven"}"#).unwrap();
        assert!(old.unlinked_projects.is_empty());
        let settings =
            MavenSettings { unlinked_projects: vec!["pom.xml".into(), "services/api/pom.xml".into()], ..old };
        let encoded = serde_json::to_string(&settings).unwrap();
        assert!(encoded.contains("unlinkedProjects"));
        assert_eq!(serde_json::from_str::<MavenSettings>(&encoded).unwrap(), settings);
    }

    #[test]
    fn daemon_settings_round_trip() {
        // Old settings files predate the daemon fields; `serde(default)` keeps them loadable.
        let old: MavenSettings = serde_json::from_str(r#"{"home":"/opt/maven"}"#).unwrap();
        assert!(!old.daemon && old.mvnd_home.is_empty());
        let settings = MavenSettings { daemon: true, mvnd_home: "/opt/mvnd".into(), ..old };
        let encoded = serde_json::to_string(&settings).unwrap();
        assert!(encoded.contains("\"daemon\":true") && encoded.contains("mvndHome"));
        assert_eq!(serde_json::from_str::<MavenSettings>(&encoded).unwrap(), settings);
    }

    #[test]
    fn thread_count_takes_counts_and_core_multipliers_only() {
        let threads = |t: &str| {
            let m = MavenSettings { threads: t.into(), ..Default::default() };
            m.thread_count().map(str::to_owned)
        };
        // Empty = Maven's default (one thread per module).
        assert_eq!(threads("").as_deref(), None);
        assert_eq!(threads("   ").as_deref(), None);
        // A thread count, and a core multiplier whose fraction may be decimal.
        assert_eq!(threads("4").as_deref(), Some("4"));
        assert_eq!(threads(" 2 ").as_deref(), Some("2"));
        assert_eq!(threads("1C").as_deref(), Some("1C"));
        assert_eq!(threads("2.0C").as_deref(), Some("2.0C"));
        assert_eq!(threads("0.5C").as_deref(), Some("0.5C"));
        // Everything else a `-T` would make every Maven run reject is dropped.
        assert_eq!(threads("abc").as_deref(), None);
        assert_eq!(threads("4x").as_deref(), None);
        assert_eq!(threads("0").as_deref(), None);
        assert_eq!(threads("-4").as_deref(), None);
        assert_eq!(threads("1e3").as_deref(), None);
        assert_eq!(threads("2..5C").as_deref(), None);
    }

    #[test]
    fn maven_profiles_combine_settings_and_tool_window_choices() {
        let settings = MavenSettings { active_profiles: " a, b, ,a ".into(), ..Default::default() };
        assert_eq!(settings.profiles(&["!b".into(), "c".into(), "a".into()]), ["a", "!b", "c"]);
        let settings = MavenSettings { active_profiles: "!a".into(), ..Default::default() };
        assert_eq!(settings.profiles(&["a".into()]), ["!a"]);
        let settings = MavenSettings { active_profiles: "+ci,+slow,+native".into(), ..Default::default() };
        assert_eq!(settings.profiles(&["ci".into(), "!slow".into(), "-native".into()]), ["ci", "!slow", "-native"]);
    }

    #[test]
    fn maven_profiles_and_toolchains_round_trip_and_default_to_empty() {
        let old: MavenSettings = serde_json::from_str(r#"{"home":"/opt/maven"}"#).unwrap();
        assert!(old.toolchains.is_empty() && old.active_profiles.is_empty());
        let settings =
            MavenSettings { toolchains: "config files/toolchains.xml".into(), active_profiles: "a,b,!c".into(), ..old };
        let encoded = serde_json::to_string(&settings).unwrap();
        assert_eq!(serde_json::from_str::<MavenSettings>(&encoded).unwrap(), settings);
    }

    #[test]
    fn thread_count_round_trips_and_defaults_to_empty() {
        // Old settings files predate the thread count; `serde(default)` keeps them loadable.
        let old: MavenSettings = serde_json::from_str(r#"{"home":"/opt/maven"}"#).unwrap();
        assert!(old.threads.is_empty() && old.thread_count().is_none());
        let settings = MavenSettings { threads: "2C".into(), ..old };
        let encoded = serde_json::to_string(&settings).unwrap();
        assert!(encoded.contains("\"threads\":\"2C\""));
        assert_eq!(serde_json::from_str::<MavenSettings>(&encoded).unwrap(), settings);
    }
}

#[cfg(test)]
mod java_settings_tests {
    use super::*;

    #[test]
    fn shared_jdtls_defaults_off_and_round_trips() {
        for old in [r#"{}"#, r#"{"jdk":"/jdk"}"#] {
            let java: JavaSettings = serde_json::from_str(old).unwrap();
            assert!(!java.jdtls_shared);
        }
        for shared in [false, true] {
            let java = JavaSettings { jdtls_shared: shared, ..JavaSettings::default() };
            let json = serde_json::to_value(&java).unwrap();
            assert_eq!(json["jdtlsShared"], serde_json::json!(shared));
            assert_eq!(serde_json::from_value::<JavaSettings>(json).unwrap(), java);
        }
        assert!(serde_json::from_str::<JavaSettings>(r#"{"jdtlsShared":"true"}"#).is_err());
    }
}

#[cfg(test)]
mod go_module_tests {
    use super::*;
    #[test]
    fn old_go_settings_inherit_module_defaults() {
        let old: GoSettings = serde_json::from_str(r#"{"goroot":"/go"}"#).unwrap();
        assert!(old.modules.auto_vendor);
        assert!(old.modules.env.is_empty());
        let configured: GoSettings =
            serde_json::from_str(r#"{"modules":{"autoVendor":false,"env":{"GOPRIVATE":"example.com/private"}}}"#)
                .unwrap();
        assert!(!configured.modules.auto_vendor);
        assert_eq!(configured.modules.env["GOPRIVATE"], "example.com/private");
    }

    #[test]
    fn quick_lists_default_empty_and_round_trip() {
        let old: Settings = serde_json::from_str("{}").unwrap();
        assert!(old.quick_lists.is_empty());
        let parsed: Settings = serde_json::from_str(
            r#"{"quickLists":[{"id":"ql-1","name":"My Tools","description":"Common actions","actions":["editor.formatDocument","-","vcs.commit"]}]}"#,
        )
        .unwrap();
        assert_eq!(
            parsed.quick_lists,
            vec![QuickList {
                id: "ql-1".into(),
                name: "My Tools".into(),
                description: "Common actions".into(),
                actions: vec!["editor.formatDocument".into(), "-".into(), "vcs.commit".into()],
            }]
        );
        let round: Settings = serde_json::from_value(serde_json::to_value(&parsed).unwrap()).unwrap();
        assert_eq!(round.quick_lists, parsed.quick_lists);
    }
}
