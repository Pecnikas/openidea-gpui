//! Kotlin coroutines read from the heap of the stopped VM.
//!
//! - The coroutines are the instances of `AbstractCoroutine`'s subclasses, except the scope
//!   coroutines `coroutineScope` and `withContext` create, which belong to the coroutine that
//!   called them. Name and dispatcher come from their `context`, the state from `_state`.
//! - A suspended coroutine's stack is a chain of continuations, each pointing at its caller
//!   (`completion`); the innermost one is the continuation no other one points at. A scope
//!   coroutine in the chain continues to its caller through `uCont`.
//! - A continuation's line comes from its `label` (see [`super::bytecode`]).
//! - A coroutine is running when a thread's stack resumes one of its continuations
//!   (`BaseContinuationImpl.resumeWith`).
//! - With kotlinx-coroutines' DebugProbes installed (`-javaagent:kotlinx-coroutines-core.jar`) each
//!   coroutine also has a number, its precise state and, if enabled, its creation stack.

use super::{LinkInspector, bytecode, wire};
use crate::codec::Value;
use crate::ids::ReplyIds;
use ide_jvm_inspect::{
    AsyncStack, Coroutine, CoroutineFrame, CoroutineState, InspectError, MAX_INSTANCES, dispatcher_name,
    name_to_signature, signature_to_name,
};
use std::collections::{HashMap, HashSet};

const BASE_CONTINUATION: &str = "kotlin.coroutines.jvm.internal.BaseContinuationImpl";
const SUSPEND_LAMBDAS: [&str; 2] =
    ["kotlin.coroutines.jvm.internal.SuspendLambda", "kotlin.coroutines.jvm.internal.RestrictedSuspendLambda"];
const COMPLETED_CONTINUATION: &str = "kotlin.coroutines.jvm.internal.CompletedContinuation";
const ABSTRACT_COROUTINE: &str = "kotlinx.coroutines.AbstractCoroutine";
const SCOPE_COROUTINE: &str = "kotlinx.coroutines.internal.ScopeCoroutine";
const DISPATCHER: &str = "kotlinx.coroutines.CoroutineDispatcher";
const JOB_NODE: &str = "kotlinx.coroutines.JobNode";
const COROUTINE_OWNER: &str = "kotlinx.coroutines.debug.internal.DebugProbesImpl$CoroutineOwner";
const COMBINED_CONTEXT: &str = "kotlin.coroutines.CombinedContext";
/// Continuation chains longer than this are cut (a cycle would be a heap the walk misread).
const MAX_DEPTH: usize = 256;

/// A continuation instance.
struct Continuation {
    class: u64,
    lambda: bool,
    completion: u64,
    label: u32,
}

/// What DebugProbes knows of one coroutine.
struct Probe {
    number: u64,
    state: String,
    thread: Option<u64>,
    creation: u64,
}

