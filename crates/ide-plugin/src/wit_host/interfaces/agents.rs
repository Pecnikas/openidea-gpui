//! `extensions`, `mcp` and `agents`.

use crate::wit_host::*;

impl bindings::openidea::plugin::extensions::Host for StoreData {
    fn contributions(&mut self, point: String) -> Fallible<Vec<bindings::openidea::plugin::extensions::Contribution>> {
        Ok(self
            .host
            .extension_contributions(&clip(point, 128))
            .map(|list| {
                list.into_iter()
                    .map(|(plugin, data)| bindings::openidea::plugin::extensions::Contribution { plugin, data })
                    .collect()
            })
            .map_err(to_wit))
    }
}

impl bindings::openidea::plugin::mcp::Host for StoreData {
    fn tools_changed(&mut self) -> wasmtime::Result<()> {
        if !self.checking_visibility {
            self.host.mcp_tools_changed();
        }
        Ok(())
    }

    fn stdio_command(&mut self) -> wasmtime::Result<Option<Vec<String>>> {
        Ok(self.client().and_then(|client| self.host.mcp_stdio_command(client)))
    }
}

impl bindings::openidea::plugin::agents::Host for StoreData {
    fn fork_session(&mut self, agent: String, session_id: String, cwd: String) -> Fallible<String> {
        if let Err(e) = self.require(Capability::Agents) {
            return Ok(Err(e));
        }
        if let Err(e) = self.require_window() {
            return Ok(Err(e));
        }
        let client = self.invocation.client.clone().unwrap_or_default();
        Ok(self.host.fork_agent_session(&client, &agent, &session_id, Path::new(&cwd)).map_err(to_wit))
    }
    fn start_task(&mut self, task: bindings::openidea::plugin::agents::NewTask) -> Fallible<String> {
        if let Err(e) = self.host.require_api("agents.start-task", 21) {
            return Ok(Err(to_wit(e)));
        }
        if let Err(e) = self.require(Capability::Agents) {
            return Ok(Err(e));
        }
        if let Err(e) = self.require_window() {
            return Ok(Err(e));
        }
        let client = self.invocation.client.clone().unwrap_or_default();
        let fork = task.fork.as_ref().map(|f| (f.session_id.as_str(), Path::new(&f.cwd)));
        Ok(self.host.start_agent_task(&client, &task.provider, &task.prompt, fork).map_err(to_wit))
    }
    fn usage_limits(&mut self, provider: String) -> Fallible<Vec<bindings::openidea::plugin::agents::UsageLimit>> {
        if let Err(e) = self.host.require_api("agents.usage-limits", 24) {
            return Ok(Err(to_wit(e)));
        }
        if let Err(e) = self.require(Capability::AgentsLimits) {
            return Ok(Err(e));
        }
        if provider.trim().is_empty() {
            return Ok(Err(wit::Error::Invalid("provider must not be empty".into())));
        }
        Ok(self
            .host
            .agent_usage_limits(self.invocation.client.as_deref(), provider.trim())
            .map(|limits| {
                limits
                    .into_iter()
                    .map(|limit| bindings::openidea::plugin::agents::UsageLimit {
                        window: limit.window,
                        used_percent: limit.used_percent,
                        resets_ms: limit.resets_ms,
                    })
                    .collect()
            })
            .map_err(to_wit))
    }
}
