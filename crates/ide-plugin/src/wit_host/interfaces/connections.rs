//! `ipc`, `auth` and `output`.

use crate::wit_host::*;

impl ipc::Host for StoreData {
    fn connect(&mut self, name: String) -> Fallible<Resource<ConnectionRes>> {
        if let Err(e) = ide_extension::validate_ipc_name(&name, false) {
            return Ok(Err(wit::Error::Invalid(e)));
        }
        let cap = Capability::Ipc(name.clone());
        if let Err(e) = self.require(cap.clone()) {
            return Ok(Err(e));
        }
        let name = match ide_extension::expand_ipc_name(&name) {
            Ok(name) => name,
            Err(e) => return Ok(Err(wit::Error::Invalid(e))),
        };
        // Like `process.run` and `net.fetch`, an IPC operation stops before the call's deadline so
        // a stalled peer comes back to the guest as an error instead of trapping the instance.
        match self.host.ipc_connect(&name, &self.cancel.token(), self.io_timeout()) {
            Ok(id) => self.push(ConnectionRes { id, cap, host: self.host.clone() }).map(Ok),
            Err(e) => {
                self.grant_io_error_grace();
                Ok(Err(to_wit(e)))
            }
        }
    }
}

impl ipc::HostConnection for StoreData {
    fn write(&mut self, this: Resource<ConnectionRes>, bytes: Vec<u8>) -> Fallible<()> {
        if bytes.len() > 1 << 20 {
            return Ok(Err(wit::Error::Invalid("at most 1 MiB per write".into())));
        }
        let ConnectionRes { id, cap, .. } = self.table.get(&this)?;
        let id = *id;
        if let Err(e) = self.require_handle(cap) {
            return Ok(Err(e));
        }
        let result = self.host.ipc_write(id, bytes, &self.cancel.token(), self.io_timeout());
        if result.is_err() {
            self.grant_io_error_grace();
        }
        Ok(result.map_err(to_wit))
    }
    fn read(&mut self, this: Resource<ConnectionRes>, max_bytes: u32, timeout_ms: u32) -> Fallible<Vec<u8>> {
        let ConnectionRes { id, cap, .. } = self.table.get(&this)?;
        let id = *id;
        if let Err(e) = self.require_handle(cap) {
            return Ok(Err(e));
        }
        let budget = self.io_timeout();
        let wanted = Duration::from_millis(u64::from(timeout_ms));
        let result =
            self.host.ipc_read(id, (max_bytes as usize).min(1 << 20), wanted.min(budget), &self.cancel.token());
        // Nothing arrived before the call's budget ran out: the guest still gets its empty read.
        if result.as_ref().map_or(true, |bytes| bytes.is_empty() && wanted >= budget) {
            self.grant_io_error_grace();
        }
        Ok(result.map_err(to_wit))
    }
    fn close(&mut self, this: Resource<ConnectionRes>) -> Fallible<()> {
        let id = self.table.get(&this)?.id;
        self.host.ipc_close(id);
        Ok(Ok(()))
    }
    fn drop(&mut self, this: Resource<ConnectionRes>) -> wasmtime::Result<()> {
        self.table.delete(this)?;
        Ok(())
    }
}

/// Validates a loopback port for `auth.begin-loopback-port` (API 1.23): `0` (ephemeral) or `1024..=65535`.
pub fn validate_loopback_port(port: u16) -> Result<(), String> {
    if port != 0 && port < 1024 {
        return Err("loopback port must be 0 or 1024..=65535".into());
    }
    Ok(())
}

impl bindings::openidea::plugin::auth::Host for StoreData {
    fn begin_loopback(&mut self, path: String) -> Fallible<Resource<LoopbackRes>> {
        if let Err(e) = self.require_window() {
            return Ok(Err(e));
        }
        match self.host.begin_loopback(self.window()?, &path) {
            Ok((id, uri)) => self.push(LoopbackRes { id, uri, host: self.host.clone() }).map(Ok),
            Err(e) => Ok(Err(to_wit(e))),
        }
    }
    fn begin_loopback_port(&mut self, path: String, port: u16) -> Fallible<Resource<LoopbackRes>> {
        if let Err(e) = self.host.require_api("auth.begin-loopback-port", 23) {
            return Ok(Err(to_wit(e)));
        }
        if let Err(e) = self.require_window() {
            return Ok(Err(e));
        }
        if let Err(msg) = validate_loopback_port(port) {
            return Ok(Err(wit::Error::Invalid(msg)));
        }
        match self.host.begin_loopback_port(self.window()?, &path, port) {
            Ok((id, uri)) => self.push(LoopbackRes { id, uri, host: self.host.clone() }).map(Ok),
            Err(e) => Ok(Err(to_wit(e))),
        }
    }
}

impl bindings::openidea::plugin::auth::HostLoopback for StoreData {
    fn redirect_uri(&mut self, this: Resource<LoopbackRes>) -> wasmtime::Result<String> {
        Ok(self.table.get(&this)?.uri.clone())
    }
    fn wait(&mut self, this: Resource<LoopbackRes>, timeout_ms: u32) -> Fallible<Option<String>> {
        if let Err(e) = self.require_window() {
            return Ok(Err(e));
        }
        let id = self.table.get(&this)?.id;
        let client = self.window()?;
        let started = Instant::now();
        let result =
            self.host.wait_loopback(client, id, Duration::from_millis(u64::from(timeout_ms)), &self.cancel.token());
        let waited = started.elapsed();
        self.deadline += waited;
        self.call_started += waited;
        Ok(result.map_err(to_wit))
    }
    fn drop(&mut self, this: Resource<LoopbackRes>) -> wasmtime::Result<()> {
        self.table.delete(this)?;
        Ok(())
    }
}

impl bindings::openidea::plugin::output::Host for StoreData {
    fn append(&mut self, channel: String, text: String) -> Fallible<()> {
        Ok(self.host.output_write(&channel, Some(&text)).map_err(to_wit))
    }
    fn clear(&mut self, channel: String) -> Fallible<()> {
        Ok(self.host.output_write(&channel, None).map_err(to_wit))
    }
    fn reveal(&mut self, channel: String) -> Fallible<()> {
        if let Err(e) = self.require_presentation_window() {
            return Ok(Err(e));
        }
        Ok(self.host.output_reveal(self.window()?, &channel).map_err(to_wit))
    }
}