impl LinkInspector {
    /// Every live coroutine with its state and stacks; empty when kotlinx-coroutines is not loaded.
    pub async fn coroutines(&self) -> Result<Vec<Coroutine>, InspectError> {
        let sizes = self.sizes()?;
        let classes = wire::all_classes(&self.call(1, 3, Vec::new(), ReplyIds::None).await?, &sizes)?;
        let mut coroutine_classes = Vec::new();
        let mut continuation_classes = Vec::new();
        for (class, signature) in &classes {
            let Some(name) = signature_to_name(signature) else { continue };
            if !may_matter(&name) {
                continue;
            }
            let ancestors = self.ancestors(*class).await?;
            if ancestors.iter().any(|a| a == ABSTRACT_COROUTINE) {
                if name != SCOPE_COROUTINE && !ancestors.iter().any(|a| a == SCOPE_COROUTINE) {
                    coroutine_classes.push(*class);
                }
            } else if ancestors.iter().any(|a| a == BASE_CONTINUATION) {
                let lambda = ancestors.iter().any(|a| SUSPEND_LAMBDAS.contains(&a.as_str()));
                continuation_classes.push((*class, lambda));
            }
        }
        if coroutine_classes.is_empty() {
            return Ok(Vec::new());
        }
        let mut coroutines = Vec::new();
        for class in coroutine_classes {
            coroutines.extend(self.instances_of(class).await?);
        }
        let mut continuations = HashMap::new();
        for (class, lambda) in continuation_classes {
            for id in self.instances_of(class).await? {
                if let Some(c) = self.continuation(id, class, lambda).await? {
                    continuations.insert(id, c);
                }
            }
        }
        let probes = self.probes().await?;
        let running = self.running().await?;
        let mut owner_of_running = HashMap::new();
        for (resumed, thread) in &running {
            if let Some((owner, _)) = self.walk(*resumed, &continuations).await? {
                owner_of_running.entry(owner).or_insert_with(|| thread.clone());
            }
        }

        // The innermost continuation of each coroutine: the longest chain from one nobody calls.
        let mut callers: HashSet<u64> = continuations.values().map(|c| c.completion).collect();
        for id in continuations.keys() {
            if let Some(caller) = self.scope_caller_of(*id, &continuations).await? {
                callers.insert(caller);
            }
        }
        let mut stacks: HashMap<u64, Vec<u64>> = HashMap::new();
        for id in continuations.keys().filter(|id| !callers.contains(id)) {
            if let Some((owner, chain)) = self.walk(*id, &continuations).await?
                && stacks.get(&owner).is_none_or(|s| s.len() < chain.len())
            {
                stacks.insert(owner, chain);
            }
        }

        let mut frames = HashMap::new();
        let mut out = Vec::new();
        for id in coroutines {
            let Some(state) = self.job_state(id).await? else { continue };
            let (name, dispatcher) = self.context_of(id).await?;
            let probe = probes.get(&id);
            let state = match (state, probe.map(|p| p.state.as_str())) {
                (CoroutineState::Completing | CoroutineState::Cancelling | CoroutineState::Created, _) => state,
                (_, Some("RUNNING")) => CoroutineState::Running,
                (_, Some("SUSPENDED")) => CoroutineState::Suspended,
                (_, Some("CREATED")) => CoroutineState::Created,
                _ if owner_of_running.contains_key(&id) => CoroutineState::Running,
                _ => CoroutineState::Suspended,
            };
            let thread = match owner_of_running.get(&id) {
                Some(name) => Some(name.clone()),
                None => match probe.and_then(|p| p.thread).filter(|_| state == CoroutineState::Running) {
                    Some(thread) => Some(self.thread_name(thread).await?),
                    None => None,
                },
            };
            let mut stack = Vec::new();
            for cont in stacks.get(&id).into_iter().flatten() {
                let c = &continuations[cont];
                let key = (c.class, c.label);
                if let std::collections::hash_map::Entry::Vacant(slot) = frames.entry(key) {
                    slot.insert(self.frame_of(c).await?);
                }
                stack.extend(frames[&key].clone());
            }
            let creation_stack = match probe {
                Some(p) if p.creation != 0 => self.creation_stack(p.creation).await?,
                _ => Vec::new(),
            };
            let class = self.class_of(id).await?;
            let kind = self.class_name(class).await?;
            out.push(Coroutine {
                id,
                name: name.unwrap_or_else(|| "coroutine".into()),
                number: probe.map(|p| p.number),
                state,
                dispatcher,
                kind: kind.rsplit('.').next().unwrap_or(&kind).to_owned(),
                thread,
                stack,
                creation_stack,
            });
        }
        out.sort_by_key(|c| (c.number.unwrap_or(u64::MAX), c.id));
        Ok(out)
    }

    /// The suspended callers of the coroutine thread `thread` runs at this stop, `None` when it runs
    /// none. `thread` is the JDWP thread id; `name` finds the thread when the adapter's ids are its
    /// own.
    pub async fn async_stack(&self, thread: Option<u64>, name: &str) -> Result<Option<AsyncStack>, InspectError> {
        let Some(base) = self.class_by_name(BASE_CONTINUATION).await? else { return Ok(None) };
        let sizes = self.sizes()?;
        let threads = wire::objects(&self.call(1, 4, Vec::new(), ReplyIds::Objects).await?, &sizes)?;
        let mut found = None;
        for t in threads {
            if thread == Some(t) || (thread.is_none() && self.thread_name(t).await? == name) {
                found = Some(t);
                break;
            }
        }
        if found.is_none() && thread.is_some() {
            return Box::pin(self.async_stack(None, name)).await;
        }
        let Some(thread) = found else { return Ok(None) };
        let Some(resumed) = self.resumed_by(thread, base).await? else { return Ok(None) };
        let continuations = HashMap::new();
        let Some((owner, _)) = self.walk(resumed, &continuations).await? else { return Ok(None) };
        let mut frames = Vec::new();
        let mut at = self.field(resumed, "completion").await?.as_object();
        for _ in 0..MAX_DEPTH {
            let Some(id) = at else { break };
            if let Some(c) = self.continuation_of(id).await? {
                frames.extend(self.frame_of(&c).await?);
                at = Some(c.completion);
            } else if let Some(caller) = self.scope_caller(id).await? {
                at = Some(caller);
            } else {
                break;
            }
        }
        let (name, _) = self.context_of(owner).await?;
        Ok(Some(AsyncStack { coroutine: format!("\"{}\"", name.unwrap_or_else(|| "coroutine".into())), frames }))
    }

