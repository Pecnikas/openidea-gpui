use super::{CollectUpdates, sample_models_list, sample_price_units};
use crate::native::copilot::discover::{acp_args, acp_fallback_spec, headless_args};
use crate::native::copilot::models;
use crate::native::copilot::models::{CONTEXT_TIER, EFFORT, MODEL, Mode, Settings, UserDefaults};
use crate::providers::provider::Driver;
use crate::task::config;
use ide_jsonrpc::{Framing, Handler, Peer, codes};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

#[test]
fn resolves_copilot_home_from_agent_env_or_user_home() {
    let home = std::path::Path::new(if cfg!(windows) { r"C:\home\test" } else { "/home/test" });
    assert_eq!(
        crate::native::copilot::discover::config_dir(&[("COPILOT_HOME".into(), "/custom/copilot".into())], Some(home))
            .as_deref(),
        Some(std::path::Path::new("/custom/copilot"))
    );
    if std::env::var_os("COPILOT_HOME").is_none() {
        assert_eq!(crate::native::copilot::discover::config_dir(&[], Some(home)), Some(home.join(".copilot")));
        assert_eq!(
            crate::native::copilot::discover::config_dir(&[("COPILOT_HOME".into(), String::new())], Some(home)),
            Some(home.join(".copilot"))
        );
    }
    assert!(
        crate::native::copilot::discover::config_dir(&[("COPILOT_HOME".into(), String::new())], Some(home))
            .is_some_and(|d| d.is_absolute())
    );
    let user_home = crate::manager::home_dir().unwrap();
    assert_eq!(
        crate::native::copilot::discover::config_dir(&[("COPILOT_HOME".into(), "~/.copilot-work".into())], Some(home)),
        Some(user_home.join(".copilot-work"))
    );
}

#[test]
fn parses_an_enabled_auto_only_catalog() {
    let list = json!({
        "models": [],
        "auto": {
            "defaultTier": "balance",
            "tiers": [
                {
                    "id": "balance",
                    "displayName": "Standard",
                    "type": "auto",
                    "fusionTier": "standard",
                    "status": { "enabled": true, "pickerVisible": true }
                },
                {
                    "id": "hydrafusion",
                    "displayName": "High",
                    "type": "fusion",
                    "fusionTier": "high",
                    "status": {
                        "enabled": false,
                        "pickerVisible": true,
                        "reason": "user_not_eligible"
                    }
                },
                {
                    "id": "fast",
                    "displayName": "Fast",
                    "type": "auto",
                    "status": { "enabled": true, "pickerVisible": false }
                }
            ],
            "providerId": "copilot"
        },
        "imageModels": []
    });

    let catalog = models::parse_catalog(&list, None);
    assert_eq!(catalog.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["auto"]);
    assert_eq!(Settings::new(&catalog, &UserDefaults::default()).model, "auto");

    let options =
        config::parse_options(&models::config_options(&catalog, &Settings::new(&catalog, &UserDefaults::default())));
    let model = options.iter().find(|option| option.id == MODEL).unwrap();
    assert_eq!(model.current.as_deref(), Some("auto"));
    assert_eq!(model.values.iter().map(|value| value.value.as_str()).collect::<Vec<_>>(), ["auto"]);
}

#[test]
fn rejects_an_auto_only_catalog_when_every_tier_is_disabled() {
    let list = json!({
        "models": [],
        "auto": {
            "defaultTier": "balance",
            "tiers": [
                {
                    "id": "balance",
                    "status": { "enabled": false, "pickerVisible": true }
                }
            ]
        }
    });

    assert!(models::parse_catalog(&list, None).is_empty());
}

