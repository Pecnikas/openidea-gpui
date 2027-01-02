//! What agents are extended with: MCP servers, skills, plugins and memories.

pub mod mcp;
pub mod memory;
pub mod plugins;
pub mod skill_installer;
pub mod skills;

/// Folders of a monorepo not searched for skills, plugins and memories. Other hidden folders are: agents keep theirs
/// in them.
const SKIP_MONOREPO_DIRS: &[&str] =
    &["node_modules", "target", "dist", "build", "out", "vendor", "coverage", ".git", ".openidea", ".idea"];
