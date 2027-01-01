//! Approvals and questions.

use super::{CodexShim, translate};
use crate::native::codex::events::tool_call_of;
use crate::native::codex::translate::Choice;
use ide_jsonrpc::{RpcError, codes};
use serde_json::{Value, json};

impl CodexShim {
    /// Requests from codex: approvals and questions, asked as ACP permission requests.
    pub(super) fn on_codex_request(&self, method: &str, params: &Value) -> Result<Value, (i64, String)> {
        let thread = params.get("threadId").and_then(Value::as_str).unwrap_or_default().to_owned();
        let item_id = params.get("itemId").and_then(Value::as_str).unwrap_or_default().to_owned();
        let (item, cwd) = {
            let state = self.state.lock();
            let t = state.threads.get(&thread);
            (t.and_then(|t| t.items.get(&item_id).cloned()), t.and_then(|t| t.cwd.clone()))
        };
        let cwd = cwd.as_deref();
        let reason = params.get("reason").and_then(Value::as_str).filter(|r| !r.is_empty());
        let decline = json!({ "decision": "decline" });
        match method {
            "item/commandExecution/requestApproval" => {
                let choices = translate::decisions(params, true);
                let title = translate::command_approval_title(params, item.as_ref());
                let mut input = json!({
                    "command": translate::approval_command(params, item.as_ref()),
                    "cwd": params.get("cwd"),
                });
                if let Some(network) = params.get("networkApprovalContext").filter(|c| !c.is_null()) {
                    input["networkApprovalContext"] = network.clone();
                }
                let call = tool_call_of(&item_id, &title, "execute", reason, Some(input));
                Ok(self.ask(&thread, call, &choices, decline))
            }
            "item/fileChange/requestApproval" => {
                let choices = translate::decisions(params, false);
                let title = translate::file_approval_title(item.as_ref(), cwd);
                let mut call = tool_call_of(&item_id, &title, "edit", reason, None);
                if let Some(content) = item
                    .as_ref()
                    .and_then(|i| translate::tool_call(i, false, cwd, None))
                    .and_then(|c| c.get("content").cloned())
                {
                    call["content"] = content;
                }
                Ok(self.ask(&thread, call, &choices, decline))
            }
            "item/permissions/requestApproval" => {
                let requested = params.get("permissions").cloned().unwrap_or(json!({}));
                let choice = |id: &str, name: &str, kind: &str, answer: Value| Choice {
                    option: json!({ "optionId": id, "name": name, "kind": kind }),
                    answer,
                };
                let choices = [
                    choice(
                        "turn",
                        "Allow for this turn",
                        "allow_once",
                        json!({ "permissions": requested, "scope": "turn" }),
                    ),
                    choice(
                        "session",
                        "Allow for this session",
                        "allow_always",
                        json!({ "permissions": requested, "scope": "session" }),
                    ),
                    choice("decline", "Decline", "reject_once", json!({ "permissions": {}, "scope": "turn" })),
                ];
                let title = reason.map_or_else(|| "Allow more access".to_owned(), str::to_owned);
                let call = tool_call_of(&item_id, &title, "other", None, Some(requested.clone()));
                Ok(self.ask(&thread, call, &choices, json!({ "permissions": {}, "scope": "turn" })))
            }
            "item/tool/requestUserInput" => {
                let questions = params.get("questions").and_then(Value::as_array).cloned().unwrap_or_default();
                // One permission request carrying all the questions, so the client shows
                // them as a card (as it does for Claude's `AskUserQuestion`).
                let asked: Vec<Value> = questions
                    .iter()
                    .filter_map(|q| {
                        let id = q.get("id").and_then(Value::as_str)?;
                        let question = q.get("question").and_then(Value::as_str)?;
                        let options: Vec<Value> = q
                            .get("options")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .filter_map(|o| {
                                let label = o.get("label").and_then(Value::as_str)?;
                                Some(json!({
                                    "label": label,
                                    "description": o.get("description").and_then(Value::as_str).unwrap_or_default(),
                                }))
                            })
                            .collect();
                        Some(json!({
                            "answerKey": id,
                            "header": q.get("header").and_then(Value::as_str).unwrap_or_default(),
                            "question": question,
                            "multiSelect": q.get("multiSelect").and_then(Value::as_bool).unwrap_or(false),
                            "options": options,
                        }))
                    })
                    .collect();
                if asked.is_empty() {
                    return Ok(json!({ "answers": {} }));
                }
                let title = asked[0].get("question").and_then(Value::as_str).unwrap_or("Codex has a question");
                let mut call = tool_call_of(&item_id, title, "other", None, None);
                call["_meta"] = json!({ "questions": asked });
                let options = [json!({ "optionId": "submit", "name": "Submit", "kind": "allow_once" })];
                let picked: serde_json::Map<String, Value> = self
                    .ask_option(&thread, call, &options)
                    .and_then(|reply| serde_json::from_str(&reply).ok())
                    .unwrap_or_default();
                let mut answers = serde_json::Map::new();
                for q in &questions {
                    let Some(qid) = q.get("id").and_then(Value::as_str) else { continue };
                    if let Some(labels) = picked
                        .get(qid)
                        .filter(|labels| labels.as_array().is_some_and(|labels| labels.iter().all(Value::is_string)))
                    {
                        answers.insert(qid.to_owned(), json!({ "answers": labels }));
                    }
                }
                Ok(json!({ "answers": answers }))
            }
            "mcpServer/elicitation/request" => {
                let server = params.get("serverName").and_then(Value::as_str).unwrap_or("An MCP server");
                let message = params.get("message").and_then(Value::as_str).unwrap_or_default();
                let accept = match params.get("mode").and_then(Value::as_str) {
                    Some("url") => json!({ "action": "accept" }),
                    _ => json!({ "action": "accept", "content": {} }),
                };
                let choices = [
                    Choice {
                        option: json!({ "optionId": "accept", "name": "Accept", "kind": "allow_once" }),
                        answer: accept,
                    },
                    Choice {
                        option: json!({ "optionId": "decline", "name": "Decline", "kind": "reject_once" }),
                        answer: json!({ "action": "decline" }),
                    },
                ];
                let mut title = format!("{server}: {message}");
                if let Some(url) = params.get("url").and_then(Value::as_str) {
                    title.push_str(&format!(" ({url})"));
                }
                let call = tool_call_of(&format!("elicitation:{server}"), &title, "other", None, None);
                Ok(self.ask(&thread, call, &choices, json!({ "action": "decline" })))
            }
            _ => Err((codes::METHOD_NOT_FOUND, format!("unsupported request {method}"))),
        }
    }

