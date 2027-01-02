//! `net` and `secrets`: HTTP, WebSockets and stored credentials.

use crate::wit_host::*;

pub(crate) fn body_contains_secret_placeholder(body: Option<&[u8]>) -> bool {
    body.and_then(|bytes| std::str::from_utf8(bytes).ok()).is_some_and(|text| text.contains("{{secret:"))
}

impl net::Host for StoreData {
    fn fetch(&mut self, req: net::Request) -> Fallible<net::Response> {
        let request = match self.net_request(req, None) {
            Ok(request) => request,
            Err(e) => return Ok(Err(e)),
        };
        let token = self.io_cancel();
        let outcome = self.host.fetch(request, &token);
        if outcome.is_err() {
            self.grant_io_error_grace();
        }
        Ok(outcome.map(wit_response).map_err(to_wit))
    }

    fn fetch_stream(&mut self, req: net::Request) -> Fallible<Resource<ResponseStreamRes>> {
        let request = match self.net_request(req, None) {
            Ok(request) => request,
            Err(e) => return Ok(Err(e)),
        };
        let cap = net_capability(&request.url).expect("net_request checked it");
        let token = self.io_cancel();
        match self.host.fetch_stream(request, &token) {
            Ok(head) => self
                .push(ResponseStreamRes {
                    id: head.id,
                    cap,
                    status: head.status,
                    headers: head.headers,
                    host: self.host.clone(),
                })
                .map(Ok),
            Err(e) => {
                self.grant_io_error_grace();
                Ok(Err(to_wit(e)))
            }
        }
    }

    fn start(&mut self, req: net::Request, timer: Option<String>) -> Fallible<Resource<PendingResponseRes>> {
        if let Err(e) = self.host.require_api("net.start", 26) {
            return Ok(Err(to_wit(e)));
        }
        if timer.as_ref().is_some_and(|id| id.is_empty() || id.len() > 128 || id.chars().any(char::is_control)) {
            return Ok(Err(wit::Error::Invalid("timer id must be 1-128 bytes without control characters".into())));
        }
        let request = match self.net_request(req, Some(MAX_STARTED_REQUEST)) {
            Ok(request) => request,
            Err(e) => return Ok(Err(e)),
        };
        let cap = net_capability(&request.url).expect("net_request checked it");
        let client = self.client().map(str::to_owned);
        match self.host.fetch_start(request, client.as_deref(), timer) {
            Ok(id) => {
                self.push(PendingResponseRes { id, cap, state: PendingState::Running, host: self.host.clone() }).map(Ok)
            }
            Err(e) => Ok(Err(to_wit(e))),
        }
    }

    fn websocket_connect(
        &mut self,
        project: Resource<ProjectRes>,
        req: net::WebsocketRequest,
    ) -> Fallible<Resource<WebSocketRes>> {
        let capability = match crate::types::websocket_capability(&req.url) {
            Ok(capability) => capability,
            Err(error) => return Ok(Err(wit::Error::Invalid(error))),
        };
        if let Err(error) = self.require(capability.clone()) {
            return Ok(Err(error));
        }
        if req.headers.iter().any(|header| header.value.contains("{{secret:"))
            && let Err(error) = self.require(Capability::Secrets)
        {
            return Ok(Err(error));
        }
        let request = crate::WebSocketRequest {
            url: req.url,
            headers: req.headers.into_iter().map(|header| (header.name, header.value)).collect(),
            subprotocol: req.subprotocol,
        };
        let root = self.table.get(&project)?.root.clone();
        let timeout = WEBSOCKET_HANDSHAKE_TIMEOUT.min(self.io_timeout());
        match self.host.websocket_connect(&root, request, timeout) {
            Ok(id) => self.push(WebSocketRes { id, cap: capability, host: self.host.clone() }).map(Ok),
            Err(error) => {
                self.grant_io_error_grace();
                Ok(Err(to_wit(error)))
            }
        }
    }
}

impl net::HostWebsocket for StoreData {
    fn id(&mut self, this: Resource<WebSocketRes>) -> wasmtime::Result<u64> {
        Ok(self.table.get(&this)?.id)
    }

    fn send(&mut self, this: Resource<WebSocketRes>, bytes: Vec<u8>) -> Fallible<()> {
        let WebSocketRes { id, cap, .. } = self.table.get(&this)?;
        let id = *id;
        if let Err(e) = self.require_handle(cap) {
            return Ok(Err(e));
        }
        Ok(self.host.websocket_send(id, bytes).map_err(to_wit))
    }

    fn send_text(&mut self, this: Resource<WebSocketRes>, text: String) -> Fallible<()> {
        let WebSocketRes { id, cap, .. } = self.table.get(&this)?;
        let id = *id;
        if let Err(e) = self.require_handle(cap) {
            return Ok(Err(e));
        }
        Ok(self
            .host
            .require_api("net.websocket.send-text", 26)
            .and_then(|()| self.host.websocket_send_text(id, text))
            .map_err(to_wit))
    }

