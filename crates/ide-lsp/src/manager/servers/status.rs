//! What the status bar and the LSP Console show.

use crate::*;

impl LspManager {
    /// Emits every server's current diagnostics again: a UI that (re)loaded
    /// after they were published has missed those events.
    pub fn resend_diagnostics(&self) {
        let servers: Vec<Arc<Server>> = self.servers.lock().clone();
        for server in servers {
            self.resend_server_diagnostics(&server);
        }
    }

    pub(crate) fn resend_server_diagnostics(&self, server: &Arc<Server>) {
        let encoding = server.running().map(|r| r.caps.read().encoding).unwrap_or_default();
        for (path, items) in server.diagnostics_by_path() {
            self.emit_diagnostics(server, path, items, encoding);
        }
    }

    /// Delay notifications of `server`'s current generation until the returned hold is opened.
    #[doc(hidden)]
    pub fn hold_notifications(&self, server: ide_core::ServerId) -> Option<Arc<NotificationHold>> {
        let server = self.servers.lock().iter().find(|s| s.id == server).cloned()?;
        Some(server.hold_notifications())
    }

    pub fn servers(&self) -> Vec<ServerInfo> {
        self.server_infos(|_| true)
    }

    /// The servers something has needed so far, also those that are down again or failed to start.
    pub fn used_servers(&self) -> Vec<ServerInfo> {
        self.server_infos(|s| s.generation() > 0)
    }

    fn server_infos(&self, listed: impl Fn(&Server) -> bool) -> Vec<ServerInfo> {
        self.servers
            .lock()
            .iter()
            .filter(|s| listed(s))
            .map(|s| ServerInfo {
                id: s.id,
                name: s.name.clone(),
                root: s.root.clone().into(),
                languages: s.languages(),
                status: s.status(),
                pid: s.running().and_then(|r| r.peer.pid()),
                label: s.display_name(),
            })
            .collect()
    }

    fn server_by_id(&self, server: ide_core::ServerId) -> IdeResult<Arc<Server>> {
        self.servers
            .lock()
            .iter()
            .find(|s| s.id == server)
            .cloned()
            .ok_or_else(|| IdeError::not_found(format!("unknown language server {server}")))
    }

    pub fn trace(&self, server: ide_core::ServerId) -> IdeResult<trace::LspTrace> {
        Ok(self.server_by_id(server)?.trace.snapshot())
    }

    pub fn set_trace(&self, server: ide_core::ServerId, enabled: bool) -> IdeResult<()> {
        self.server_by_id(server)?.set_trace(enabled);
        Ok(())
    }

    pub fn clear_trace(&self, server: ide_core::ServerId) -> IdeResult<()> {
        self.server_by_id(server)?.trace.clear();
        Ok(())
    }

    /// Servers associated with this open document, including ones still starting or stopped.
    pub fn document_servers(&self, doc: DocId) -> Vec<ide_core::ServerId> {
        self.docs.lock().get(&doc).map(|d| d.servers.iter().map(|a| a.server.id).collect()).unwrap_or_default()
    }
}
