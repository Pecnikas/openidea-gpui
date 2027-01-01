//! Settings › Agents, and the MCP server the IDE offers to agents outside it.

use super::*;

/// Settings › Agents: what the conversation shows and how messages are sent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct AgentSettings {
    /// Context window use.
    pub show_context_usage: bool,
    /// Time the agent spent on the task.
    pub show_work_time: bool,
    /// The account's usage-limit windows (Claude's 5-hour and weekly limits).
    pub show_usage_limits: bool,
    /// What the session has cost so far, as the agent reports it.
    pub show_cost: bool,
    /// Run the statusLine command from Claude Code settings and show its output.
    pub show_claude_status_line: bool,
    /// Streaming text is revealed at a steady pace rather than chunk by chunk.
    pub smooth_text: bool,
    /// Conversations and the composer expand to the full width of the pane instead of staying in a centred column.
    pub fit_window_width: bool,
    /// Chat text follows the interface font (Appearance › Use custom font).
    pub chat_use_ui_font: bool,
    /// Chat text family when it does not follow the interface font.
    pub chat_font_family: String,
    /// Covers characters the chat font lacks.
    pub chat_font_fallback: String,
    pub chat_font_size: u32,
    /// Code in chat follows the built-in code font.
    pub code_use_default_font: bool,
    /// Code family when it does not follow the built-in code font.
    pub code_font_family: String,
    /// Covers characters the code font lacks.
    pub code_font_fallback: String,
    pub code_font_size: u32,
    #[serde(deserialize_with = "or_default")]
    #[specta(type = ThinkingDisplay)]
    pub thinking: ThinkingDisplay,
    #[serde(deserialize_with = "or_default")]
    #[specta(type = ToolCallDisplay)]
    pub tool_calls: ToolCallDisplay,
    /// A tool call's output (a command's, a diff) is shown without opening it.
    pub expand_tool_output: bool,
    #[serde(deserialize_with = "or_default")]
    #[specta(type = SendKey)]
    pub send_with: SendKey,
    /// What sending does while the agent works: queue the message for after the turn, or
    /// send it into the turn.
    #[serde(deserialize_with = "or_default")]
    #[specta(type = WhileRunning)]
    pub while_running: WhileRunning,
    /// Show the open editor file in the composer and include its path with prompts.
    pub attach_open_file: bool,
    /// Whether new tasks start in the agent's mode that approves everything (Claude Code's
    /// bypass permissions, Codex's full access) or in one that asks. User settings only.
    #[serde(deserialize_with = "or_default")]
    #[specta(type = NewTaskApprovals)]
    pub new_task_approvals: NewTaskApprovals,
    /// Highlight an agent's edits in the editor, to undo them piece by piece, in the modes that
    /// approve everything or edit files without asking but ask before commands. User settings only.
    #[serde(deserialize_with = "or_default")]
    #[specta(type = bool)]
    pub review_edits: bool,
    /// List tasks by their last activity instead of when they were created.
    #[serde(deserialize_with = "or_default")]
    #[specta(type = bool)]
    pub sort_tasks_by_updated: bool,
    /// How long an in-flight turn hit by a transient network outage waits and probes for
    /// connectivity before degrading to a manual Resume prompt.
    #[serde(deserialize_with = "or_default")]
    #[specta(type = NetworkRetryWindow)]
    pub network_retry_window: NetworkRetryWindow,
    /// What opening a project does with tasks interrupted when OpenIDEA closed or restarted.
    /// User settings only.
    #[serde(deserialize_with = "or_default")]
    #[specta(type = ResumeInterruptedPolicy)]
    pub resume_interrupted: ResumeInterruptedPolicy,
    /// Warn before closing a local window whose project still has running agent tasks.
    /// User settings only.
    pub confirm_terminate_on_close: bool,
    /// Minutes an idle resumable agent stays alive after its turn before being stopped (at most
    /// 1440); 0 disables automatic idle release (the agent still stops on archive, window close,
    /// or quit). User settings only.
    #[serde(deserialize_with = "agent_idle_release_minutes")]
    pub idle_release_minutes: u32,
    /// Settings new tasks of an agent start with: agent id → option id → value.
    #[serde(deserialize_with = "agent_defaults")]
    #[specta(type = BTreeMap<String, BTreeMap<String, String>>)]
    pub defaults: BTreeMap<String, BTreeMap<String, String>>,
    /// Model IDs typed in for an agent that doesn't list them (relay services): agent id → IDs.
    /// User settings only.
    #[serde(deserialize_with = "or_default")]
    #[specta(type = BTreeMap<String, Vec<String>>)]
    pub custom_models: BTreeMap<String, Vec<String>>,
    /// Agents left out where one is chosen for new work; tasks they already have keep them.
    /// User settings only.
    #[serde(deserialize_with = "or_default")]
    #[specta(type = Vec<String>)]
    pub hidden_providers: Vec<String>,
    /// MCP servers passed to coding agents in `session/new`, `session/load` and `session/fork`,
    /// keyed by server name (`[agents.mcpServers.<name>]`).
    #[serde(deserialize_with = "or_default")]
    #[specta(type = BTreeMap<String, AgentMcpServer>)]
    pub mcp_servers: BTreeMap<String, AgentMcpServer>,
    /// How agent skills may run, keyed by skill name (`[agents.skills.<name>]`); `SKILL.md`
    /// files on disk are never modified.
    #[serde(deserialize_with = "or_default")]
    #[specta(type = BTreeMap<String, AgentSkillPolicy>)]
    pub skills: BTreeMap<String, AgentSkillPolicy>,
    /// Agent memory policies (`[agents.memory]`): cross-session auto-memory mode, built-in
    /// MCP memory bridge, and per-entry modes; tracked files on disk are never modified.
    #[serde(deserialize_with = "or_default")]
    #[specta(type = AgentMemorySettings)]
    pub memory: AgentMemorySettings,
    /// Agent plugin bundle policies (`[agents.plugins]`): registered marketplaces and non-sensitive
    /// config. Enablement lives in each harness's native config; capability consent is stored per machine.
    #[serde(deserialize_with = "or_default")]
    #[specta(type = AgentPluginSettings)]
    pub plugins: AgentPluginSettings,
    /// Scheduled agent automations and headless scheduler host policies (`[agents.automations]`).
    #[serde(deserialize_with = "or_default")]
    #[specta(type = AgentAutomationSettings)]
    pub automations: AgentAutomationSettings,
}