#[test]
fn parses_tiered_context_windows_pricing_and_uses_copilots_own_defaults() {
    let catalog = models::parse_catalog(&sample_models_list(), Some(&sample_price_units()));
    assert_eq!(
        catalog.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        ["auto", "gemini-4-carbon", "gpt-5.6-sol", "mai-experimental-internal"]
    );

    let gemini = catalog.iter().find(|m| m.id == "gemini-4-carbon").unwrap();
    assert_eq!(gemini.default_effort(None), Some("medium"));
    assert_eq!(gemini.default_context_tier(None), Some("default"));
    assert_eq!(
        gemini.context_tiers.iter().map(|t| (t.id.as_str(), t.label.as_str(), t.tokens)).collect::<Vec<_>>(),
        [("default", "200K", 200_000), ("long_context", "1M", 1_000_000)]
    );
    let pricing = gemini.pricing.as_ref().unwrap();
    assert_eq!(pricing.cost_tier.as_deref(), Some("medium"));
    let long_p = &pricing.tiers["long_context"];
    assert_eq!(
        (long_p.input, long_p.output, long_p.cache_read, long_p.cache_write),
        (200.0, 1000.0, Some(10.0), Some(0.0))
    );
    let def_p = &pricing.tiers["default"];
    assert_eq!((def_p.input, def_p.output), (100.0, 500.0));

    // Nano-AIU conversion (10^9 nano-AIU = 1 AI Credit).
    let sol = catalog.iter().find(|m| m.id == "gpt-5.6-sol").unwrap();
    assert_eq!(sol.default_effort(None), Some("medium"));
    assert_eq!(sol.default_context_tier(None), Some("default"));
    let sol_long = &sol.pricing.as_ref().unwrap().tiers["long_context"];
    assert_eq!((sol_long.input, sol_long.output, sol_long.cache_read), (500.0, 3000.0, Some(50.0)));

    // Single-window model has no multi-tier `context_tier` toggle.
    let mai = catalog.iter().find(|m| m.id == "mai-experimental-internal").unwrap();
    assert!(mai.context_tiers.is_empty());
    assert_eq!(mai.default_effort(None), Some("medium"));

    // Initial settings pick Copilot's own defaults (`medium` effort + `default` 200K context).
    let mut s = Settings::new(&catalog, &UserDefaults::default());
    assert_eq!(s.model, "gemini-4-carbon");
    assert_eq!(s.effort.as_deref(), Some("medium"));
    assert_eq!(s.context_tier.as_deref(), Some("default"));
    assert_eq!(s.active_context_tokens(&catalog), Some(200_000));

    // Switching to GPT-5.6 Sol without an explicit override stays on Copilot's defaults (`medium` + `default`).
    s.set(&catalog, MODEL, "gpt-5.6-sol").unwrap();
    assert_eq!(s.effort.as_deref(), Some("medium"));
    assert_eq!(s.context_tier.as_deref(), Some("default"));

    // Explicit session overrides (`xhigh` + `long_context`) stick across models that support them,
    // and fall back to Copilot's default when switching to a model that does not.
    s.set(&catalog, EFFORT, "xhigh").unwrap();
    s.set(&catalog, CONTEXT_TIER, "long_context").unwrap();
    assert_eq!(s.active_context_tokens(&catalog), Some(1_000_000));
    s.set(&catalog, MODEL, "mai-experimental-internal").unwrap();
    assert_eq!(s.effort.as_deref(), Some("medium"));
    assert_eq!(s.context_tier, None);

    // User settings from `user.settings.get` (1.0.112+ `{ value, default, isDefault }` shape) and CLI flags are honored.
    let rpc_settings = json!({
        "settings": {
            "model": { "value": "gpt-5.6-sol", "default": null, "isDefault": false },
            "effortLevel": { "value": "high", "default": null, "isDefault": false },
            "contextTier": { "value": "long_context", "default": null, "isDefault": false },
            "defaultMode": { "value": "plan", "default": "interactive", "isDefault": false },
        }
    });
    let user_defs = UserDefaults::from_rpc_and_args(Some(&rpc_settings), &[]);
    let configured = Settings::new(&catalog, &user_defs);
    assert_eq!(configured.model, "gpt-5.6-sol");
    assert_eq!(configured.effort.as_deref(), Some("high"));
    assert_eq!(configured.context_tier.as_deref(), Some("long_context"));
    assert_eq!(configured.mode, Mode::Plan);

    // Per-model discovery options preserve pricing on `model` values and emit Copilot's defaults.
    let raw = models::config_options(&catalog, &Settings::new(&catalog, &UserDefaults::default()));
    let parsed = config::parse_options(&raw);
    let model_opt = parsed.iter().find(|o| o.id == MODEL).unwrap();
    let gem_val = model_opt.values.iter().find(|v| v.value == "gemini-4-carbon").unwrap();
    assert_eq!(gem_val.pricing.as_ref().unwrap().cost_tier.as_deref(), Some("medium"));
    assert_eq!(parsed.iter().find(|o| o.id == EFFORT).unwrap().current.as_deref(), Some("medium"));
    assert_eq!(parsed.iter().find(|o| o.id == CONTEXT_TIER).unwrap().current.as_deref(), Some("default"));
}

