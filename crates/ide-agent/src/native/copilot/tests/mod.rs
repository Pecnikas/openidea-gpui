mod catalog;
mod permissions;
mod session;
mod task_complete;
mod title;
mod usage;

use ide_jsonrpc::{Handler, Peer, codes};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::sync::OnceLock;

fn sample_models_list() -> Value {
    json!({
        "models": [
            {
                "id": "gemini-4-carbon",
                "name": "Gemini 4 Carbon",
                "priceCategory": "versatile",
                "supportedReasoningEfforts": ["low", "medium", "high"],
                "defaultReasoningEffort": "medium",
                "capabilities": {
                    "supports": { "vision": true, "reasoningEffort": true },
                    "limits": {
                        "max_context_window_tokens": 1_000_000,
                        "max_prompt_tokens": 1_000_000,
                        "max_output_tokens": 64_000
                    }
                },
                "billing": {
                    "is_premium": true,
                    "multiplier": 1.0,
                    "token_prices": {
                        "batch_size": 1_000_000,
                        "preferred_tier": "default",
                        "default": {
                            "input_price": 100.0,
                            "output_price": 500.0,
                            "cache_read_price": 10.0,
                            "cache_write_price": 0.0,
                            "max_prompt_tokens": 200_000
                        },
                        "long_context": {
                            "input_price": 200.0,
                            "output_price": 1000.0,
                            "cache_read_price": 10.0,
                            "cache_write_price": 0.0,
                            "max_prompt_tokens": 1_000_000
                        }
                    }
                }
            },
            {
                "id": "gpt-5.6-sol",
                "name": "GPT-5.6 Sol",
                "priceCategory": "powerful",
                "supportedReasoningEfforts": ["none", "low", "medium", "high", "xhigh", "max"],
                "defaultReasoningEffort": "medium",
                "capabilities": {
                    "supports": { "vision": true },
                    "limits": {
                        "max_context_window_tokens": 1_000_000,
                        "max_prompt_tokens": 1_000_000
                    }
                },
                "billing": {
                    "multiplier": 2.0,
                    "token_prices": {
                        "batch_size": 1_000_000,
                        "default": {
                            "input_price": 250_000_000_000.0,
                            "output_price": 1_500_000_000_000.0,
                            "cache_read_price": 25_000_000_000.0,
                            "cache_write_price": 0.0,
                            "max_prompt_tokens": 200_000
                        },
                        "long_context": {
                            "input_price": 500_000_000_000.0,
                            "output_price": 3_000_000_000_000.0,
                            "cache_read_price": 50_000_000_000.0,
                            "cache_write_price": 0.0,
                            "max_prompt_tokens": 1_000_000
                        }
                    }
                }
            },
            {
                "id": "mai-experimental-internal",
                "name": "MAI Experimental",
                "priceCategory": "lightweight",
                "supportedReasoningEfforts": ["low", "medium"],
                "capabilities": {
                    "limits": {
                        "max_context_window_tokens": 131_072,
                        "max_prompt_tokens": 131_072
                    }
                },
                "billing": {
                    "multiplier": 0.33
                }
            }
        ]
    })
}

fn sample_price_units() -> Value {
    json!({
        "units": {
            "gemini-4-carbon": "ai_credits",
            "gpt-5.6-sol": "nano_aiu"
        }
    })
}

struct FakeCopilotServer {
    peer: OnceLock<Peer>,
    calls: Mutex<Vec<(String, Value)>>,
    /// `session.send` leaves a shell running: the main loop goes idle but the session doesn't.
    background_shell: bool,
}

fn copilot_event(sid: &str, event: Value) -> Value {
    json!({ "sessionId": sid, "event": event })
}

impl Handler for FakeCopilotServer {
    fn on_notification(&self, _method: &str, _params: Value) {}