    async fn instances_of(&self, class: u64) -> Result<Vec<u64>, InspectError> {
        let sizes = self.sizes()?;
        let body = wire::id_ints_body(class, sizes.reference_type, &[MAX_INSTANCES]);
        wire::tagged_objects(&self.call(2, 16, body, ReplyIds::TaggedObjects).await?, &sizes)
    }

    /// The names of `class` and its superclasses, `class` first.
    async fn ancestors(&self, class: u64) -> Result<Vec<String>, InspectError> {
        let mut out = Vec::new();
        let mut at = class;
        while at != 0 && out.len() < 64 {
            out.push(self.class_name(at).await?);
            at = self.superclass_of(at).await?;
        }
        Ok(out)
    }

    async fn class_by_name(&self, name: &str) -> Result<Option<u64>, InspectError> {
        let Some(signature) = name_to_signature(name) else { return Ok(None) };
        let sizes = self.sizes()?;
        let reply = self.call(1, 2, wire::signature_body(&signature), ReplyIds::None).await?;
        Ok(wire::classes_by_signature(&reply, &sizes)?.into_iter().next())
    }

    /// The value of the first field named one of `names` in the class of `object` or a superclass.
    pub(super) async fn field_any(&self, object: u64, names: &[&str]) -> Result<Option<Value>, InspectError> {
        let mut class = self.class_of(object).await?;
        while class != 0 {
            let fields = self.declared_fields(class).await?;
            if let Some(f) = fields.iter().find(|f| !f.is_static && names.contains(&f.name.as_str())) {
                return Ok(Some(self.read_values(object, &[f.id]).await?.remove(0)));
            }
            class = self.superclass_of(class).await?;
        }
        Ok(None)
    }

    pub(super) async fn field(&self, object: u64, name: &str) -> Result<Value, InspectError> {
        Ok(self.field_any(object, &[name]).await?.unwrap_or(Value::Null))
    }

    async fn string_of(&self, value: Value) -> Result<Option<String>, InspectError> {
        let Some(id) = value.as_object() else { return Ok(None) };
        let sizes = self.sizes()?;
        Ok(Some(wire::string(&self.call(10, 1, wire::id_body(id, sizes.object), ReplyIds::None).await?)?))
    }

    async fn thread_name(&self, thread: u64) -> Result<String, InspectError> {
        let sizes = self.sizes()?;
        wire::string(&self.call(11, 1, wire::id_body(thread, sizes.object), ReplyIds::None).await?)
    }

    async fn is_a(&self, object: u64, ancestor: &str) -> Result<bool, InspectError> {
        let class = self.class_of(object).await?;
        Ok(self.ancestors(class).await?.iter().any(|a| a == ancestor))
    }

    /// `object` read as a continuation, `None` when it is none (or a finished one).
    async fn continuation_of(&self, object: u64) -> Result<Option<Continuation>, InspectError> {
        let class = self.class_of(object).await?;
        let ancestors = self.ancestors(class).await?;
        if !ancestors.iter().any(|a| a == BASE_CONTINUATION) {
            return Ok(None);
        }
        let lambda = ancestors.iter().any(|a| SUSPEND_LAMBDAS.contains(&a.as_str()));
        self.continuation(object, class, lambda).await
    }

    async fn continuation(&self, object: u64, class: u64, lambda: bool) -> Result<Option<Continuation>, InspectError> {
        // A continuation that already returned keeps a `CompletedContinuation` as `intercepted`.
        if let Some(Value::Object { id, .. }) = self.field_any(object, &["intercepted"]).await?
            && self.class_name(self.class_of(id).await?).await? == COMPLETED_CONTINUATION
        {
            return Ok(None);
        }
        let completion = self.field(object, "completion").await?.as_object().unwrap_or(0);
        let label = match self.field_any(object, &["label"]).await? {
            Some(Value::Primitive { raw, .. }) => (raw as u32) & 0x7fff_ffff,
            _ => 0,
        };
        Ok(Some(Continuation { class, lambda, completion, label }))
    }