#[test]
fn parses_headless_sdk_models_list_flat_token_prices_and_single_tier_models() {
    let sdk_list = json!({
        "models": [
            { "id": "auto", "name": "Auto" },
            {
                "id": "gemini-4-carbon",
                "name": "Gemini 4 Carbon",
                "modelPickerCategory": "powerful",
                "modelPickerPriceCategory": "medium",
                "supportedReasoningEfforts": ["low", "medium", "high"],
                "capabilities": {
                    "limits": {
                        "max_context_window_tokens": 1_000_000,
                        "max_output_tokens": 64_000,
                        "max_prompt_tokens": 936_000
                    }
                },
                "billing": {
                    "tokenPrices": {
                        "inputPrice": 200,
                        "outputPrice": 1000,
                        "cachePrice": 10,
                        "cacheReadPrice": 10,
                        "cacheWritePrice": 0,
                        "contextMax": 200_000,
                        "maxPromptTokens": 200_000,
                        "batchSize": 1_000_000,
                        "longContext": {
                            "inputPrice": 200,
                            "outputPrice": 1000,
                            "cachePrice": 10,
                            "cacheReadPrice": 10,
                            "cacheWritePrice": 0,
                            "contextMax": 936_000,
                            "maxPromptTokens": 936_000
                        }
                    }
                }
            },
            {
                "id": "gpt-6-sol",
                "name": "GPT-6 Sol",
                "modelPickerPriceCategory": "medium",
                "supportedReasoningEfforts": ["none", "low", "medium", "high", "xhigh", "max"],
                "capabilities": {
                    "limits": {
                        "max_context_window_tokens": 1_000_000,
                        "max_output_tokens": 128_000,
                        "max_prompt_tokens": 872_000
                    }
                },
                "billing": {
                    "tokenPrices": {
                        "inputPrice": 250,
                        "outputPrice": 1250,
                        "contextMax": 272_000,
                        "maxPromptTokens": 272_000,
                        "batchSize": 1_000_000,
                        "longContext": {
                            "inputPrice": 500,
                            "outputPrice": 2500,
                            "contextMax": 872_000,
                            "maxPromptTokens": 872_000
                        }
                    }
                }
            },
            {
                "id": "gpt-5.3-codex",
                "name": "GPT-5.3-Codex",
                "modelPickerPriceCategory": "medium",
                "supportedReasoningEfforts": ["low", "medium", "high", "xhigh"],
                "capabilities": {
                    "limits": {
                        "max_context_window_tokens": 400_000,
                        "max_output_tokens": 128_000,
                        "max_prompt_tokens": 272_000
                    }
                },
                "billing": {
                    "tokenPrices": {
                        "inputPrice": 150,
                        "outputPrice": 600,
                        "contextMax": 272_000,
                        "maxPromptTokens": 272_000,
                        "batchSize": 1_000_000
                    }
                }
            }
        ]
    });
    let units = json!({
        "units": [
            { "modelId": "gemini-4-carbon", "unit": "ai_credits" },
            { "modelId": "gpt-6-sol", "unit": "ai_credits" },
            { "modelId": "gpt-5.3-codex", "unit": "ai_credits" }
        ]
    });

    let catalog = models::parse_catalog(&sdk_list, Some(&units));
    let carbon = catalog.iter().find(|m| m.id == "gemini-4-carbon").unwrap();
    assert_eq!(
        carbon.context_tiers.iter().map(|t| (t.id.as_str(), t.label.as_str())).collect::<Vec<_>>(),
        [("default", "200K"), ("long_context", "1M")]
    );
    let cp = carbon.pricing.as_ref().unwrap();
    assert_eq!(cp.cost_tier.as_deref(), Some("medium"));
    assert_eq!((cp.tiers["long_context"].input, cp.tiers["long_context"].output), (200.0, 1000.0));

    let sol = catalog.iter().find(|m| m.id == "gpt-6-sol").unwrap();
    assert_eq!(
        sol.context_tiers.iter().map(|t| (t.id.as_str(), t.label.as_str())).collect::<Vec<_>>(),
        [("default", "272K"), ("long_context", "1M")]
    );

    let codex = catalog.iter().find(|m| m.id == "gpt-5.3-codex").unwrap();
    assert!(codex.context_tiers.is_empty(), "single-tier model must not get a synthetic long_context tier");
}

