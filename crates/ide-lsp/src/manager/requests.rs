//! The path of one request: the targets that can answer, the time limit, retries and cancellation.

use crate::*;

/// Whether `e` is a request that got no answer in time (see `rpc_err`).
pub(crate) fn is_timeout(e: &IdeError) -> bool {
    e.kind == ErrorKind::Protocol && e.message.ends_with(TIMED_OUT)
}

const TIMED_OUT: &str = " timed out";

pub(crate) fn rpc_err(server: &str, method: &str, e: RpcError) -> IdeError {
    match e {
        RpcError::Cancelled => IdeError::cancelled(),
        RpcError::Server { code, .. } if code == ide_jsonrpc::codes::CONTENT_MODIFIED => IdeError::cancelled(),
        RpcError::Closed => IdeError::unavailable(format!("{server} is not running")),
        RpcError::Timeout => IdeError::new(ErrorKind::Protocol, format!("{server}: {method}{TIMED_OUT}")),
        RpcError::Server { message, .. } => IdeError::new(ErrorKind::Protocol, format!("{server}: {message}")),
        RpcError::Protocol(m) => IdeError::new(ErrorKind::Protocol, format!("{server}: {m}")),
    }
}

pub(crate) fn unsupported(servers: &[Arc<Server>], feature: &str) -> IdeError {
    let running: Vec<&str> = servers.iter().filter(|s| s.running().is_some()).map(|s| s.name.as_str()).collect();
    if running.is_empty() {
        IdeError::unavailable(format!("no running language server supports {feature}"))
    } else {
        let servers = running.join(", ");
        IdeError::unavailable(format!("{servers} doesn't support {feature}"))
    }
}

/// How a virtual document's content was decoded, and whether it can be
/// re-decoded ("Reload with Encoding").
pub(crate) struct Decoding {
    pub(crate) encoding: String,
    pub(crate) has_bom: bool,
    pub(crate) can_reload: bool,
}

/// How often a semantic tokens, inlay hints or code lens request the server withdrew
/// (`ContentModified`) is asked again, and the pause between.
const STALE_RETRIES: u32 = 2;

pub(crate) const STALE_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(150);