impl Default for AgentSettings {
    fn default() -> Self {
        Self {
            show_context_usage: true,
            show_work_time: true,
            show_usage_limits: true,
            show_cost: false,
            show_claude_status_line: false,
            smooth_text: true,
            fit_window_width: false,
            chat_use_ui_font: true,
            chat_font_family: "Inter".into(),
            chat_font_fallback: String::new(),
            chat_font_size: 13,
            code_use_default_font: true,
            code_font_family: "JetBrains Mono".into(),
            code_font_fallback: String::new(),
            code_font_size: 13,
            thinking: ThinkingDisplay::Auto,
            tool_calls: ToolCallDisplay::Grouped,
            expand_tool_output: false,
            send_with: SendKey::Enter,
            while_running: WhileRunning::Queue,
            attach_open_file: false,
            new_task_approvals: NewTaskApprovals::Bypass,
            review_edits: false,
            sort_tasks_by_updated: false,
            network_retry_window: NetworkRetryWindow::Hour1,
            resume_interrupted: ResumeInterruptedPolicy::Ask,
            confirm_terminate_on_close: true,
            idle_release_minutes: DEFAULT_AGENT_IDLE_RELEASE_MINUTES,
            defaults: BTreeMap::new(),
            custom_models: BTreeMap::new(),
            hidden_providers: Vec::new(),
            mcp_servers: BTreeMap::new(),
            skills: BTreeMap::new(),
            memory: AgentMemorySettings::default(),
            plugins: AgentPluginSettings::default(),
            automations: AgentAutomationSettings::default(),
        }
    }
}