    /// The caller of a scope coroutine (`coroutineScope`, `withContext`): its `uCont`.
    async fn scope_caller(&self, object: u64) -> Result<Option<u64>, InspectError> {
        if !self.is_a(object, SCOPE_COROUTINE).await? {
            return Ok(None);
        }
        Ok(self.field(object, "uCont").await?.as_object())
    }

    /// The caller of the scope coroutine continuation `id` completes, if it completes one.
    async fn scope_caller_of(
        &self,
        id: u64,
        continuations: &HashMap<u64, Continuation>,
    ) -> Result<Option<u64>, InspectError> {
        let completion = continuations[&id].completion;
        if completion == 0 || continuations.contains_key(&completion) {
            return Ok(None);
        }
        self.scope_caller(completion).await
    }

    /// Follows `completion` (and scope coroutines' `uCont`) from continuation `start` to the coroutine
    /// that owns it: the owner and the continuations passed, `start` first.
    async fn walk(
        &self,
        start: u64,
        continuations: &HashMap<u64, Continuation>,
    ) -> Result<Option<(u64, Vec<u64>)>, InspectError> {
        let mut chain = Vec::new();
        let mut at = start;
        for _ in 0..MAX_DEPTH {
            if at == 0 {
                return Ok(None);
            }
            let completion = match continuations.get(&at) {
                Some(c) => Some(c.completion),
                None => self.continuation_of(at).await?.map(|c| c.completion),
            };
            if let Some(completion) = completion {
                chain.push(at);
                at = completion;
                continue;
            }
            let class = self.class_of(at).await?;
            let name = self.class_name(class).await?;
            if name == COROUTINE_OWNER {
                at = self.field(at, "delegate").await?.as_object().unwrap_or(0);
                continue;
            }
            if let Some(caller) = self.scope_caller(at).await? {
                at = caller;
                continue;
            }
            if self.ancestors(class).await?.iter().any(|a| a == ABSTRACT_COROUTINE) {
                return Ok(Some((at, chain)));
            }
            return Ok(None);
        }
        Ok(None)
    }

    /// The job state of coroutine `id`; `None` once it finished.
    async fn job_state(&self, id: u64) -> Result<Option<CoroutineState>, InspectError> {
        let Some(Value::Object { id: state, .. }) = self.field_any(id, &["_state$volatile", "_state"]).await? else {
            return Ok(None);
        };
        let class = self.class_of(state).await?;
        let name = self.class_name(class).await?;
        Ok(match name.as_str() {
            "kotlinx.coroutines.Empty" => match self.field(state, "isActive").await? {
                Value::Primitive { raw, .. } if raw != 0 => Some(CoroutineState::Suspended),
                _ => Some(CoroutineState::Created),
            },
            "kotlinx.coroutines.InactiveNodeList" => Some(CoroutineState::Created),
            "kotlinx.coroutines.NodeList" => Some(CoroutineState::Suspended),
            "kotlinx.coroutines.JobSupport$Finishing" => {
                let cause = self.field_any(state, &["_rootCause$volatile", "_rootCause"]).await?;
                if cause.and_then(|v| v.as_object()).is_some() {
                    Some(CoroutineState::Cancelling)
                } else {
                    Some(CoroutineState::Completing)
                }
            }
            _ if self.ancestors(class).await?.iter().any(|a| a == JOB_NODE) => Some(CoroutineState::Suspended),
            // The result, or `CompletedExceptionally`: finished.
            _ => None,
        })
    }

    /// `CoroutineName` and dispatcher of coroutine `id`'s context.
    async fn context_of(&self, id: u64) -> Result<(Option<String>, Option<String>), InspectError> {
        let mut name = None;
        let mut dispatcher = None;
        let mut pending: Vec<u64> = self.field(id, "context").await?.as_object().into_iter().collect();
        let mut seen = 0;
        while let Some(element) = pending.pop() {
            seen += 1;
            if seen > 64 {
                break;
            }
            let class = self.class_of(element).await?;
            let class_name = self.class_name(class).await?;
            match class_name.as_str() {
                COMBINED_CONTEXT => {
                    pending.extend(self.field(element, "element").await?.as_object());
                    pending.extend(self.field(element, "left").await?.as_object());
                }
                "kotlinx.coroutines.CoroutineName" => {
                    name = self.string_of(self.field(element, "name").await?).await?;
                }
                _ if element != id && self.ancestors(class).await?.iter().any(|a| a == DISPATCHER) => {
                    dispatcher = Some(dispatcher_name(&class_name));
                }
                _ => {}
            }
        }
        Ok((name, dispatcher))
    }