    fn drain(&mut self, this: Resource<WebSocketRes>, limit: u32) -> Fallible<net::WebsocketBatch> {
        let WebSocketRes { id, cap, .. } = self.table.get(&this)?;
        let id = *id;
        if let Err(e) = self.require_handle(cap) {
            return Ok(Err(e));
        }
        Ok(self
            .host
            .websocket_drain(id, limit as usize)
            .map(|batch| net::WebsocketBatch { messages: batch.messages, closed: batch.closed })
            .map_err(to_wit))
    }

    fn close(&mut self, this: Resource<WebSocketRes>) -> Fallible<()> {
        let id = self.table.get(&this)?.id;
        self.host.websocket_close(id);
        Ok(Ok(()))
    }

    fn drop(&mut self, this: Resource<WebSocketRes>) -> wasmtime::Result<()> {
        self.table.delete(this)?;
        Ok(())
    }
}

impl net::HostResponseStream for StoreData {
    fn status(&mut self, this: Resource<ResponseStreamRes>) -> wasmtime::Result<u16> {
        Ok(self.table.get(&this)?.status)
    }

    fn headers(&mut self, this: Resource<ResponseStreamRes>) -> wasmtime::Result<Vec<net::Header>> {
        let stream = self.table.get(&this)?;
        Ok(stream
            .headers
            .iter()
            .map(|(name, value)| net::Header { name: name.clone(), value: value.clone() })
            .collect())
    }

    fn read(&mut self, this: Resource<ResponseStreamRes>, max_bytes: u32, timeout_ms: u32) -> Fallible<net::BodyChunk> {
        let ResponseStreamRes { id, cap, .. } = self.table.get(&this)?;
        let id = *id;
        if let Err(e) = self.require_handle(cap) {
            return Ok(Err(e));
        }
        let timeout = Duration::from_millis(u64::from(timeout_ms)).min(self.io_timeout());
        let max = (max_bytes as usize).min(1 << 20);
        let outcome = self.host.http_stream_read(id, max, timeout, &self.io_cancel());
        if outcome.is_err() {
            self.grant_io_error_grace();
        }
        Ok(outcome.map(|(bytes, done)| net::BodyChunk { bytes, done }).map_err(to_wit))
    }

    fn close(&mut self, this: Resource<ResponseStreamRes>) -> wasmtime::Result<()> {
        let id = self.table.get(&this)?.id;
        self.host.http_stream_close(id);
        Ok(())
    }

    fn drop(&mut self, this: Resource<ResponseStreamRes>) -> wasmtime::Result<()> {
        self.table.delete(this)?;
        Ok(())
    }
}

impl net::HostPendingResponse for StoreData {
    fn id(&mut self, this: Resource<PendingResponseRes>) -> wasmtime::Result<u64> {
        Ok(self.table.get(&this)?.id)
    }

    fn poll(
        &mut self,
        this: Resource<PendingResponseRes>,
    ) -> wasmtime::Result<Option<Result<net::Response, wit::Error>>> {
        if let Err(e) = self.require_handle(&self.table.get(&this)?.cap) {
            return Ok(Some(Err(e)));
        }
        let pending = self.table.get_mut(&this)?;
        match pending.state {
            PendingState::Taken => {
                return Ok(Some(Err(wit::Error::Invalid("the outcome of this request was already taken".into()))));
            }
            PendingState::Cancelled => return Ok(Some(Err(wit::Error::Cancelled))),
            PendingState::Running => {}
        }
        // An error of its own: the host no longer has the request.
        let Some(outcome) = pending.host.fetch_poll(pending.id).transpose() else { return Ok(None) };
        pending.state = PendingState::Taken;
        Ok(Some(outcome.and_then(|r| r).map(wit_response).map_err(to_wit)))
    }

    fn cancel(&mut self, this: Resource<PendingResponseRes>) -> wasmtime::Result<()> {
        let pending = self.table.get_mut(&this)?;
        if pending.state == PendingState::Running {
            pending.host.fetch_cancel(pending.id);
            pending.state = PendingState::Cancelled;
        }
        Ok(())
    }

    fn drop(&mut self, this: Resource<PendingResponseRes>) -> wasmtime::Result<()> {
        self.table.delete(this)?;
        Ok(())
    }
}

fn wit_response(r: crate::HttpResponse) -> net::Response {
    net::Response {
        status: r.status,
        headers: r.headers.into_iter().map(|(name, value)| net::Header { name, value }).collect(),
        body: r.body,
    }
}

impl secrets::Host for StoreData {
    fn set(&mut self, name: String, value: String) -> Fallible<()> {
        if let Err(e) = self.require(Capability::Secrets) {
            return Ok(Err(e));
        }
        if name.len() > 128 || value.len() > 64 << 10 {
            return Ok(Err(wit::Error::Invalid("secret name or value too long".into())));
        }
        Ok(self.host.secret_set(&name, Some(&value)).map_err(to_wit))
    }
    fn delete(&mut self, name: String) -> Fallible<()> {
        if let Err(e) = self.require(Capability::Secrets) {
            return Ok(Err(e));
        }
        Ok(self.host.secret_set(&name, None).map_err(to_wit))
    }
    fn is_set(&mut self, name: String) -> wasmtime::Result<bool> {
        Ok(self.granted.iter().any(|g| g.covers(&Capability::Secrets)) && self.host.secret_is_set(&name))
    }
}