#[test]
fn headless_and_acp_args_roundtrip_while_preserving_user_flags() {
    assert_eq!(headless_args(&["--acp".into()]), vec!["--headless", "--no-auto-update", "--stdio"]);
    assert_eq!(
        headless_args(&["--log-level".into(), "debug".into(), "--headless".into(), "--stdio".into()]),
        vec!["--log-level", "debug", "--headless", "--stdio", "--no-auto-update"]
    );
    assert_eq!(
        acp_args(&[
            "--headless".into(),
            "--no-auto-update".into(),
            "--stdio".into(),
            "--context".into(),
            "long_context".into()
        ]),
        vec!["--acp", "--context", "long_context"]
    );
    let spec = crate::providers::provider::builtin_spec("copilot").unwrap();
    assert_eq!(spec.driver, Driver::Copilot);
    let fallback = acp_fallback_spec(&spec);
    assert_eq!(fallback.driver, Driver::Acp);
    assert_eq!(fallback.args, vec!["--acp"]);
}

#[test]
fn catalog_data_roundtrips_models_efforts_context_tiers_and_pricing() {
    let entries = models::parse_catalog(&sample_models_list(), Some(&sample_price_units()));
    let defaults = UserDefaults::default();
    let settings = Settings::new(&entries, &defaults);
    let saved = crate::providers::catalogs::CatalogData {
        config: config::options_of(&json!({ "configOptions": models::config_options(&entries, &settings) })),
        thought_levels: models::per_model_options(&entries, &defaults)
            .into_iter()
            .map(|(id, opts)| {
                let parsed =
                    if opts.is_empty() { Vec::new() } else { config::options_of(&json!({ "configOptions": opts })) };
                (id, parsed)
            })
            .collect(),
        refreshed_at_ms: None,
    };

    let restored = models::entries_from_catalog_data(&saved);
    assert_eq!(
        restored.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        entries.iter().map(|m| m.id.as_str()).collect::<Vec<_>>()
    );
    let restored_sol = restored.iter().find(|m| m.id == "gpt-5.6-sol").unwrap();
    let orig_sol = entries.iter().find(|m| m.id == "gpt-5.6-sol").unwrap();
    assert_eq!(restored_sol.name, orig_sol.name);
    assert_eq!(restored_sol.description, orig_sol.description);
    assert_eq!(restored_sol.efforts, orig_sol.efforts);
    assert_eq!(restored_sol.default_effort, orig_sol.default_effort);
    assert_eq!(restored_sol.context_tiers, orig_sol.context_tiers);
    assert_eq!(restored_sol.default_context_tokens, orig_sol.default_context_tokens);
    assert_eq!(restored_sol.max_context_tokens, orig_sol.max_context_tokens);
    assert_eq!(restored_sol.pricing, orig_sol.pricing);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resume_session_uses_cached_catalog_without_calling_models_list() {
    struct NoModelsServer {
        models_calls: Mutex<usize>,
    }

    impl Handler for NoModelsServer {
        fn on_notification(&self, _: &str, _: Value) {}

        fn on_request(&self, method: &str, params: Value) -> Result<Value, (i64, String)> {
            match method {
                "connect" => Ok(json!({ "version": "1.0.124" })),
                "models.list" | "models.listTokenPriceUnits" => {
                    *self.models_calls.lock() += 1;
                    Err((codes::INTERNAL_ERROR, "network error: ETIMEDOUT".into()))
                }
                "user.settings.get" => Ok(json!({ "settings": {} })),
                "commands.list" => Ok(json!({ "commands": [] })),
                "skills.discover" => Ok(json!({ "skills": [] })),
                "session.resume" => Ok(json!({ "sessionId": params["sessionId"] })),
                "session.model.getCurrent" => Ok(json!({
                    "modelId": "gpt-5.6-sol",
                    "reasoningEffort": "high",
                    "contextTier": "long_context",
                })),
                "session.getMessages" => Ok(json!({ "events": [] })),
                "session.usage.getMetrics" => Ok(json!({})),
                _ => Err((codes::METHOD_NOT_FOUND, format!("unexpected {method}"))),
            }
        }
    }

    let cache = Arc::new(crate::native::copilot::catalog::CatalogCache::default());
    let key = "test-cache-fresh-resume-key".to_owned();
    let entries = Arc::new(models::parse_catalog(&sample_models_list(), Some(&sample_price_units())));
    cache.store(&key, entries);
    let fetched_before = cache.get(&key).unwrap().fetched_at;

    let server = Arc::new(NoModelsServer { models_calls: Mutex::new(0) });
    let updates = Arc::new(CollectUpdates(Mutex::new(Vec::new())));
    let srv_peer_slot = Arc::new(Mutex::new(None));
    let srv_peer_slot_c = srv_peer_slot.clone();
    let srv_clone = server.clone();
    let client = crate::native::copilot::attach_with_context(
        updates,
        Vec::new(),
        Some(key.clone()),
        cache.clone(),
        move |events| {
            let (a, b) = tokio::io::duplex(1 << 16);
            let (ar, aw) = tokio::io::split(a);
            let (br, bw) = tokio::io::split(b);
            *srv_peer_slot_c.lock() = Some(Peer::connect_framed(br, bw, srv_clone, Framing::ContentLength));
            Ok(Peer::connect_framed(ar, aw, events, Framing::ContentLength))
        },
    )
    .unwrap();

    let _: Value = client.request("initialize", json!({}), None).await.unwrap();
    let loaded: Value = client
        .request("session/load", json!({ "sessionId": "cop-cached-1", "cwd": "/tmp", "mcpServers": [] }), None)
        .await
        .unwrap();
    assert_eq!(loaded["sessionId"], "cop-cached-1");
    assert_eq!(*server.models_calls.lock(), 0, "resume_session must not call models.list on a fresh cache hit");

    let opts = config::options_of(&loaded);
    assert_eq!(opts.iter().find(|o| o.id == "model").unwrap().current.as_deref(), Some("gpt-5.6-sol"));
    assert_eq!(opts.iter().find(|o| o.id == "reasoning_effort").unwrap().current.as_deref(), Some("high"));
    assert_eq!(opts.iter().find(|o| o.id == "context_tier").unwrap().current.as_deref(), Some("long_context"));
    assert_eq!(cache.get(&key).unwrap().fetched_at, fetched_before, "reading a cached catalog must not extend its TTL");
}

#[test]
fn fallback_for_rpc_error_treats_rate_limits_and_data_timeouts_as_transient() {
    let rate_limit = ide_jsonrpc::RpcError::Server {
        code: codes::INTERNAL_ERROR,
        message: "HTTP 429 Too Many Requests".into(),
        data: None,
    };
    assert_eq!(
        crate::native::copilot::discover::fallback_for_rpc_error(&rate_limit, true),
        crate::native::copilot::discover::AcpFallback::None
    );

    let data_rate_limit = ide_jsonrpc::RpcError::Server {
        code: codes::INTERNAL_ERROR,
        message: "Internal error".into(),
        data: Some(json!({ "details": "upstream rate limit exceeded (429)" })),
    };
    assert_eq!(
        crate::native::copilot::discover::fallback_for_rpc_error(&data_rate_limit, true),
        crate::native::copilot::discover::AcpFallback::None
    );

    let data_timeout = ide_jsonrpc::RpcError::Server {
        code: codes::INTERNAL_ERROR,
        message: "Internal error".into(),
        data: Some(json!({ "details": "upstream request timed out" })),
    };
    assert_eq!(
        crate::native::copilot::discover::fallback_for_rpc_error(&data_timeout, true),
        crate::native::copilot::discover::AcpFallback::None
    );

    let proto =
        ide_jsonrpc::RpcError::Server { code: codes::METHOD_NOT_FOUND, message: "Method not found".into(), data: None };
    assert_eq!(
        crate::native::copilot::discover::fallback_for_rpc_error(&proto, true),
        crate::native::copilot::discover::AcpFallback::Sticky
    );
}

#[test]
fn parse_token_label_and_custom_context_tiers_roundtrip() {
    assert_eq!(models::parse_token_label("200K"), Some(200_000));
    assert_eq!(models::parse_token_label("1M"), Some(1_000_000));
    assert_eq!(models::parse_token_label("1.5M tokens"), Some(1_500_000));
    assert_eq!(models::parse_token_label("128k ctx"), Some(128_000));
    assert_eq!(models::parse_token_label("GPT-4 128K"), Some(128_000));
    assert_eq!(models::parse_token_label("1,000,000"), Some(1_000_000));
    assert_eq!(models::parse_token_label("custom"), None);

    let saved = crate::providers::catalogs::CatalogData {
        config: config::options_of(&json!({
            "configOptions": [{
                "id": MODEL,
                "name": "Model",
                "category": MODEL,
                "currentValue": "custom-m",
                "options": [{ "value": "custom-m", "name": "Custom Model" }]
            }]
        })),
        thought_levels: [(
            "custom-m".into(),
            config::options_of(&json!({
                "configOptions": [{
                    "id": CONTEXT_TIER,
                    "name": "Context Size",
                    "category": CONTEXT_TIER,
                    "currentValue": "default",
                    "options": [
                        { "value": "default", "name": "200K", "description": "Standard tier" },
                        { "value": "extended", "name": "Extended", "description": "Future custom tier" }
                    ]
                }]
            })),
        )]
        .into_iter()
        .collect(),
        refreshed_at_ms: None,
    };
    let restored = models::entries_from_catalog_data(&saved);
    let m = restored.iter().find(|e| e.id == "custom-m").unwrap();
    assert_eq!(m.context_tiers.len(), 2);
    assert_eq!(m.context_tiers[0].description, "Standard tier");
    assert_eq!(m.context_tiers[1].id, "extended");
    assert_eq!(m.context_tiers[1].tokens, 0);
    assert_eq!(m.context_tiers[1].description, "Future custom tier");
    assert_eq!(m.context_tokens(Some("extended")), Some(200_000));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resume_session_background_refresh_updates_all_concurrently_resumed_sessions() {
    struct CollectSessionUpdates(Mutex<Vec<(String, Value)>>);

    impl Handler for CollectSessionUpdates {
        fn on_notification(&self, method: &str, params: Value) {
            if method == "session/update"
                && let Some(sid) = params["sessionId"].as_str()
            {
                self.0.lock().push((sid.to_owned(), params["update"].clone()));
            }
        }

        fn on_request(&self, method: &str, _params: Value) -> Result<Value, (i64, String)> {
            Err((codes::METHOD_NOT_FOUND, format!("unexpected {method}")))
        }
    }

    struct DelayedServer {
        models_calls: Mutex<usize>,
    }

    impl Handler for DelayedServer {
        fn on_notification(&self, _: &str, _: Value) {}

        fn on_request(&self, method: &str, params: Value) -> Result<Value, (i64, String)> {
            match method {
                "connect" => Ok(json!({ "version": "1.0.124" })),
                "models.list" => {
                    *self.models_calls.lock() += 1;
                    std::thread::sleep(Duration::from_millis(80));
                    Ok(sample_models_list())
                }
                "models.listTokenPriceUnits" => Ok(sample_price_units()),
                "user.settings.get" => Ok(json!({ "settings": {} })),
                "commands.list" => Ok(json!({ "commands": [] })),
                "skills.discover" => Ok(json!({ "skills": [] })),
                "session.resume" => Ok(json!({ "sessionId": params["sessionId"] })),
                "session.model.getCurrent" => Ok(json!({
                    "modelId": "gpt-5.6-sol",
                    "reasoningEffort": "high",
                    "contextTier": "long_context",
                })),
                "session.getMessages" => Ok(json!({ "events": [] })),
                "session.usage.getMetrics" => Ok(json!({})),
                _ => Err((codes::METHOD_NOT_FOUND, format!("unexpected {method}"))),
            }
        }
    }

    let cache = Arc::new(crate::native::copilot::catalog::CatalogCache::default());
    let key = "test-cache-multi-session-refresh-key".to_owned();
    let stale_only = models::parse_catalog(
        &json!({
            "models": [{
                "id": "gemini-4-carbon",
                "name": "Gemini 4 Carbon",
                "supportedReasoningEfforts": ["low", "medium", "high"],
                "defaultReasoningEffort": "medium"
            }]
        }),
        None,
    );
    cache.insert_stale(key.clone(), Arc::new(stale_only));

    let server = Arc::new(DelayedServer { models_calls: Mutex::new(0) });
    let updates = Arc::new(CollectSessionUpdates(Mutex::new(Vec::new())));
    let srv_peer_slot = Arc::new(Mutex::new(None));
    let srv_peer_slot_c = srv_peer_slot.clone();
    let srv_clone = server.clone();
    let client = crate::native::copilot::attach_with_context(
        updates.clone(),
        Vec::new(),
        Some(key.clone()),
        cache.clone(),
        move |events| {
            let (a, b) = tokio::io::duplex(1 << 16);
            let (ar, aw) = tokio::io::split(a);
            let (br, bw) = tokio::io::split(b);
            *srv_peer_slot_c.lock() = Some(Peer::connect_framed(br, bw, srv_clone, Framing::ContentLength));
            Ok(Peer::connect_framed(ar, aw, events, Framing::ContentLength))
        },
    )
    .unwrap();

    let _: Value = client.request("initialize", json!({}), None).await.unwrap();
    let _: Value = client
        .request("session/load", json!({ "sessionId": "cop-stale-a", "cwd": "/tmp", "mcpServers": [] }), None)
        .await
        .unwrap();
    let _: Value = client
        .request("session/load", json!({ "sessionId": "cop-stale-b", "cwd": "/tmp", "mcpServers": [] }), None)
        .await
        .unwrap();

    let mut seen_a = false;
    let mut seen_b = false;
    for _ in 0..100 {
        {
            let list = updates.0.lock();
            seen_a = list.iter().any(|(sid, u)| sid == "cop-stale-a" && u["sessionUpdate"] == "config_option_update");
            seen_b = list.iter().any(|(sid, u)| sid == "cop-stale-b" && u["sessionUpdate"] == "config_option_update");
        }
        if seen_a && seen_b {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(seen_a, "first resumed session must receive config_option_update");
    assert!(seen_b, "second resumed session queued during refresh must also receive config_option_update");
    assert_eq!(*server.models_calls.lock(), 1, "both sessions must share a single background models.list call");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resume_session_with_stale_cache_returns_immediately_and_refreshes_in_background() {
    struct DelayedRefreshServer {
        models_calls: Mutex<usize>,
    }

    impl Handler for DelayedRefreshServer {
        fn on_notification(&self, _: &str, _: Value) {}

        fn on_request(&self, method: &str, params: Value) -> Result<Value, (i64, String)> {
            match method {
                "connect" => Ok(json!({ "version": "1.0.124" })),
                "models.list" => {
                    *self.models_calls.lock() += 1;
                    std::thread::sleep(Duration::from_millis(80));
                    Ok(sample_models_list())
                }
                "models.listTokenPriceUnits" => Ok(sample_price_units()),
                "user.settings.get" => Ok(json!({ "settings": {} })),
                "commands.list" => Ok(json!({ "commands": [] })),
                "skills.discover" => Ok(json!({ "skills": [] })),
                "session.resume" => Ok(json!({ "sessionId": params["sessionId"] })),
                "session.model.getCurrent" => Ok(json!({
                    "modelId": "gpt-5.6-sol",
                    "reasoningEffort": "max",
                    "contextTier": "long_context",
                })),
                "session.getMessages" => Ok(json!({ "events": [] })),
                "session.usage.getMetrics" => Ok(json!({})),
                _ => Err((codes::METHOD_NOT_FOUND, format!("unexpected {method}"))),
            }
        }
    }

    // Seed a stale catalog missing `gpt-5.6-sol` (simulating a cold-start `models.json` entry).
    let cache = Arc::new(crate::native::copilot::catalog::CatalogCache::default());
    let key = "test-cache-stale-resume-key".to_owned();
    let stale_only = models::parse_catalog(
        &json!({
            "models": [{
                "id": "gemini-4-carbon",
                "name": "Gemini 4 Carbon",
                "supportedReasoningEfforts": ["low", "medium", "high"],
                "defaultReasoningEffort": "medium"
            }]
        }),
        None,
    );
    cache.insert_stale(key.clone(), Arc::new(stale_only));

    let server = Arc::new(DelayedRefreshServer { models_calls: Mutex::new(0) });
    let updates = Arc::new(CollectUpdates(Mutex::new(Vec::new())));
    let srv_peer_slot = Arc::new(Mutex::new(None));
    let srv_peer_slot_c = srv_peer_slot.clone();
    let srv_clone = server.clone();
    let client = crate::native::copilot::attach_with_context(
        updates.clone(),
        Vec::new(),
        Some(key.clone()),
        cache.clone(),
        move |events| {
            let (a, b) = tokio::io::duplex(1 << 16);
            let (ar, aw) = tokio::io::split(a);
            let (br, bw) = tokio::io::split(b);
            *srv_peer_slot_c.lock() = Some(Peer::connect_framed(br, bw, srv_clone, Framing::ContentLength));
            Ok(Peer::connect_framed(ar, aw, events, Framing::ContentLength))
        },
    )
    .unwrap();

    let _: Value = client.request("initialize", json!({}), None).await.unwrap();
    let started = std::time::Instant::now();
    let loaded: Value = client
        .request("session/load", json!({ "sessionId": "cop-stale-1", "cwd": "/tmp", "mcpServers": [] }), None)
        .await
        .unwrap();
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(75),
        "session/load should not wait for delayed models.list refresh (took {elapsed:?})"
    );
    let initial_opts = config::options_of(&loaded);
    assert_eq!(initial_opts.iter().find(|o| o.id == "model").unwrap().current.as_deref(), Some("gpt-5.6-sol"));

    // Wait for the background refresh to publish `config_option_update` with the full catalog.
    let mut refreshed = None;
    for _ in 0..100 {
        refreshed = updates.0.lock().iter().find(|u| u["sessionUpdate"] == "config_option_update").cloned();
        if refreshed.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let refreshed = refreshed.expect("expected background config_option_update");
    let opts = config::options_of(&refreshed);
    assert_eq!(opts.iter().find(|o| o.id == "model").unwrap().current.as_deref(), Some("gpt-5.6-sol"));
    assert_eq!(opts.iter().find(|o| o.id == "reasoning_effort").unwrap().current.as_deref(), Some("max"));
    assert_eq!(opts.iter().find(|o| o.id == "context_tier").unwrap().current.as_deref(), Some("long_context"));
    assert_eq!(*server.models_calls.lock(), 1);
    assert!(cache.get(&key).is_some_and(|c| c.is_fresh()));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn discover_timeout_and_transient_network_errors_never_request_sticky_acp_fallback() {
    let tmp = tempfile::tempdir().unwrap();
    let make_script = |name: &str, body: &str| {
        let path = tmp.path().join(name);
        std::fs::write(&path, body).unwrap();
        ide_core::script::make_executable(&path);
        crate::providers::provider::ProviderSpec {
            id: "copilot".into(),
            name: "GitHub Copilot".into(),
            driver: Driver::Copilot,
            command: path.to_string_lossy().into_owned(),
            args: vec!["--headless".into(), "--no-auto-update".into(), "--stdio".into()],
            additional_args_len: 0,
            service: None,
            env: Vec::new(),
            login_hint: String::new(),
            source: crate::AgentSource::Builtin,
            base: None,
            managed_cli: None,
        }
    };

    // 1. Handshake (`connect`) succeeds, then `models.list` stalls past timeout -> `AcpFallback::None`.
    let stalled_models = make_script(
        "copilot-stalled-models",
        r#"#!/usr/bin/env python3
import json, sys, time

def send(obj):
    data = json.dumps(obj).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {len(data)}\r\n\r\n".encode("ascii") + data)
    sys.stdout.buffer.flush()

while True:
    length = None
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            sys.exit(0)
        line = line.strip()
        if not line:
            break
        if line.lower().startswith(b"content-length:"):
            length = int(line.split(b":", 1)[1].strip())
    if length is None:
        continue
    msg = json.loads(sys.stdin.buffer.read(length).decode("utf-8"))
    if msg.get("method") == "connect":
        send({"jsonrpc": "2.0", "id": msg["id"], "result": {"version": "1.0.124"}})
    elif msg.get("method") == "models.list":
        time.sleep(10)
"#,
    );
    let cache = Arc::new(crate::native::copilot::catalog::CatalogCache::default());
    let err = crate::native::copilot::discover::discover_with_timeout(
        stalled_models,
        tmp.path().to_path_buf(),
        cache.clone(),
        Duration::from_millis(500),
    )
    .await
    .err()
    .expect("expected timeout");
    assert_eq!(err.acp_fallback, crate::native::copilot::discover::AcpFallback::None);

    // 2. Binary stalls before `connect` responds -> `AcpFallback::Once` (never `Sticky`).
    let stalled_handshake =
        make_script("copilot-stalled-handshake", "#!/usr/bin/env python3\nimport time\ntime.sleep(10)\n");
    let err = crate::native::copilot::discover::discover_with_timeout(
        stalled_handshake,
        tmp.path().to_path_buf(),
        cache.clone(),
        Duration::from_millis(500),
    )
    .await
    .err()
    .expect("expected timeout");
    assert_eq!(err.acp_fallback, crate::native::copilot::discover::AcpFallback::Once);

    // 3. Handshake succeeds, then `models.list` fails with ETIMEDOUT -> `AcpFallback::None`.
    let transient_net = make_script(
        "copilot-transient-net",
        r#"#!/usr/bin/env python3
import json, sys

def send(obj):
    data = json.dumps(obj).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {len(data)}\r\n\r\n".encode("ascii") + data)
    sys.stdout.buffer.flush()

while True:
    length = None
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            sys.exit(0)
        line = line.strip()
        if not line:
            break
        if line.lower().startswith(b"content-length:"):
            length = int(line.split(b":", 1)[1].strip())
    if length is None:
        continue
    msg = json.loads(sys.stdin.buffer.read(length).decode("utf-8"))
    if msg.get("method") == "connect":
        send({"jsonrpc": "2.0", "id": msg["id"], "result": {"version": "1.0.124"}})
    elif msg.get("method") == "models.list":
        send({"jsonrpc": "2.0", "id": msg["id"], "error": {"code": -32603, "message": "network error: ETIMEDOUT"}})
"#,
    );
    let err = crate::native::copilot::discover::discover_with_timeout(
        transient_net,
        tmp.path().to_path_buf(),
        cache,
        Duration::from_secs(3),
    )
    .await
    .err()
    .expect("expected transient network error");
    assert_eq!(err.acp_fallback, crate::native::copilot::discover::AcpFallback::None);
}