    /// DebugProbes' records, by coroutine.
    async fn probes(&self) -> Result<HashMap<u64, Probe>, InspectError> {
        let mut out = HashMap::new();
        let Some(owner) = self.class_by_name(COROUTINE_OWNER).await? else { return Ok(out) };
        for id in self.instances_of(owner).await? {
            let Some(coroutine) = self.field(id, "delegate").await?.as_object() else { continue };
            let Some(info) = self.field(id, "info").await?.as_object() else { continue };
            let number = match self.field(info, "sequenceNumber").await? {
                Value::Primitive { raw, .. } => raw,
                _ => 0,
            };
            let state = self.string_of(self.field(info, "_state").await?).await?.unwrap_or_default();
            let thread = self.field(info, "lastObservedThread").await?.as_object();
            let creation = self.field(info, "creationStackBottom").await?.as_object().unwrap_or(0);
            out.insert(coroutine, Probe { number, state, thread, creation });
        }
        Ok(out)
    }

    /// The frames of a DebugProbes creation stack, from its innermost `StackTraceFrame`, without
    /// the probes' own frames.
    async fn creation_stack(&self, bottom: u64) -> Result<Vec<CoroutineFrame>, InspectError> {
        let mut out = Vec::new();
        let mut at = Some(bottom);
        while let Some(frame) = at {
            if out.len() >= MAX_DEPTH {
                break;
            }
            if let Some(element) = self.field(frame, "stackTraceElement").await?.as_object() {
                let class_name =
                    self.string_of(self.field(element, "declaringClass").await?).await?.unwrap_or_default();
                let method = self.string_of(self.field(element, "methodName").await?).await?.unwrap_or_default();
                let file = self.string_of(self.field(element, "fileName").await?).await?;
                let line = match self.field(element, "lineNumber").await? {
                    Value::Primitive { raw, .. } => u32::try_from(raw as i32).ok().filter(|l| *l > 0),
                    _ => None,
                };
                out.push(CoroutineFrame { class_name, method, file, line });
            }
            at = self.field(frame, "callerFrame").await?.as_object();
        }
        let own = |f: &CoroutineFrame| {
            f.class_name.starts_with("kotlinx.coroutines.") || f.class_name.starts_with("kotlin.coroutines.")
        };
        let first = out.iter().position(|f| !own(f)).unwrap_or(out.len());
        out.drain(..first);
        Ok(out)
    }

    /// The continuations each thread resumes at this stop, with the thread's name.
    async fn running(&self) -> Result<Vec<(u64, String)>, InspectError> {
        let Some(base) = self.class_by_name(BASE_CONTINUATION).await? else { return Ok(Vec::new()) };
        let sizes = self.sizes()?;
        let threads = wire::objects(&self.call(1, 4, Vec::new(), ReplyIds::Objects).await?, &sizes)?;
        let mut out = Vec::new();
        for thread in threads {
            if let Some(resumed) = self.resumed_by(thread, base).await? {
                out.push((resumed, self.thread_name(thread).await?));
            }
        }
        Ok(out)
    }

    /// The continuation the topmost `BaseContinuationImpl.resumeWith` of `thread` resumes: `this` of
    /// the frame above it (`invokeSuspend`). `None` for a running thread or one resuming nothing.
    async fn resumed_by(&self, thread: u64, base: u64) -> Result<Option<u64>, InspectError> {
        let sizes = self.sizes()?;
        let mut body = wire::id_body(thread, sizes.object);
        body.extend(0i32.to_be_bytes());
        body.extend((-1i32).to_be_bytes());
        let frames = match self.call(11, 6, body, ReplyIds::None).await {
            Ok(reply) => wire::frames(&reply, &sizes)?,
            // THREAD_NOT_SUSPENDED, INVALID_THREAD: nothing to read on this one.
            Err(InspectError::Failed(_) | InspectError::Collected) => return Ok(None),
            Err(e) => return Err(e),
        };
        let Some(at) = frames.iter().position(|(_, l)| l.class == base) else { return Ok(None) };
        let Some((frame, _)) = at.checked_sub(1).and_then(|i| frames.get(i)) else { return Ok(None) };
        let body = wire::two_ids_body(thread, sizes.object, *frame, sizes.frame);
        let reply = self.call(16, 3, body, ReplyIds::TaggedObject).await?;
        Ok(wire::tagged(&reply, &sizes)?.as_object())
    }

