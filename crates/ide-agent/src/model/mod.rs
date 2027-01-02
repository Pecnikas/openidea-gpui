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
pub use event::{AgentEvent, AgentReviewFile};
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
    InstallAgentPluginRequest, RemoteSkillFile, SkillScanWarning, SkillScanWarningKind,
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

/// Standard base64 (padding optional); invalid characters are skipped.
pub(crate) fn base64(data: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for b in data.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => continue,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    out
}