/// Default for [`AgentSettings::idle_release_minutes`]: stop idle resumable agents after 5 minutes.
pub const DEFAULT_AGENT_IDLE_RELEASE_MINUTES: u32 = 5;

/// Upper bound for [`AgentSettings::idle_release_minutes`]: 24 hours (0 disables idle release).
pub const MAX_AGENT_IDLE_RELEASE_MINUTES: u32 = 24 * 60;

/// Duration an idle resumable agent stays alive; `None` when `minutes` is 0 (idle release off).
pub fn agent_idle_release_delay(minutes: u32) -> Option<std::time::Duration> {
    (minutes > 0).then(|| std::time::Duration::from_secs(u64::from(minutes.min(MAX_AGENT_IDLE_RELEASE_MINUTES)) * 60))
}

/// Transport of an MCP server configured in Settings › Agents › MCP Servers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum McpTransport {
    #[default]
    Stdio,
    Http,
    Sse,
}

/// An MCP server passed to coding agents in `session/new`, `session/load` and `session/fork`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct AgentMcpServer {
    #[serde(deserialize_with = "or_default")]
    #[specta(type = McpTransport)]
    pub transport: McpTransport,
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// Agent provider ids this server is enabled for (e.g. `["claude", "codex"]`);
    /// empty means enabled for all agents.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<String>,
}

impl Default for AgentMcpServer {
    fn default() -> Self {
        Self {
            transport: McpTransport::Stdio,
            enabled: true,
            command: None,
            args: Vec::new(),
            env: BTreeMap::new(),
            url: None,
            headers: BTreeMap::new(),
            agents: Vec::new(),
        }
    }
}

/// How an agent skill may run (`[agents.skills.<name>] mode = …`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum AgentSkillMode {
    /// The model decides when to use it.
    #[default]
    Auto,
    /// Only when the user invokes it with `/name`.
    SlashOnly,
    /// Never.
    Off,
}

/// A skill's policy in Settings › Agents › Skills, stored without touching its `SKILL.md`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct AgentSkillPolicy {
    #[serde(deserialize_with = "or_default")]
    #[specta(type = AgentSkillMode)]
    pub mode: AgentSkillMode,
}

impl Default for AgentSkillPolicy {
    fn default() -> Self {
        Self { mode: AgentSkillMode::Auto }
    }
}

/// How an agent instruction, rule, or memory entry may load (`[agents.memory.entries.<id>] mode = …`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum AgentMemoryMode {
    /// Load according to its native rules (always for instructions, matching files for path-scoped rules).
    #[default]
    Auto,
    /// Force-load into every session regardless of path scoping.
    Always,
    /// Exclude from sessions where the harness supports it.
    Off,
}

/// How an agent's automatic cross-session memory runs (`[agents.memory] autoMemory = …`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum AutoMemoryMode {
    /// Leave the agent's own configuration untouched.
    #[default]
    Inherit,
    /// Read past memories and record new ones.
    ReadWrite,
    /// Read past memories without recording new ones.
    ReadOnly,
    /// Neither read nor record cross-session auto-memories.
    Off,
}

/// One memory or instruction entry's policy in Settings › Agents › Memory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct AgentMemoryEntryPolicy {
    #[serde(deserialize_with = "or_default")]
    #[specta(type = AgentMemoryMode)]
    pub mode: AgentMemoryMode,
    /// Agent provider ids this entry applies to; empty means all agents.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<String>,
}

impl Default for AgentMemoryEntryPolicy {
    fn default() -> Self {
        Self { mode: AgentMemoryMode::Auto, agents: Vec::new() }
    }
}

/// Per-provider auto-memory policy (`[agents.memory.providers.<id>]`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct AgentProviderMemoryPolicy {
    #[serde(deserialize_with = "or_default")]
    #[specta(type = AutoMemoryMode)]
    pub auto_memory: AutoMemoryMode,
}