    /// Where continuation `c` stands: the method its state machine is in and the line of suspension
    /// point `label`. `None` when the code holding it is not found.
    async fn frame_of(&self, c: &Continuation) -> Result<Option<CoroutineFrame>, InspectError> {
        let class_name = self.class_name(c.class).await?;
        let (holder, holder_name, method_name) = if c.lambda {
            (c.class, class_name.clone(), "invokeSuspend".to_owned())
        } else {
            let Some((outer, function)) = suspend_function_of(&class_name) else { return Ok(None) };
            let Some(holder) = self.class_by_name(outer).await? else { return Ok(None) };
            (holder, outer.to_owned(), function.to_owned())
        };
        let sizes = self.sizes()?;
        let methods = wire::methods(
            &self.call(2, 5, wire::id_body(holder, sizes.reference_type), ReplyIds::None).await?,
            &sizes,
        )?;
        let suspend_impl = format!("{method_name}$suspendImpl");
        let method = methods.iter().find(|m| {
            (m.name == method_name || m.name == suspend_impl)
                && (c.lambda || m.signature.contains("Lkotlin/coroutines/Continuation;)"))
        });
        let file = match self.call(2, 7, wire::id_body(holder, sizes.reference_type), ReplyIds::None).await {
            Ok(reply) => Some(wire::string(&reply)?),
            Err(_) => None,
        };
        let mut line = None;
        if let Some(m) = method {
            let body = wire::two_ids_body(holder, sizes.reference_type, m.id, sizes.method);
            let table = match self.call(6, 1, body.clone(), ReplyIds::None).await {
                Ok(reply) => wire::line_table(&reply)?,
                Err(_) => Vec::new(),
            };
            line = if c.label == 0 {
                bytecode::first_line(&table)
            } else {
                match self.call(6, 3, body, ReplyIds::None).await {
                    Ok(reply) => bytecode::label_stores(&wire::bytecodes(&reply)?)
                        .get(&c.label)
                        .and_then(|at| bytecode::line_at(&table, *at)),
                    Err(_) => None,
                }
            };
        }
        Ok(Some(CoroutineFrame { class_name: holder_name, method: method_name, file, line }))
    }
}

impl Value {
    fn as_object(&self) -> Option<u64> {
        match self {
            Value::Object { id, .. } if *id != 0 => Some(*id),
            _ => None,
        }
    }
}

/// Classes a coroutine or a continuation can be: kotlinx-coroutines' own and compiler-generated
/// inner classes, never the JDK's.
fn may_matter(name: &str) -> bool {
    if name.ends_with("[]") || ["java.", "javax.", "jdk.", "sun.", "com.sun."].iter().any(|p| name.starts_with(p)) {
        return false;
    }
    name.contains('$') || name.starts_with("kotlinx.coroutines.")
}

/// The class and function a named suspend function's continuation class belongs to:
/// `com.x.OrdersKt$fetchPrice$1` → (`com.x.OrdersKt`, `fetchPrice`).
fn suspend_function_of(class_name: &str) -> Option<(&str, &str)> {
    let (rest, last) = class_name.rsplit_once('$')?;
    if last.is_empty() || !last.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (outer, function) = rest.rsplit_once('$')?;
    (!outer.is_empty() && !function.is_empty()).then_some((outer, function))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continuation_classes_name_their_function() {
        assert_eq!(suspend_function_of("com.x.OrdersKt$fetchPrice$1"), Some(("com.x.OrdersKt", "fetchPrice")));
        assert_eq!(suspend_function_of("com.x.Repo$Inner$load$2"), Some(("com.x.Repo$Inner", "load")));
        assert_eq!(suspend_function_of("com.x.OrdersKt$main$1"), Some(("com.x.OrdersKt", "main")));
        assert_eq!(suspend_function_of("com.x.Repo$Inner"), None);
        assert_eq!(suspend_function_of("Plain"), None);
    }

    #[test]
    fn only_kotlin_inner_classes_and_kotlinx_are_looked_at() {
        assert!(may_matter("com.x.OrdersKt$fetchPrice$1"));
        assert!(may_matter("kotlinx.coroutines.StandaloneCoroutine"));
        assert!(!may_matter("java.util.HashMap$Node"));
        assert!(!may_matter("com.x.Plain"));
        assert!(!may_matter("com.x.A$B[]"));
    }
}
