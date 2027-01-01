//! `process`: commands a plugin runs and the children it keeps.

use crate::wit_host::*;

fn to_chunk(chunk: ProcessChunk) -> process::Chunk {
    process::Chunk { stdout: chunk.stdout, stderr: chunk.stderr, status: chunk.status }
}

fn to_output(output: crate::types::ProcessOutput) -> process::Output {
    process::Output { status: output.status, stdout: output.stdout, stderr: output.stderr }
}

fn to_process_options(opts: process::ProcessOptions) -> crate::types::ProcessOptions {
    crate::types::ProcessOptions { max_output_bytes: opts.max_output_bytes, buffer_bytes: opts.buffer_bytes }
}

impl process::Host for StoreData {
    fn program_state(
        &mut self,
        program: String,
        cwd: Option<Resource<ProjectRes>>,
    ) -> Fallible<process::ProgramStatus> {
        use crate::ProgramState;
        use process::ProgramStatus;
        if self.require(Capability::Process(program.clone())).is_err() {
            return Ok(Ok(ProgramStatus::NotGranted));
        }
        let root = self.cwd_of(cwd)?.or_else(|| self.invocation.workspace_root.clone());
        Ok(self
            .host
            .program_state(&self.subject, &program, root.as_deref())
            .map(|state| match state {
                ProgramState::NotGranted => ProgramStatus::NotGranted,
                ProgramState::NotApproved => ProgramStatus::NotApproved,
                ProgramState::Changed => ProgramStatus::Changed,
                ProgramState::Ready => ProgramStatus::Ready,
            })
            .map_err(to_wit))
    }

    fn approve_program(&mut self, program: String) -> Fallible<process::ProgramStatus> {
        let Some(client) = self.invocation.client.as_deref().filter(|_| self.user_invoked && self.interactive) else {
            return Ok(Err(wit::Error::Invalid("requires a user action in a window".into())));
        };
        if let Err(error) = self.require(Capability::Process(program.clone())) {
            return Ok(Err(error));
        }
        let started = Instant::now();
        let result = self.host.approve_program(&self.subject, &program, client, &self.cancel.token());
        let waited = started.elapsed();
        self.deadline += waited;
        self.call_started += waited;
        Ok(result.map(|()| process::ProgramStatus::Ready).map_err(to_wit))
    }

    fn run(
        &mut self,
        program: String,
        args: Vec<String>,
        cwd: Option<Resource<ProjectRes>>,
        stdin: Option<String>,
    ) -> Fallible<process::Output> {
        let cmd = match self.command(process::Command { program, args, env: Vec::new() }) {
            Ok(cmd) => cmd,
            Err(e) => return Ok(Err(e)),
        };
        let cwd = self.cwd_of(cwd)?;
        let token = self.cancel.token();
        let timeout = self.io_timeout();
        let outcome = self.with_process_review(|s, review| {
            s.host.run_process_with_options(cmd, cwd.as_deref(), stdin, &token, timeout, None, review)
        });
        if outcome.is_err() {
            self.grant_io_error_grace();
        }
        Ok(outcome.map(to_output).map_err(to_wit))
    }

    fn run_command(
        &mut self,
        cmd: process::Command,
        cwd: Option<Resource<ProjectRes>>,
        stdin: Option<String>,
    ) -> Fallible<process::Output> {
        let cmd = match self.command(cmd) {
            Ok(cmd) => cmd,
            Err(e) => return Ok(Err(e)),
        };
        let cwd = self.cwd_of(cwd)?;
        let token = self.cancel.token();
        let timeout = self.io_timeout();
        let outcome = self.with_process_review(|s, review| {
            s.host.run_process_with_options(cmd, cwd.as_deref(), stdin, &token, timeout, None, review)
        });
        if outcome.is_err() {
            self.grant_io_error_grace();
        }
        Ok(outcome.map(to_output).map_err(to_wit))
    }

    fn start(&mut self, cmd: process::Command, cwd: Option<Resource<ProjectRes>>) -> Fallible<Resource<ChildRes>> {
        let cap = Capability::Process(cmd.program.clone());
        let cmd = match self.command(cmd) {
            Ok(cmd) => cmd,
            Err(e) => return Ok(Err(e)),
        };
        let cwd = self.cwd_of(cwd)?;
        let id = match self.with_process_review(|s, review| {
            s.host.start_process_stream(cmd, cwd.as_deref(), s.invocation.client.as_deref(), None, review)
        }) {
            Ok(id) => id,
            Err(e) => return Ok(Err(to_wit(e))),
        };
        self.push(ChildRes { id, cap, host: self.host.clone() }).map(Ok)
    }