/// Agent memory settings (`[agents.memory]`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct AgentMemorySettings {
    /// Default cross-session auto-memory policy across agents.
    #[serde(deserialize_with = "or_default")]
    #[specta(type = AutoMemoryMode)]
    pub auto_memory: AutoMemoryMode,
    /// Optional per-provider auto-memory overrides (`[agents.memory.providers.<provider>]`).
    #[serde(deserialize_with = "or_default", skip_serializing_if = "BTreeMap::is_empty")]
    #[specta(type = BTreeMap<String, AgentProviderMemoryPolicy>)]
    pub providers: BTreeMap<String, AgentProviderMemoryPolicy>,
    /// Per-entry modes (`[agents.memory.entries.<id>]`).
    #[serde(deserialize_with = "or_default", skip_serializing_if = "BTreeMap::is_empty")]
    #[specta(type = BTreeMap<String, AgentMemoryEntryPolicy>)]
    pub entries: BTreeMap<String, AgentMemoryEntryPolicy>,
}

/// One agent plugin bundle's policy in Settings › Agents › Plugins
/// (`[agents.plugins.entries."<harness>:<plugin>@<marketplace>"]`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct AgentPluginEntryPolicy {
    /// Non-sensitive `userConfig` / `variables` key-value pairs; sensitive values live in OS Keychain.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub config: BTreeMap<String, String>,
}

/// Agent plugin bundle settings (`[agents.plugins]`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct AgentPluginSettings {
    /// Registered plugin marketplaces (`owner/repo[#ref]`, GitHub URL, or local directory/manifest path).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marketplaces: Vec<String>,
    /// Per-plugin non-sensitive native option hints, keyed by `<harness>:<plugin>@<marketplace>`.
    #[serde(deserialize_with = "or_default", skip_serializing_if = "BTreeMap::is_empty")]
    #[specta(type = BTreeMap<String, AgentPluginEntryPolicy>)]
    pub entries: BTreeMap<String, AgentPluginEntryPolicy>,
}

/// When OpenIDEA holds an OS idle-sleep assertion during active automation turns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum AutomationPreventSleep {
    /// Prevent idle sleep while plugged into AC power.
    #[default]
    Ac,
    /// Prevent idle sleep whenever an automated turn is running.
    Always,
    /// Never hold an idle-sleep assertion.
    Never,
}

/// What the scheduler does when one or more scheduled occurrences fell due while asleep or offline.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum AutomationMisfirePolicy {
    /// Coalesce all missed occurrences into at most one catch-up run once awake and online.
    #[default]
    RunOnce,
    /// Skip missed occurrences and advance to the next future slot.
    Skip,
}

/// Agent automation and headless scheduler settings (`[agents.automations]`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct AgentAutomationSettings {
    /// Automatically register the headless login/boot scheduler service while at least one
    /// automation is enabled, and unregister it when none remain enabled.
    pub auto_start_service: bool,
    /// Keep the local OpenIDEA host alive in the background when windows close while local
    /// automations are enabled.
    pub keep_alive_in_background: bool,
    /// Prevent system idle sleep while an automated turn is running.
    #[serde(deserialize_with = "or_default")]
    #[specta(type = AutomationPreventSleep)]
    pub prevent_sleep: AutomationPreventSleep,
    /// Default policy for scheduled occurrences missed during sleep, offline downtime, or reboot.
    #[serde(deserialize_with = "or_default")]
    #[specta(type = AutomationMisfirePolicy)]
    pub misfire_policy: AutomationMisfirePolicy,
    /// Keep `openidea-server --daemon` alive across disconnects while the remote host has
    /// enabled scheduled automations.
    pub keep_remote_daemon_alive: bool,
    /// Automatically remove temporary automation worktrees when a run finishes with zero diff
    /// and zero commits.
    pub auto_clean_worktrees: bool,
    /// Maximum retained non-clean automation worktrees per automation before pruning oldest
    /// finished ones.
    pub max_dirty_worktrees: u32,
}