impl LspManager {
    pub(crate) fn conv(&self, enc: Encoding) -> Conv<'_> {
        Conv::new(enc, move |p: &Path| self.text_for_path(p))
            .with_injections(move |loc| self.map_injected_location(loc), move |edit| self.map_injected_edit(edit))
    }

    pub(crate) fn snapshot(&self, doc: DocId) -> IdeResult<DocSnap> {
        let docs = self.docs.lock();
        let d = docs.get(&doc).ok_or_else(|| IdeError::not_found(format!("{doc} is not open")))?;
        // A cell is asked only of the servers its notebook is open on (those that sync notebooks).
        let servers = d
            .servers
            .iter()
            .filter(|a| {
                d.notebook.is_none()
                    || a.opened_gen.is_some_and(|g| a.server.running().is_some_and(|run| run.generation == g))
            })
            .map(|a| a.server.clone())
            .collect();
        Ok(DocSnap {
            version: d.version,
            path: d.path.clone(),
            uri: d.uri.clone(),
            language: d.language.clone(),
            text: d.text.clone(),
            servers,
            opened: d.opened,
            changed: d.changed,
        })
    }

    pub(crate) async fn ready_targets(
        &self,
        servers: &[Arc<Server>],
        pred: impl Fn(&ServerCaps) -> bool,
    ) -> Vec<Target> {
        self.targets_for(servers, None, pred).await
    }

    /// [`Self::ready_targets`] for a request about `snap`'s document, with the capabilities
    /// registered for that document ([`ServerCaps::for_document`]).
    pub(crate) async fn doc_ready_targets(
        &self,
        snap: &DocSnap,
        servers: &[Arc<Server>],
        pred: impl Fn(&ServerCaps) -> bool,
    ) -> Vec<Target> {
        self.targets_for(servers, Some((&snap.language, snap.path.as_path())), pred).await
    }

    /// [`Self::doc_ready_targets`] without waiting for a server that is still starting.
    pub(crate) fn doc_ready_now_targets(
        &self,
        snap: &DocSnap,
        servers: &[Arc<Server>],
        pred: impl Fn(&ServerCaps) -> bool,
    ) -> Vec<Target> {
        let doc = Some((&snap.language, snap.path.as_path()));
        servers.iter().filter_map(|s| Self::matching_target(s, s.running()?, doc, &pred)).collect()
    }

    pub(crate) async fn targets_for(
        &self,
        servers: &[Arc<Server>],
        doc: Option<(&LanguageId, &Path)>,
        pred: impl Fn(&ServerCaps) -> bool,
    ) -> Vec<Target> {
        let ready = join_all(servers.iter().map(|s| s.wait_ready(START_WAIT))).await;
        servers.iter().zip(ready).filter_map(|(s, run)| Self::matching_target(s, run?, doc, &pred)).collect()
    }

    /// [`Self::targets_for`] for popups at the caret, which the user asks for again with the next
    /// key or pointer move: a server still starting [`READY_GRACE`] after the first match is left
    /// out. Requests whose result stays or is applied (usages, rename, symbols) need every server.
    pub(crate) async fn popup_targets_for(
        &self,
        servers: &[Arc<Server>],
        doc: Option<(&LanguageId, &Path)>,
        pred: impl Fn(&ServerCaps) -> bool,
    ) -> Vec<Target> {
        let mut waits: futures::stream::FuturesUnordered<_> = servers
            .iter()
            .enumerate()
            .map(|(index, server)| async move { (index, server.wait_ready(START_WAIT).await) })
            .collect();
        let mut found: Vec<(usize, Target)> = Vec::new();
        let mut deadline: Option<tokio::time::Instant> = None;
        loop {
            let next = match deadline {
                Some(deadline) => match tokio::time::timeout_at(deadline, waits.next()).await {
                    Ok(next) => next,
                    Err(_) => break,
                },
                None => waits.next().await,
            };
            let Some((index, run)) = next else { break };
            let Some(run) = run else { continue };
            let Some(target) = Self::matching_target(&servers[index], run, doc, &pred) else { continue };
            found.push((index, target));
            if deadline.is_none() {
                deadline = Some(tokio::time::Instant::now() + READY_GRACE);
            }
        }
        found.sort_by_key(|(index, _)| *index);
        found.into_iter().map(|(_, target)| target).collect()
    }

    /// `server`'s instance `run` when its capabilities (those for `doc`, if it registered some) match `pred`.
    pub(crate) fn matching_target(
        server: &Arc<Server>,
        run: Running,
        doc: Option<(&LanguageId, &Path)>,
        pred: impl Fn(&ServerCaps) -> bool,
    ) -> Option<Target> {
        let doc_caps =
            doc.and_then(|(language, path)| run.caps.read().for_document(language.as_str(), path)).map(Arc::new);
        let ok = match &doc_caps {
            Some(caps) => pred(caps),
            None => pred(&run.caps.read()),
        };
        ok.then(|| Target { server: server.clone(), run, doc_caps })
    }

    pub(crate) async fn doc_targets(
        &self,
        doc: DocId,
        feature: &str,
        pred: impl Fn(&ServerCaps) -> bool,
    ) -> IdeResult<(DocSnap, Vec<Target>)> {
        let snap = self.snapshot(doc)?;
        let targets = self.doc_ready_targets(&snap, &snap.servers, pred).await;
        if targets.is_empty() {
            return Err(unsupported(&snap.servers, feature));
        }
        Ok((snap, targets))
    }

    /// [`Self::doc_targets`] for a popup at the caret ([`Self::popup_targets_for`]).
    pub(crate) async fn popup_targets(
        &self,
        doc: DocId,
        feature: &str,
        pred: impl Fn(&ServerCaps) -> bool,
    ) -> IdeResult<(DocSnap, Vec<Target>)> {
        let snap = self.snapshot(doc)?;
        let about = Some((&snap.language, snap.path.as_path()));
        let targets = self.popup_targets_for(&snap.servers, about, pred).await;
        if targets.is_empty() {
            return Err(unsupported(&snap.servers, feature));
        }
        Ok((snap, targets))
    }

    pub(crate) async fn call<P: Serialize, R: DeserializeOwned>(
        &self,
        t: &Target,
        method: &str,
        params: P,
        cancel: Option<&CancellationToken>,
        timeout: Duration,
    ) -> IdeResult<R> {
        self.call_as(t, method, method, params, cancel, timeout).await
    }

    /// [`Self::call`] with the method named `label` in the LSP Console: a plugin picks its own method
    /// string, which must not reach the trace.
    pub(crate) async fn call_as<P: Serialize, R: DeserializeOwned>(
        &self,
        t: &Target,
        method: &str,
        label: &str,
        params: P,
        cancel: Option<&CancellationToken>,
        timeout: Duration,
    ) -> IdeResult<R> {
        let params = serde_json::to_value(params).map_err(|e| IdeError::internal(e.to_string()))?;
        let read = |value| serde_json::from_value(value).map_err(|e| RpcError::Protocol(format!("{method}: {e}")));
        self.request(t, (method, label), params, cancel, timeout, read).await
    }

    /// [`Self::call`] for an answer that is used as the JSON it is.
    pub(crate) async fn call_value(
        &self,
        t: &Target,
        method: &str,
        params: Value,
        cancel: Option<&CancellationToken>,
        timeout: Duration,
    ) -> IdeResult<Value> {
        self.request(t, (method, method), params, cancel, timeout, Ok).await
    }

    /// `read` makes the answer of it, within the time and the trace of the request.
    pub(crate) async fn request<R>(
        &self,
        t: &Target,
        (method, label): (&str, &str),
        mut params: Value,
        cancel: Option<&CancellationToken>,
        timeout: Duration,
        read: impl FnOnce(Value) -> Result<R, RpcError>,
    ) -> IdeResult<R> {
        // Both accept an optional client work-done token. Servers may report on it even when the provider is advertised
        // as `true`. Without one basedpyright makes a token of its own for every search, which looks like work on the
        // project: the editor counts the usages again when that ends, and so without end.
        let progress = matches!(method, "textDocument/implementation" | "textDocument/references")
            .then(|| t.server.track_request_progress(t.run.generation, self.sink(), cancel));
        let cancel = if let Some(progress) = &progress {
            params["workDoneToken"] = json!(progress.wire_token());
            Some(progress.cancel.clone())
        } else {
            cancel.cloned()
        };
        let stamp = self.injected_request_stamp(&params);
        // A request cancelled before it is sent never reaches the server: no row.
        let traced = !cancel.as_ref().is_some_and(|c| c.is_cancelled());
        let fut = async {
            let mut value = t.run.peer.request::<Value, Value>(method, params, cancel).await?;
            virtual_doc::normalize_uris(&mut value);
            convert::clamp_positions(&mut value);
            read(value)
        };
        let result = match t.run.trace.timed_if(traced, label, timeout, fut).await {
            Ok(r) => r.map_err(|e| rpc_err(&t.server.name, method, e)),
            Err(_) => Err(rpc_err(&t.server.name, method, RpcError::Timeout)),
        };
        if let Some((doc, version)) = stamp {
            self.check_injected_request(doc, version)?;
        }
        result
    }

    pub(crate) async fn call_value_retrying(
        &self,
        t: &Target,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> IdeResult<Value> {
        let mut attempt = 0;
        loop {
            match self.call_value(t, method, params.clone(), None, timeout).await {
                Err(e) if e.kind == ErrorKind::Cancelled && attempt < STALE_RETRIES => {
                    attempt += 1;
                    tokio::time::sleep(STALE_RETRY_DELAY).await;
                }
                result => return result,
            }
        }
    }

    /// [`Self::call`], asked again when the server withdrew the answer because the text changed
    /// (`ContentModified`, which arrives as a cancellation as no cancel token is passed).
    /// The client advertises `retryOnContentModified` for the methods that use it.
    pub(crate) async fn call_retrying<P: Serialize + Clone, R: DeserializeOwned>(
        &self,
        t: &Target,
        method: &str,
        params: P,
        timeout: Duration,
    ) -> IdeResult<R> {
        let mut attempt = 0;
        loop {
            match self.call(t, method, params.clone(), None, timeout).await {
                Err(e) if e.kind == ErrorKind::Cancelled && attempt < STALE_RETRIES => {
                    attempt += 1;
                    tokio::time::sleep(STALE_RETRY_DELAY).await;
                }
                result => return result,
            }
        }
    }
}

#[cfg(test)]
mod timeout_tests {
    use super::*;

    #[test]
    fn a_request_without_an_answer_in_time_is_a_timeout() {
        assert!(is_timeout(&rpc_err("jdtls", "workspace/executeCommand", RpcError::Timeout)));
        assert!(!is_timeout(&rpc_err("jdtls", "workspace/executeCommand", RpcError::Protocol("bad".into()))));
        assert!(!is_timeout(&rpc_err("jdtls", "workspace/executeCommand", RpcError::Cancelled)));
        assert!(!is_timeout(&IdeError::new(ErrorKind::Protocol, "jdtls: NoSuchMethodError")));
    }
}
