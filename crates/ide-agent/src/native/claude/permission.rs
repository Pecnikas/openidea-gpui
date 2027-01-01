//! Permission requests and questions.

use super::{Proc, Session};
use crate::security;
use ide_core::CancellationToken;
use ide_jsonrpc::RpcError;
use serde_json::{Value, json};
use std::sync::Arc;

impl Session {
    pub(super) async fn on_cli_request(self: &Arc<Self>, proc: &Arc<Proc>, msg: Value) {
        let id = msg.get("request_id").and_then(Value::as_str).unwrap_or_default().to_owned();
        let request = msg.get("request").cloned().unwrap_or_default();
        let result = match request.get("subtype").and_then(Value::as_str) {
            Some("can_use_tool") => Ok(self.can_use_tool(proc, &id, &request).await),
            Some(other) => Err(format!("unsupported request {other}")),
            None => Err("no subtype".to_owned()),
        };
        let response = match result {
            Ok(r) => json!({ "subtype": "success", "request_id": id, "response": r }),
            Err(e) => json!({ "subtype": "error", "request_id": id, "error": e }),
        };
        proc.send(&json!({ "type": "control_response", "response": response }));
    }

    /// Asks the client whether a tool may run; answers as a `PermissionResult`.
    async fn can_use_tool(self: &Arc<Self>, proc: &Arc<Proc>, request_id: &str, req: &Value) -> Value {
        let name = req.get("tool_name").and_then(Value::as_str).unwrap_or_default().to_owned();
        let input = req.get("input").cloned().unwrap_or_else(|| json!({}));
        let tool_use = req.get("tool_use_id").and_then(Value::as_str).unwrap_or_default().to_owned();
        let deny = |message: &str| json!({ "behavior": "deny", "message": message, "toolUseID": tool_use });
        let Some(shim) = self.shim() else { return deny("The session closed.") };
        let Some(client) = shim.client.get().cloned() else { return deny("The session closed.") };
        let (session, mut updates) = {
            let mut st = self.st.lock();
            let session = st.tr.session_of_agent(req.get("agent_id").and_then(Value::as_str));
            let mut updates = st.tr.ensure_call(&tool_use, &name, &input, &session);
            updates.extend(st.tr.child_state(&session, true));
            (session, updates)
        };
        let call = self.st.lock().tr.tool_call(&tool_use, &name, &input);
        shim.notify(std::mem::take(&mut updates));
        let token = CancellationToken::new();
        proc.asks.lock().insert(request_id.to_owned(), token.clone());
        let explicit = explicit_ask(req);
        let ask = |call: Value, options: Value| {
            let mut params = json!({ "sessionId": session, "toolCall": call, "options": options });
            if let Some(explicit) = &explicit {
                params["_meta"] = json!({ security::EXPLICIT_ASK: explicit });
            }
            let client = client.clone();
            let token = token.clone();
            async move {
                let r: Result<Value, RpcError> =
                    client.request("session/request_permission", params, Some(token)).await;
                r.ok()
                    .filter(|v| v.pointer("/outcome/outcome").and_then(Value::as_str) == Some("selected"))
                    .and_then(|v| v.pointer("/outcome/optionId").and_then(Value::as_str).map(str::to_owned))
            }
        };
        let answer = if name == "AskUserQuestion" {
            ask_questions(&input, &call, ask).await.map_or_else(
                || deny("The user didn't answer."),
                |answers| {
                    let mut updated = input.clone();
                    updated["answers"] = answers;
                    json!({ "behavior": "allow", "updatedInput": updated, "toolUseID": tool_use })
                },
            )
        } else {
            let updates = session_updates(&name, req.get("permission_suggestions"));
            let options = permission_options(&name, explicit.is_some(), updates.as_deref());
            let chosen = ask(call, options).await;
            permission_result(&input, &tool_use, updates, chosen.as_deref())
        };
        proc.asks.lock().remove(request_id);
        let back = self.st.lock().tr.child_state(&session, false);
        shim.notify(back.into_iter().collect());
        answer
    }
}

/// Set when a hook or an `ask` rule of the user's Claude Code settings wants this call
/// confirmed, which holds in every permission mode; with the reason the hook gives.
pub(super) fn explicit_ask(req: &Value) -> Option<Value> {
    let kind = req.get("decision_reason_type").and_then(Value::as_str)?;
    matches!(kind, "hook" | "rule").then(|| json!({ "reason": req.get("decision_reason") }))
}

/// What "Allow for this session" changes: what Claude Code suggests remembering, for this session
/// only. It suggests nothing for a command it cannot check, and a rule for all of Bash would allow
/// far more than the request shows, so only a tool of an MCP server is then allowed as a whole.
pub(super) fn session_updates(name: &str, suggestions: Option<&Value>) -> Option<Vec<Value>> {
    let mut updates = suggestions.and_then(Value::as_array).cloned().unwrap_or_default();
    if updates.is_empty() && name.starts_with("mcp__") {
        updates.push(json!({ "type": "addRules", "rules": [{ "toolName": name }], "behavior": "allow" }));
    }
    for update in &mut updates {
        update["destination"] = json!("session");
    }
    (!updates.is_empty()).then_some(updates)
}