    /// Asks the client; returns the selected option id (`None` when cancelled).
    fn ask_option(&self, session: &str, tool_call: Value, options: &[Value]) -> Option<String> {
        let client = self.client.get().cloned()?;
        let params = json!({ "sessionId": session, "toolCall": tool_call, "options": options });
        let outcome: Result<Value, RpcError> =
            self.runtime.block_on(client.request("session/request_permission", params, None));
        match outcome {
            Ok(outcome) => outcome
                .pointer("/outcome/outcome")
                .and_then(Value::as_str)
                .filter(|outcome| *outcome == "selected")
                .and_then(|_| outcome.pointer("/outcome/optionId").and_then(Value::as_str).map(str::to_owned)),
            Err(e) => {
                tracing::debug!("codex: question request failed: {e}");
                None
            }
        }
    }

    /// Asks the client; returns the answer for codex (`otherwise` when cancelled).
    fn ask(&self, session: &str, tool_call: Value, choices: &[Choice], otherwise: Value) -> Value {
        let Some(client) = self.client.get().cloned() else { return otherwise };
        let options: Vec<Value> = choices.iter().map(|c| c.option.clone()).collect();
        let params = json!({ "sessionId": session, "toolCall": tool_call, "options": options });
        let outcome: Result<Value, RpcError> =
            self.runtime.block_on(client.request("session/request_permission", params, None));
        match outcome {
            Ok(outcome) => translate::answer_of(choices, &outcome, otherwise),
            Err(e) => {
                tracing::debug!("codex: permission request failed: {e}");
                otherwise
            }
        }
    }
}