    fn run_captured(
        &mut self,
        cmd: process::Command,
        cwd: Option<Resource<ProjectRes>>,
        stdin: Option<String>,
        options: Option<process::ProcessOptions>,
    ) -> Fallible<process::Output> {
        let cmd = match self.command(cmd) {
            Ok(cmd) => cmd,
            Err(e) => return Ok(Err(e)),
        };
        let cwd = self.cwd_of(cwd)?;
        let token = self.cancel.token();
        let timeout = self.io_timeout();
        let opts = options.map(to_process_options);
        let outcome = self.with_process_review(|s, review| {
            s.host.run_process_with_options(cmd, cwd.as_deref(), stdin, &token, timeout, opts, review)
        });
        if outcome.is_err() {
            self.grant_io_error_grace();
        }
        Ok(outcome.map(to_output).map_err(to_wit))
    }

    fn start_stream(
        &mut self,
        cmd: process::Command,
        cwd: Option<Resource<ProjectRes>>,
        options: Option<process::ProcessOptions>,
    ) -> Fallible<Resource<ChildRes>> {
        let cap = Capability::Process(cmd.program.clone());
        let cmd = match self.command(cmd) {
            Ok(cmd) => cmd,
            Err(e) => return Ok(Err(e)),
        };
        let cwd = self.cwd_of(cwd)?;
        let opts = options.map(to_process_options);
        let id = match self.with_process_review(|s, review| {
            s.host.start_process_stream(cmd, cwd.as_deref(), s.invocation.client.as_deref(), opts, review)
        }) {
            Ok(id) => id,
            Err(e) => return Ok(Err(to_wit(e))),
        };
        self.push(ChildRes { id, cap, host: self.host.clone() }).map(Ok)
    }
}

impl process::HostChild for StoreData {
    fn poll(&mut self, this: Resource<ChildRes>, max_bytes: u32) -> Fallible<process::Chunk> {
        let ChildRes { id, cap, .. } = self.table.get(&this)?;
        let id = *id;
        if let Err(e) = self.require_handle(cap) {
            return Ok(Err(e));
        }
        let max = (max_bytes as usize).min(MAX_CHUNK);
        Ok(self.host.poll_process(id, max).map(to_chunk).map_err(to_wit))
    }

    fn wait(&mut self, this: Resource<ChildRes>, timeout_ms: u32) -> Fallible<process::Chunk> {
        let ChildRes { id, cap, .. } = self.table.get(&this)?;
        let id = *id;
        if let Err(e) = self.require_handle(cap) {
            return Ok(Err(e));
        }
        let timeout = Duration::from_millis(u64::from(timeout_ms)).min(self.remaining());
        let token = self.cancel.token();
        Ok(self.host.wait_process(id, MAX_CHUNK, timeout, &token).map(to_chunk).map_err(to_wit))
    }

    fn write(&mut self, this: Resource<ChildRes>, text: String) -> Fallible<()> {
        if text.len() > MAX_STDIN_BYTES {
            return Ok(Err(wit::Error::Invalid(format!("at most {MAX_STDIN_BYTES} bytes at a time"))));
        }
        let ChildRes { id, cap, .. } = self.table.get(&this)?;
        let id = *id;
        if let Err(e) = self.require_handle(cap) {
            return Ok(Err(e));
        }
        Ok(self.host.write_process(id, &text, &self.cancel.token(), self.remaining()).map_err(to_wit))
    }

    fn close_stdin(&mut self, this: Resource<ChildRes>) -> Fallible<()> {
        let ChildRes { id, cap, .. } = self.table.get(&this)?;
        let id = *id;
        if let Err(e) = self.require_handle(cap) {
            return Ok(Err(e));
        }
        Ok(self.host.close_process_stdin(id).map_err(to_wit))
    }

    fn kill(&mut self, this: Resource<ChildRes>) -> Fallible<()> {
        let ChildRes { id, cap, .. } = self.table.get(&this)?;
        let id = *id;
        if let Err(e) = self.require_handle(cap) {
            return Ok(Err(e));
        }
        Ok(self.host.kill_process(id).map_err(to_wit))
    }

    fn drop(&mut self, rep: Resource<ChildRes>) -> wasmtime::Result<()> {
        self.table.delete(rep)?;
        Ok(())
    }
}
