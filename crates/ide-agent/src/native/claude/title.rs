//! Titles and usage read beside the conversation.

use super::{Session, history};
use crate::native::claude::translate::Update;
use serde_json::{Value, json};
use std::sync::Arc;

impl Session {
    /// Sends what the context holds after a compaction that didn't report it, as Claude Code
    /// counts it (`get_context_usage`); until then the meter would show the count from before.
    pub(super) fn refresh_usage(self: &Arc<Self>) {
        let me = self.clone();
        tokio::spawn(async move {
            let Some(proc) = me.st.lock().proc.clone() else { return };
            let usage = match proc.control(json!({ "subtype": "get_context_usage" })).await {
                Ok(usage) => usage,
                Err(e) => {
                    tracing::debug!("reading claude context usage after compaction: {e}");
                    return;
                }
            };
            let n = |k: &str| usage.get(k).and_then(Value::as_u64);
            let (Some(used), Some(size)) = (n("totalTokens"), n("maxTokens").filter(|m| *m > 0)) else { return };
            let updates = {
                let mut st = me.st.lock();
                let usage = st.tr.on_context_usage(used, size);
                std::iter::once(usage).chain(st.tr.on_compacted_usage(used)).collect()
            };
            if let Some(shim) = me.shim() {
                shim.notify(updates);
            }
        });
    }

    /// Sends the session's title once it has one: the one in its transcript, or else one
    /// Claude Code is asked for, as it titles no session run the way the Agent SDK runs it.
    /// Without a title the next turn tries again.
    pub(super) fn read_title(self: &Arc<Self>) {
        let me = self.clone();
        tokio::spawn(async move {
            let reader = me.clone();
            let entries = tokio::task::spawn_blocking(move || transcript_entries(&reader)).await.ok().flatten();
            let mut title = entries.as_deref().and_then(history::title);
            if title.is_none()
                && let Some(source) = entries.as_deref().and_then(history::title_source)
            {
                title = me.generate_title(source).await;
            }
            {
                let mut st = me.st.lock();
                st.titling = false;
                if title.is_none() {
                    return;
                }
                st.titled = true;
            }
            if let (Some(title), Some(shim)) = (title, me.shim()) {
                shim.notify(vec![Update {
                    session: me.id.clone(),
                    update: json!({ "sessionUpdate": "session_info_update", "title": title }),
                }]);
            }
        });
    }

    /// A title Claude Code generates from `source`, also written to the transcript.
    async fn generate_title(&self, source: String) -> Option<String> {
        let proc = self.st.lock().proc.clone()?;
        let request = json!({ "subtype": "generate_session_title", "description": source, "persist": true });
        match proc.control(request).await {
            Ok(r) => r.get("title").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned),
            Err(e) => {
                tracing::debug!("generating a claude session title: {e}");
                None
            }
        }
    }
}

/// The title in a session's transcript (or that of the session it continues).
pub(super) fn chain_title(session: &Session) -> Option<String> {
    history::title(&transcript_entries(session)?)
}

fn transcript_entries(session: &Session) -> Option<Vec<Value>> {
    let shim = session.shim()?;
    let path = shim.transcript(&session.cwd, &session.id).filter(|p| p.exists())?;
    history::read(&path).ok()
}