impl Default for AgentAutomationSettings {
    fn default() -> Self {
        Self {
            auto_start_service: false,
            keep_alive_in_background: true,
            prevent_sleep: AutomationPreventSleep::Ac,
            misfire_policy: AutomationMisfirePolicy::RunOnce,
            keep_remote_daemon_alive: true,
            auto_clean_worktrees: true,
            max_dirty_worktrees: 5,
        }
    }
}

/// A value that is not a number of minutes reads as the default, never as 0 (idle release off).
fn agent_idle_release_minutes<'de, D>(d: D) -> Result<u32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(serde_json::from_value(serde_json::Value::deserialize(d)?).unwrap_or(DEFAULT_AGENT_IDLE_RELEASE_MINUTES))
}

/// [`AgentSettings::defaults`], keeping only the text values of each agent's table.
fn agent_defaults<'de, D>(d: D) -> Result<BTreeMap<String, BTreeMap<String, String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let serde_json::Value::Object(agents) = serde_json::Value::deserialize(d)? else { return Ok(BTreeMap::new()) };
    Ok(agents
        .into_iter()
        .filter_map(|(agent, options)| match options {
            serde_json::Value::Object(options) => Some((
                agent,
                options
                    .into_iter()
                    .filter_map(|(k, v)| match v {
                        serde_json::Value::String(v) => Some((k, v)),
                        _ => None,
                    })
                    .collect(),
            )),
            _ => None,
        })
        .collect())
}

/// How the agent's reasoning shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ThinkingDisplay {
    /// Open while it streams, folded once it ends.
    #[default]
    Auto,
    Expanded,
    Collapsed,
}

/// How tool calls between messages show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ToolCallDisplay {
    /// A run of calls is one line saying what they did ("Read 4 files · Edited 2 files").
    #[default]
    Grouped,
    /// Each call on its own line.
    Each,
}

/// The key that sends a message; the other one starts a new line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum SendKey {
    #[default]
    Enter,
    ModEnter,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum WhileRunning {
    #[default]
    Queue,
    Steer,
}

/// The approvals new agent tasks start with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum NewTaskApprovals {
    /// The agent's mode that approves everything without asking, when it has one.
    #[default]
    Bypass,
    /// A mode in which the agent asks before edits and commands.
    Ask,
}

/// Default auto-retry window for transient network outages during an active agent turn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub enum NetworkRetryWindow {
    #[serde(rename = "off")]
    Off,
    #[serde(rename = "15m")]
    Minutes15,
    #[default]
    #[serde(rename = "1h")]
    Hour1,
    #[serde(rename = "4h")]
    Hours4,
    #[serde(rename = "24h")]
    Hours24,
}

impl NetworkRetryWindow {
    pub fn minutes(self) -> u32 {
        match self {
            Self::Off => 0,
            Self::Minutes15 => 15,
            Self::Hour1 => 60,
            Self::Hours4 => 240,
            Self::Hours24 => 1440,
        }
    }
}

/// How interrupted agent tasks are handled when a project reopens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ResumeInterruptedPolicy {
    /// Show Interrupted markers, banner and balloon; wait for the user to click Resume.
    #[default]
    Ask,
    /// Auto-resume tasks interrupted by an IDE restart or backend upgrade within 15 minutes.
    Restart,
    /// Auto-resume tasks interrupted by close, quit or restart within the session recovery window.
    Window,
    /// Settle quietly to Ready with no Interrupted markers or balloons.
    Off,
}

/// Which built-in IDE tools the MCP server exposes before per-tool `disabled_tools` overrides.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum McpToolProfile {
    /// Expose all built-in IDE tools (default).
    #[default]
    All,
    /// Expose IDE-exclusive tools (code insight, diagnostics, refactoring, editors, run/debug,
    /// dev containers, HTTP client, automations, plugins) and omit tools that duplicate
    /// an agent's built-in file, text-search, shell, and Git CLI tools.
    IdeOnly,
}

