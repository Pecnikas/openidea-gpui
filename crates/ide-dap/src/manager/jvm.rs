//! What only a JVM offers: memory, dumps, streams and reloaded classes.

use super::{DebugManager, HOT_SWAP_TIMEOUT, no_session};
use crate::jvm::jvm_memory::JvmMemoryResult;
use crate::jvm::jvm_memory::heap::JvmHeapOutcome;
use crate::jvm::jvm_memory::inspect::{JvmFieldsResult, JvmInstancesResult, JvmObjectRef, JvmReferrersResult};
use crate::jvm::jvm_memory::threads::JvmThreadsResult;
use crate::jvm::stream_trace::{TraceProgress, TraceRun};
use crate::jvm::{coroutines, hot_swap, jdwp, jvm_memory, stream_trace};
use crate::model::HotSwapResult;
use crate::protocol::{HOT_CODE_REPLACE_ADAPTERS, hot_swap_result};
use crate::session::Session;
use ide_core::{DebugSessionId, IdeError, IdeResult, RunId};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

impl DebugManager {
    /// The Kotlin coroutines of the session's stopped JVM (Kotlin adapters only).
    pub async fn jvm_coroutines(&self, s: DebugSessionId) -> IdeResult<Vec<ide_jvm_inspect::Coroutine>> {
        let session = self.session(s)?;
        coroutines::list(&session).await
    }

    /// Class table of the session's JVM (`GC.class_histogram -all`, or counted by the debugger
    /// while suspended where no histogram can be taken), with deltas against the session's
    /// previous snapshot from the same source.
    pub async fn jvm_memory_classes(&self, s: DebugSessionId) -> IdeResult<JvmMemoryResult> {
        let session = self.session(s)?;
        jvm_memory::session_classes(session).await
    }

    /// Writes a heap dump of the session's JVM to `dir/dump.hprof`, one class-table or dump
    /// request per session at a time. Anything but `Ready` deletes `dir`, unless `s` is not a
    /// session. On `cancel` the result is `Cancelled` at once, while a dump the JVM is writing
    /// still holds the session's turn until the JVM answers.
    pub async fn jvm_heap_dump(
        &self,
        s: DebugSessionId,
        dir: PathBuf,
        cancel: ide_core::CancellationToken,
    ) -> IdeResult<JvmHeapOutcome> {
        let session = self.session(s)?;
        jvm_memory::session_heap_dump(session, dir, cancel).await
    }

    /// The program session `s` debugs, from the adapter's `process` event; `None` before it
    /// came or when the program ran elsewhere.
    pub fn debuggee_pid(&self, s: DebugSessionId) -> IdeResult<Option<u32>> {
        let session = self.session(s)?;
        Ok(u32::try_from(session.debuggee_pid.load(Ordering::Acquire)).ok().filter(|&p| p > 0))
    }

    /// `Thread.print -l` of the session's JVM, taking the session's class-table turn, and on JDK
    /// 21+ the JSON dump written into `json_dir`. A JVM the debugger holds suspended is asked
    /// only when it is 17 or later and its listener already runs: otherwise the request would hang
    /// until the program resumes.
    pub async fn jvm_thread_dump(&self, s: DebugSessionId, json_dir: Option<PathBuf>) -> IdeResult<JvmThreadsResult> {
        let session = self.session(s)?;
        jvm_memory::session_thread_dump(session, json_dir).await
    }

    /// `Thread.print -l` of `pid`, the JVM of `run`, when a live session debugs it (a build
    /// tool's run started for Debug, Attach to Process): taken as [`Self::jvm_thread_dump`] takes
    /// it, under that session's turn and suspension, so a suspended JVM is not asked for the JSON
    /// dump either. `None` when no session debugs `pid`.
    pub async fn debugged_jvm_thread_dump(
        &self,
        run: RunId,
        pid: u32,
        json_dir: Option<PathBuf>,
    ) -> Option<IdeResult<JvmThreadsResult>> {
        let session = self.jvm_session_of(run, pid)?;
        Some(jvm_memory::debugged_run_thread_dump(session, pid, json_dir).await)
    }

    /// A session attached to `run` first: one whose JVM is not located yet (its attach-time scan
    /// found no listener) still holds `pid`.
    pub(crate) fn jvm_session_of(&self, run: RunId, pid: u32) -> Option<Arc<Session>> {
        let sessions = self.live_sessions();
        let linked = || sessions.iter().filter(|s| jvm_memory::attached_to_run(s, run, pid));
        linked()
            .find(|s| jvm_memory::debugs_jvm(s, pid))
            .or_else(|| linked().next())
            .or_else(|| sessions.iter().find(|s| jvm_memory::debugs_jvm(s, pid)))
            .cloned()
    }