/// What `updates` allow, as the option's tooltip names it.
fn describe_updates(updates: &[Value]) -> String {
    const MAX_CHARS: usize = 300;
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    let mut parts = Vec::new();
    for update in updates {
        match update["type"].as_str().unwrap_or_default() {
            "addRules" | "replaceRules" => {
                for rule in update["rules"].as_array().into_iter().flatten() {
                    let tool = text(&rule["toolName"]);
                    parts.push(match rule["ruleContent"].as_str() {
                        Some(content) => format!("{tool}({content})"),
                        None => tool,
                    });
                }
            }
            "addDirectories" => {
                parts.extend(
                    update["directories"].as_array().into_iter().flatten().map(|d| format!("access to {}", text(d))),
                );
            }
            "setMode" => parts.push(format!("{} mode", text(&update["mode"]))),
            other => parts.push(other.to_owned()),
        }
    }
    let all = parts.join(", ");
    match all.char_indices().nth(MAX_CHARS) {
        Some((end, _)) => format!("{}…", &all[..end]),
        None => all,
    }
}

/// The options of a permission request for tool `name`, `updates` being its [`session_updates`].
/// An `explicit` ask comes again for every call, whatever the session allows.
pub(super) fn permission_options(name: &str, explicit: bool, updates: Option<&[Value]>) -> Value {
    if name == "ExitPlanMode" {
        return json!([
            { "optionId": "plan-accept-edits", "name": "Yes, and accept edits", "kind": "allow_always" },
            { "optionId": "plan-default", "name": "Yes, and ask before edits", "kind": "allow_once" },
            { "optionId": "reject", "name": "No, keep planning", "kind": "reject_once" },
        ]);
    }
    let mut options = vec![json!({ "optionId": "allow", "name": "Allow", "kind": "allow_once" })];
    if let Some(updates) = updates.filter(|_| !explicit) {
        let name = format!("Allow for this session: {}", describe_updates(updates));
        options.push(json!({ "optionId": "allow-always", "name": name, "kind": "allow_always" }));
    }
    options.push(json!({ "optionId": "reject", "name": "Reject", "kind": "reject_once" }));
    Value::Array(options)
}

/// The CLI's `PermissionResult` for the option the user chose (`None`: cancelled).
pub(super) fn permission_result(
    input: &Value,
    tool_use: &str,
    updates: Option<Vec<Value>>,
    chosen: Option<&str>,
) -> Value {
    let allow = |updates: Option<Value>| {
        let mut r = json!({ "behavior": "allow", "updatedInput": input, "toolUseID": tool_use });
        if let Some(u) = updates {
            r["updatedPermissions"] = u;
        }
        r
    };
    let set_mode = |mode: &str| json!([{ "type": "setMode", "mode": mode, "destination": "session" }]);
    match chosen {
        Some("allow") => allow(None),
        Some("allow-always") => allow(updates.map(Value::Array)),
        Some("plan-accept-edits") => allow(Some(set_mode("acceptEdits"))),
        Some("plan-default") => allow(Some(set_mode("default"))),
        Some(_) => json!({ "behavior": "deny", "message": "The user declined this.", "toolUseID": tool_use }),
        None => json!({ "behavior": "deny", "message": "The user cancelled this request.", "toolUseID": tool_use }),
    }
}

/// `AskUserQuestion`: one permission request carrying all its questions, answered with a
/// JSON object of question to the chosen labels and typed text; `None` when skipped.
pub(super) async fn ask_questions<F, Fut>(input: &Value, call: &Value, ask: F) -> Option<Value>
where
    F: Fn(Value, Value) -> Fut,
    Fut: std::future::Future<Output = Option<String>>,
{
    let questions = input.get("questions")?;
    let mut call = call.clone();
    call["title"] = questions.pointer("/0/question").cloned().unwrap_or_else(|| json!("Claude has a question"));
    call["_meta"] = json!({ "questions": questions });
    let options = json!([{ "optionId": "reject", "name": "Skip", "kind": "reject_once" }]);
    let chosen = ask(call, options).await?;
    let chosen: serde_json::Map<String, Value> = serde_json::from_str(&chosen).ok()?;
    let answers = questions
        .as_array()?
        .iter()
        .filter_map(|entry| {
            let question = entry.get("question")?.as_str()?;
            let items: Vec<&str> = chosen.get(question)?.as_array()?.iter().filter_map(Value::as_str).collect();
            let multi = entry.get("multiSelect").and_then(Value::as_bool) == Some(true);
            let answer = if multi { join_answers(&items) } else { items.first()?.to_string() };
            Some((question.to_owned(), json!(answer)))
        })
        .collect();
    Some(Value::Object(answers))
}

/// A multi-select answer as Claude Code's own question UI writes it: comma-joined, with an
/// item that holds the separator or a quote JSON-quoted so it reads back as one item.
fn join_answers(items: &[&str]) -> String {
    items
        .iter()
        .map(
            |item| if item.contains(", ") || item.contains('"') { json!(item).to_string() } else { (*item).to_owned() },
        )
        .collect::<Vec<_>>()
        .join(", ")
}