    fn on_request(&self, method: &str, params: Value) -> Result<Value, (i64, String)> {
        self.calls.lock().push((method.to_owned(), params.clone()));
        match method {
            "connect" => Ok(json!({ "ok": true, "protocolVersion": 3, "version": "1.0.112" })),
            "models.list" => Ok(sample_models_list()),
            "models.listTokenPriceUnits" => Ok(sample_price_units()),
            "user.settings.get" => Ok(json!({ "settings": { "model": "gemini-4-carbon" } })),
            "commands.list" => Ok(json!({ "commands": [{ "name": "compact", "description": "Compact context" }] })),
            "skills.discover" => Ok(json!({ "skills": [] })),
            "session.create" => Ok(json!({ "sessionId": "cop-sess-1" })),
            "session.resume" => Ok(json!({ "sessionId": params["sessionId"] })),
            "sessions.fork" => Ok(json!({ "sessionId": "cop-sess-fork" })),
            "session.getMessages" => Ok(json!({
                "events": [
                    {
                        "type": "user.message",
                        "data": { "content": "Fix the parser" }
                    },
                    {
                        "type": "assistant.message",
                        "data": {
                            "messageId": "history-message",
                            "reasoningText": "Inspect the grammar first.",
                            "content": "I fixed the parser."
                        }
                    },
                    {
                        "type": "tool.execution_start",
                        "data": {
                            "toolCallId": "history-tool",
                            "toolName": "view",
                            "arguments": { "path": "/tmp/parser.rs" }
                        }
                    },
                    {
                        "type": "tool.execution_complete",
                        "data": {
                            "toolCallId": "history-tool",
                            "success": true,
                            "result": { "content": "fn parse() {}" }
                        }
                    }
                ]
            })),
            "session.model.getCurrent" => Ok(json!({ "modelId": "gemini-4-carbon" })),
            "session.model.switchTo" => Ok(json!({ "modelId": params["modelId"] })),
            "session.mode.set" => Ok(json!({})),
            "session.permissions.setApproveAll" => {
                assert!(params.get("enabled").and_then(Value::as_bool).is_some());
                Ok(json!({ "success": true }))
            }
            "session.tasks.list" => Ok(json!({ "tasks": [
                { "id": "shell-1", "type": "shell", "status": "running", "description": "",
                  "command": "gh pr checks 3819 --watch", "attachmentMode": "attached" },
                { "id": "shell-0", "type": "shell", "status": "completed", "description": "ls", "command": "ls" },
            ] })),
            "session.tasks.cancel" => Ok(json!({ "cancelled": true })),
            "session.abort" => Ok(json!({})),
            "session.usage.getMetrics" => Ok(json!({
                "totalNanoAiu": 4_211_400_000_000.0,
                "totalPremiumRequestCost": 12.0,
            })),
            "session.metadata.getContextAttribution" => Ok(json!({
                "contextAttribution": {
                    "totalTokens": 405_200,
                    "limit": 1_000_000,
                    "promptTokenLimit": 936_000,
                    "bufferTokens": 64_000,
                    "compactionThreshold": 800_000,
                    "modelId": "gemini-4-carbon",
                    "entries": [
                        { "kind": "system", "id": "system:root", "label": "System", "tokens": 223_000 },
                        { "kind": "system", "id": "system:prompt", "label": "System Prompt", "tokens": 20_000, "parentId": "system:root" },
                        { "kind": "toolDefinition", "id": "toolDefinition:bash", "label": "bash", "tokens": 203_000, "parentId": "system:root" },
                        { "kind": "tool", "id": "tool:bash", "label": "bash", "tokens": 69_000 }
                    ]
                }
            })),
            "session.history.compact" => Ok(json!({
                "success": true,
                "tokensRemoved": 250_000,
                "messagesRemoved": 12,
                "contextWindow": {
                    "currentTokens": 155_200,
                    "tokenLimit": 1_000_000,
                    "systemTokens": 20_000,
                    "toolDefinitionsTokens": 100_000,
                    "conversationTokens": 35_200
                }
            })),
            "session.send"
                if self.background_shell && params.get("mode").and_then(Value::as_str) == Some("immediate") =>
            {
                Ok(json!({ "messageId": "msg-steer" }))
            }
            "session.send" if self.background_shell => {
                if let Some(peer) = self.peer.get().cloned() {
                    let sid = params["sessionId"].as_str().unwrap_or("cop-sess-1").to_owned();
                    std::thread::spawn(move || {
                        for event in [
                            json!({ "id": "b1", "type": "assistant.turn_start", "data": { "turnId": "t1" } }),
                            json!({ "id": "b2", "type": "assistant.idle", "data": {} }),
                            json!({ "id": "b3", "type": "session.background_tasks_changed", "data": {} }),
                        ] {
                            let _ = peer.notify("session.event", copilot_event(&sid, event));
                        }
                    });
                }
                Ok(json!({ "messageId": "msg-1" }))
            }
            "session.send" => {
                if let Some(peer) = self.peer.get().cloned() {
                    let sid = params["sessionId"].as_str().unwrap_or("cop-sess-1").to_owned();
                    std::thread::spawn(move || {
                        let _ = peer.notify(
                            "session.event",
                            json!({
                                "sessionId": sid,
                                "event": {
                                    "id": "e1",
                                    "type": "session.usage_info",
                                    "data": { "currentTokens": 42_000, "tokenLimit": 1_000_000 }
                                }
                            }),
                        );
                        let _ = peer.notify(
                            "session.event",
                            json!({
                                "sessionId": sid,
                                "event": {
                                    "id": "e2",
                                    "type": "assistant.message_delta",
                                    "data": { "messageId": "m1", "deltaContent": "Hello from 1M context!" }
                                }
                            }),
                        );
                        let _ = peer.notify(
                            "session.event",
                            json!({
                                "sessionId": sid,
                                "event": {
                                    "id": "e3",
                                    "type": "session.idle",
                                    "data": { "aborted": false, "mode": "interactive" }
                                }
                            }),
                        );
                    });
                }
                Ok(json!({ "messageId": "msg-1" }))
            }
            _ => Err((codes::METHOD_NOT_FOUND, format!("unexpected {method}"))),
        }
    }
}

struct CollectUpdates(Mutex<Vec<Value>>);

impl Handler for CollectUpdates {
    fn on_notification(&self, method: &str, params: Value) {
        if method == "session/update" {
            self.0.lock().push(params["update"].clone());
        }
    }

    fn on_request(&self, method: &str, _params: Value) -> Result<Value, (i64, String)> {
        Err((codes::METHOD_NOT_FOUND, format!("unexpected {method}")))
    }
}