    /// Gives the session the backend for [`Self::jvm_memory_instances`] and the debugger's class
    /// counts; the UI is told to reload the session's capabilities.
    pub fn set_jvm_inspector(
        &self,
        s: DebugSessionId,
        inspector: Arc<dyn ide_jvm_inspect::JvmInspector>,
    ) -> IdeResult<()> {
        let session = self.session(s)?;
        if session.ended.is_cancelled() {
            return Err(no_session(s));
        }
        jvm_memory::set_inspector(&session, inspector);
        Ok(())
    }

    /// Up to `limit` (clamped to `1..=MAX_INSTANCES`) instances of `class_name` while suspended.
    pub async fn jvm_memory_instances(
        &self,
        s: DebugSessionId,
        class_name: String,
        limit: u32,
    ) -> IdeResult<JvmInstancesResult> {
        jvm_memory::instances(&*self.session(s)?, &class_name, limit).await
    }

    pub async fn jvm_memory_fields(&self, s: DebugSessionId, object: JvmObjectRef) -> IdeResult<JvmFieldsResult> {
        jvm_memory::fields(&*self.session(s)?, object).await
    }

    /// Objects that point at `object`; `limit` 0 means `DEFAULT_REFERRERS`, at most `MAX_REFERRERS`.
    pub async fn jvm_memory_referrers(
        &self,
        s: DebugSessionId,
        object: JvmObjectRef,
        limit: u32,
    ) -> IdeResult<JvmReferrersResult> {
        jvm_memory::referrers(&*self.session(s)?, object, limit).await
    }

    /// Gives the session the backend for [`Self::stream_trace`] (used by java-debug sessions
    /// only); the UI is told to reload the session's capabilities.
    pub fn set_stream_tracer(
        &self,
        s: DebugSessionId,
        tracer: Arc<dyn ide_jvm_inspect::StreamTracer>,
    ) -> IdeResult<()> {
        let session = self.session(s)?;
        if session.ended.is_cancelled() {
            return Err(no_session(s));
        }
        stream_trace::set_tracer(&session, tracer);
        Ok(())
    }

    /// Gives a java-debug session the backend that reloads classes jdtls did not compile.
    pub fn set_class_redefiner(
        &self,
        s: DebugSessionId,
        redefiner: Arc<dyn ide_jvm_inspect::ClassRedefiner>,
    ) -> IdeResult<()> {
        let session = self.session(s)?;
        if session.ended.is_cancelled() {
            return Err(no_session(s));
        }
        hot_swap::set_redefiner(&session, redefiner);
        Ok(())
    }

    /// Traces the stream chain `plan` (the JSON of `ide_streams::RealRunPlan`) while the program
    /// runs it, from `thread_id` stopped where the chain starts. Leaves the thread stopped right
    /// after the chain's terminal operation. `cancel` stops keeping records; the program runs on.
    pub async fn stream_trace(
        &self,
        s: DebugSessionId,
        thread_id: i64,
        plan: Value,
        cancel: ide_core::CancellationToken,
        progress: impl Fn(TraceProgress) + Send + Sync,
    ) -> IdeResult<TraceRun> {
        let session = self.session(s)?;
        Ok(stream_trace::run(self, &session, thread_id, &plan, &cancel, &progress).await)
    }

    /// Ends the running terminal operation by interrupting its thread, then by throwing into it.
    /// `None` when no trace runs.
    pub async fn stream_trace_abort(&self, s: DebugSessionId) -> IdeResult<Option<ide_jvm_inspect::AbortState>> {
        stream_trace::abort(&*self.session(s)?).await
    }

    /// HotSwap: reloads the classes compiled since the session started (or since the
    /// last reload) into the debuggee: what changed in the output directories of the session's launch
    /// (or in those given), or `class_files` alone for a session whose loaded classes are not known.
    /// Without any, java-debug follows its own build deltas.
    pub async fn redefine_classes(
        &self,
        s: DebugSessionId,
        output_dirs: Option<Vec<String>>,
        class_files: Option<Vec<String>>,
    ) -> IdeResult<HotSwapResult> {
        let session = self.session(s)?;
        if !HOT_CODE_REPLACE_ADAPTERS.contains(&session.adapter.as_str()) {
            return Err(IdeError::unavailable(format!(
                "debug adapter `{}` cannot reload changed classes",
                session.adapter
            )));
        }
        let paths = |list: Option<Vec<String>>| list.unwrap_or_default().into_iter().map(PathBuf::from).collect();
        if let Some(result) = hot_swap::redefine(&session, paths(output_dirs), paths(class_files)).await? {
            return Ok(result);
        }
        let body = session.conn.request_timeout("redefineClasses", json!({}), HOT_SWAP_TIMEOUT).await?;
        Ok(hot_swap_result(&body))
    }

    /// See [`jdwp::wait_for_jvm`].
    pub async fn wait_for_jvm(&self, port: u16, cancel: ide_core::CancellationToken) -> IdeResult<Option<u16>> {
        let finder = self.jvm_finder.lock().clone();
        jdwp::wait_for_jvm(port, finder, cancel).await
    }
}
