//! IPC types: tasks, their timeline entries and the events streamed to the UI.

pub(crate) mod entry;
mod event;
mod mcp;
mod memory;
mod plugin;
pub(crate) mod provider;
pub(crate) mod session;
mod skill;
pub(crate) mod task;

pub use entry::{
    AgentCompaction, AgentDiffPreview, AgentEntry, AgentForm, AgentFormField, AgentFormFieldKind, AgentFormOption,
    AgentImage, AgentPermissionOption, AgentPlanItem, AgentQuestion, AgentQuestionOption, AgentSubagentContext,
    AgentSubagentStatus, AgentToolDiff,
};
pub use event::AgentEvent;
pub use ide_core::settings::{
    AgentMcpServer, AgentMemoryEntryPolicy, AgentMemoryMode, AgentMemorySettings, AgentPluginEntryPolicy,
    AgentPluginSettings, AgentProviderMemoryPolicy, AgentSkillMode, AgentSkillPolicy, AutoMemoryMode, McpTransport,
};
pub use mcp::{
    McpDiscoveredServer, McpExternalSource, McpImportSelection, McpKeyValue, McpProbeResult, McpScope, McpServer,
    McpServerInput, McpToolSummary,
};
pub use memory::{
    AgentAutoMemoryStatus, AgentMemoryCatalog, AgentMemoryCreateTarget, AgentMemoryEntry, AgentMemoryKind,
    AgentMemoryOrigin, AgentMemoryOverrides, AgentMemorySource, AgentMemoryState, CreateAgentMemoryInput,
    PromoteAgentMemoryInput,
};
pub use plugin::{
    AgentMarketplaceBrowseResult, AgentMarketplaceCandidate, AgentMarketplaceInfo, AgentPlugin,
    AgentPluginCapabilities, AgentPluginCatalog, AgentPluginConfigField, AgentPluginConfigFieldKind, AgentPluginFormat,
    AgentPluginInstallTarget, AgentPluginOrigin, AgentPluginPreview, AgentPluginSource, AgentPluginState,
    InstallAgentPluginRequest,
};
pub use provider::{
    AcpImportOutcome, AgentCommandReadOnlyReason, AgentExecutable, AgentExecutables, AgentLoginEvent, AgentProbe,
    AgentProvider, AgentSource, ClaudeAuthStatus, CopilotAuthStatus, CustomAgentInput, GhAuthAccount,
};
pub use session::{
    AgentBackgroundOutput, AgentBackgroundTask, AgentCommand, AgentCommandChoice, AgentCommandSource,
    AgentConfigOption, AgentConfigValue, AgentConfigVia, AgentContextCategory, AgentContextUsage, AgentCost,
    AgentLimit, AgentModelCatalog, AgentModelPricing, AgentRetry, AgentTokenPricing, AgentTokens, AgentUsage,
};
pub use skill::{AgentSkill, AgentSkillOrigin, AgentSkillSource, AgentSkillState};
pub use task::{
    AgentAcceptOutcome, AgentAcceptSkipped, AgentAttentionReason, AgentCapabilities, AgentChange, AgentChanges,
    AgentChangesView, AgentCommit, AgentConfigChoice, AgentInterrupted, AgentPrompt, AgentQueued, AgentRecoveryReport,
    AgentSessionStats, AgentShutdownReason, AgentStatus, AgentTask, AgentToolStatus, AgentTurnSummary, EditorContext,
    ExpiredCheckpoints, InterruptionReason, Isolation, NewAgentTask, ScheduledTurnMeta,
};