/// Which folders without an open window the MCP server still serves tools for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum McpBackgroundProjects {
    /// Only projects open in a window.
    #[default]
    Off,
    /// Also folders the user trusts: trusted projects, recent projects and the repositories inside
    /// trusted locations.
    Trusted,
    /// Only the folders in [`McpServerSettings::background_project_paths`] (and below them).
    Listed,
}

/// Agents › MCP Server: agents use the IDE's built-in tools.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct McpServerSettings {
    /// Tool names hidden from all clients and refused on invocation. IDE-wide only.
    pub disabled_tools: Vec<String>,
    /// Preset controlling whether built-in IDE tools that overlap with CLI agent tools are exposed.
    /// Read from the IDE's own settings only, never a project's.
    #[serde(deserialize_with = "or_default")]
    #[specta(type = McpToolProfile)]
    pub tool_profile: McpToolProfile,
    /// Omit tool groups whose backing features are absent from the project (Dev Containers without
    /// a `devcontainer.json`, HTTP Client without `.http`/`.rest` files). Read from the IDE's own
    /// settings only.
    pub contextual_tools: bool,
    /// Serve the tools on [`Self::address`] while the IDE runs.
    pub enabled: bool,
    /// Run the tools that change the project or start processes without asking first
    /// (IDEA's brave mode). Read from the IDE's own settings only, never a project's.
    pub run_without_confirmation: bool,
    /// Finished agent tabs (`run_command`) the Run tool window shows; older ones are archived.
    pub agent_tab_limit: u32,
    /// Archived agent tabs kept; older ones are closed.
    pub agent_archive_limit: u32,
    /// The IP address to listen on: `127.0.0.1` (this computer only, the default), another
    /// address of this computer, or `0.0.0.0` / `::` for every address.
    pub address: String,
    /// Listen on [`Self::port`] in every run, rather than a free port each time, so HTTP clients and
    /// port forwards keep working after a restart.
    pub fixed_port: bool,
    /// The port of [`Self::fixed_port`].
    pub port: u16,
    /// Keep the bearer token across runs (in the app data, readable by this user only) rather than
    /// make a new one each run.
    pub fixed_token: bool,
    /// Serve tools for folders that have no open window (see [`McpBackgroundProjects`]); the
    /// project loads when an agent first asks for it.
    #[serde(deserialize_with = "or_default")]
    #[specta(type = McpBackgroundProjects)]
    pub background_projects: McpBackgroundProjects,
    /// The folders [`McpBackgroundProjects::Listed`] serves, and the ones `Trusted` serves even
    /// when untrusted.
    #[serde(deserialize_with = "or_default")]
    #[specta(type = Vec<String>)]
    pub background_project_paths: Vec<String>,
    /// Minutes a background project may go without a tool call before it is unloaded, at most
    /// 1440; 0 keeps it until the IDE quits.
    pub background_idle_minutes: u32,
    /// Background projects loaded at once, 1 to 32; the least recently used one makes room.
    pub background_project_limit: u32,
}

/// The default of [`McpServerSettings::port`].
pub const DEFAULT_MCP_PORT: u16 = 26371;

/// The default of [`McpServerSettings::address`]: this computer only.
pub const DEFAULT_MCP_ADDRESS: &str = "127.0.0.1";

impl Default for McpServerSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            run_without_confirmation: false,
            disabled_tools: Vec::new(),
            tool_profile: McpToolProfile::All,
            contextual_tools: false,
            agent_tab_limit: 1,
            agent_archive_limit: 999,
            address: DEFAULT_MCP_ADDRESS.to_owned(),
            fixed_port: true,
            port: DEFAULT_MCP_PORT,
            fixed_token: false,
            background_projects: McpBackgroundProjects::Off,
            background_project_paths: Vec::new(),
            background_idle_minutes: 30,
            background_project_limit: 8,
        }
    }
}
