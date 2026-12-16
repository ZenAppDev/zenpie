use serde_json::{Value, json};
use zenpie_api::McpServerInfo;

use super::provider_router::{CustomProviderPreset, parse_custom_provider_presets};
use super::*;

fn sample_builtins() -> Vec<CustomProviderPreset> {
    vec![
        CustomProviderPreset {
            id: "openai".into(),
            label: "OpenAI".into(),
            kind: "openai".into(),
            protocols: vec!["openai_chat".into()],
            base_url: "https://api.openai.com".into(),
            builtin: true,
        },
        CustomProviderPreset {
            id: "anthropic".into(),
            label: "Anthropic".into(),
            kind: "anthropic".into(),
            protocols: vec!["anthropic_messages".into()],
            base_url: "https://api.anthropic.com".into(),
            builtin: true,
        },
        CustomProviderPreset {
            id: "gemini".into(),
            label: "Gemini".into(),
            kind: "gemini".into(),
            protocols: vec!["gemini".into()],
            base_url: "https://generativelanguage.googleapis.com/v1beta/openai".into(),
            builtin: true,
        },
    ]
}

#[test]
fn prepare_mcp_call_never_leaks_plaintext_secrets_and_builds_gateway_requests() {
    let secrets = vec![
        PreparedMcpSecret {
            kind: "env".into(),
            name: "API_TOKEN".into(),
            bearer: false,
            secret: Some("super secret value".into()),
            existing_pool: Some("mcp-demo-env-0".into()),
            has_existing_secret: true,
        },
        PreparedMcpSecret {
            kind: "env".into(),
            name: "KEPT_KEY".into(),
            bearer: false,
            secret: None,
            existing_pool: Some("mcp-demo-env-1".into()),
            has_existing_secret: true,
        },
    ];
    let dbg = format!("{:?}", secrets[0]);
    assert!(!dbg.contains("super secret value"));
    assert!(dbg.contains("<redacted>"));

    let mut values = serde_json::Map::new();
    values.insert("transport".into(), json!("stdio"));
    values.insert("label".into(), json!("Demo Stdio"));
    values.insert("command".into(), json!("uvx"));
    values.insert("args".into(), json!(["mcp-server", "--profile", "dev"]));

    let call = build_prepare_mcp_call("edit", &values, &secrets);
    let wire = serde_json::to_string(&call).expect("serialize call");
    assert!(
        !wire.contains("super secret value"),
        "prepare_mcp_server call to plugin must never include plaintext secrets: {wire}"
    );
    assert_eq!(call["action"], "prepare_mcp_server");
    assert_eq!(call["input"]["secrets"][0]["has_value"], true);
    assert_eq!(call["input"]["secrets"][0]["keep_existing"], false);
    assert_eq!(call["input"]["secrets"][1]["has_value"], false);
    assert_eq!(call["input"]["secrets"][1]["keep_existing"], true);

    let prepared = json!({
        "id": "demo",
        "label": "Demo Stdio",
        "transport": "stdio",
        "url": "",
        "command": "uvx",
        "args": ["mcp-server", "--profile", "dev"]
    });
    let add_req = add_request_from_prepared("mcp-hub", &prepared, &secrets, vec!["claude".into()])
        .expect("build add req");
    assert_eq!(add_req.id.as_deref(), Some("demo"));
    assert_eq!(add_req.command.as_deref(), Some("uvx"));
    assert_eq!(add_req.args, ["mcp-server", "--profile", "dev"]);
    assert_eq!(add_req.env.len(), 2);
    assert_eq!(add_req.env[0].secret.as_deref(), Some("super secret value"));
    assert_eq!(add_req.env[1].secret, None);

    let upd_req = update_request_from_prepared("mcp-hub", &prepared, &secrets).expect("build upd");
    assert_eq!(upd_req.command.as_deref(), Some("uvx"));
    assert_eq!(upd_req.url, None);
    assert_eq!(upd_req.env.as_ref().expect("env").len(), 2);

    let http_prepared = json!({
        "id": "",
        "label": "Local HTTP",
        "transport": "http",
        "url": "http://127.0.0.1:17321/mcp",
        "command": "",
        "args": []
    });
    let hdr_secrets = vec![PreparedMcpSecret {
        kind: "header".into(),
        name: "authorization".into(),
        bearer: true,
        secret: Some("tok-123".into()),
        existing_pool: None,
        has_existing_secret: false,
    }];
    let http_add =
        add_request_from_prepared("mcp-hub", &http_prepared, &hdr_secrets, vec![]).expect("http");
    assert_eq!(http_add.id, None);
    assert_eq!(http_add.url, "http://127.0.0.1:17321/mcp");
    assert!(http_add.command.is_none());
    assert_eq!(http_add.auth_headers.len(), 1);
    assert!(http_add.auth_headers[0].bearer);
    assert_eq!(http_add.auth_headers[0].secret.as_deref(), Some("tok-123"));
}

#[test]
fn router_settings_roundtrip() {
    let decision_cfg = json!({
        "enabled": true,
        "kind": "systemone",
        "model": "jev-latest",
        "min_confidence": 0.6
    });
    let r0 = json!({
        "routes": [
            {
                "name": "MiniMax-M4",
                "strategy": "failover",
                "decision": decision_cfg,
                "candidates": [{
                    "id": "mm-primary",
                    "description": "Primary MiniMax candidate",
                    "plugin": "provider-minimax",
                    "provider": "minimax-cn",
                    "model": "MiniMax-M4"
                }]
            },
            {
                "name": "baidu/ernie-5.5-flash-preview",
                "strategy": "failover",
                "auto_discovered": true,
                "candidates": [{
                    "plugin": "provider-zenmux",
                    "provider": "zenmux-builder",
                    "model": "baidu/ernie-5.5-flash-preview"
                }]
            }
        ],
        "aliases": {"fast": "MiniMax-M4"},
        "default_route": "MiniMax-M4"
    });
    let routes = router_routes_from_settings(&r0);
    let aliases = router_aliases_from_settings(&r0);
    assert_eq!(routes.len(), 2);
    assert!(!routes[0].auto_discovered);
    assert!(routes[1].auto_discovered);
    assert_eq!(routes[0].decision.as_ref(), Some(&decision_cfg));
    assert_eq!(routes[0].candidates[0].id.as_deref(), Some("mm-primary"));
    assert_eq!(
        routes[0].candidates[0].description.as_deref(),
        Some("Primary MiniMax candidate")
    );
    assert_eq!(aliases.get("fast").map(String::as_str), Some("MiniMax-M4"));
    let r1 = apply_router_settings(&r0, &routes, Some("MiniMax-M4"), &aliases);
    assert_eq!(router_routes_from_settings(&r1), routes);
    assert!(r1["routes"][0].get("auto_discovered").is_none());
    assert_eq!(r1["routes"][1]["auto_discovered"], true);
    assert_eq!(r1["routes"][0]["decision"], decision_cfg);
    assert_eq!(r1["routes"][0]["candidates"][0]["id"], "mm-primary");
    assert_eq!(
        r1["routes"][0]["candidates"][0]["description"],
        "Primary MiniMax candidate"
    );
    assert_eq!(r1["default_route"], "MiniMax-M4");
}

/// Mirrors `provider-std` `instances()` object resolution in `zenpie-plugins`.
fn plugin_instances(
    settings: &Value,
    builtins: &[CustomProviderPreset],
) -> Vec<(String, String, String)> {
    match settings.get("instances").and_then(Value::as_object) {
        Some(map) if !map.is_empty() => map
            .iter()
            .map(|(id, v)| {
                let field = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
                (
                    id.clone(),
                    field("kind").unwrap_or_else(|| "openai".into()),
                    field("base_url").unwrap_or_default(),
                )
            })
            .collect(),
        _ => builtins
            .iter()
            .map(|b| (b.id.clone(), b.kind.clone(), b.base_url.clone()))
            .collect(),
    }
}

fn has(list: &[(String, String, String)], id: &str, kind: &str, base: &str) -> bool {
    list.iter()
        .any(|(i, k, b)| i == id && k == kind && b == base)
}

#[test]
fn parse_custom_provider_presets_extracts_builtins_templates_and_protocols() {
    let raw = json!({
        "ok": true,
        "builtins": [{"id": "openai", "label": "OpenAI", "kind": "openai", "protocols": ["openai_chat"], "base_url": "https://api.openai.com", "builtin": true}],
        "templates": [{"id": "deepseek", "label": "DeepSeek", "kind": "openai", "protocols": ["openai_chat"], "base_url": "https://api.deepseek.com", "builtin": false}],
        "protocols": [{"id": "openai", "label": "OpenAI 兼容"}, {"id": "anthropic", "label": "Claude"}]
    });
    let parsed = parse_custom_provider_presets(&raw);
    assert_eq!(parsed.builtins.len(), 1);
    assert_eq!(parsed.builtins[0].id, "openai");
    assert_eq!(parsed.templates.len(), 1);
    assert_eq!(parsed.templates[0].id, "deepseek");
    assert_eq!(parsed.protocols.len(), 2);
}

#[test]
fn upsert_provider_std_instance_validates_and_extracts_host() {
    let builtins = sample_builtins();
    let (next, host) = upsert_provider_std_instance(
        &json!({}),
        &builtins,
        "deepseek",
        "DeepSeek",
        "openai",
        "https://api.deepseek.com",
    )
    .expect("upsert");
    assert_eq!(host.as_deref(), Some("api.deepseek.com"));
    assert_eq!(next["instances"]["deepseek"]["kind"], "openai");
    assert_eq!(next["instances"]["deepseek"]["label"], "DeepSeek");
    let after = remove_provider_std_instance(&next, &builtins, "deepseek");
    assert!(after["instances"].get("deepseek").is_none());
    assert!(
        upsert_provider_std_instance(&json!({}), &builtins, "Bad Id", "", "openai", "x").is_err()
    );
}

#[test]
fn provider_std_instance_added_from_ui_is_seen_by_plugin_and_keeps_builtins() {
    let builtins = sample_builtins();
    let (next, _) = upsert_provider_std_instance(
        &json!({}),
        &builtins,
        "relay",
        "Relay",
        "anthropic",
        "https://relay.example.com/api",
    )
    .expect("upsert");
    let seen = plugin_instances(&next, &builtins);
    assert!(has(
        &seen,
        "relay",
        "anthropic",
        "https://relay.example.com/api"
    ));
    assert!(has(&seen, "openai", "openai", "https://api.openai.com"));
    assert!(has(
        &seen,
        "anthropic",
        "anthropic",
        "https://api.anthropic.com"
    ));
    assert_eq!(seen.len(), 4);
    let custom: Vec<_> = provider_std_instances(&next)
        .into_iter()
        .filter(|i| !i.is_builtin_default(&builtins))
        .map(|i| i.id)
        .collect();
    assert_eq!(custom, ["relay"]);
}

#[test]
fn provider_std_upsert_keeps_instances_configured_elsewhere() {
    let builtins = sample_builtins();
    let current = json!({"instances": {
        "relay-openai": {"kind": "openai", "base_url": "https://relay.example.com/api"}
    }});
    let (next, _) = upsert_provider_std_instance(
        &current,
        &builtins,
        "relay-anthropic",
        "",
        "anthropic",
        "https://relay.example.com/api",
    )
    .expect("upsert");
    let seen = plugin_instances(&next, &builtins);
    assert!(has(
        &seen,
        "relay-openai",
        "openai",
        "https://relay.example.com/api"
    ));
    assert!(has(
        &seen,
        "relay-anthropic",
        "anthropic",
        "https://relay.example.com/api"
    ));
    assert_eq!(seen.len(), 2);
    assert_eq!(
        next["instances"]["relay-anthropic"]["label"],
        "relay-anthropic"
    );
}

#[test]
fn mcp_dedup_matches_url_canonical_id_and_registry_slug() {
    assert_eq!(
        normalize_mcp_url("HTTPS://MCP.Context7.com:443/mcp/"),
        "https://mcp.context7.com/mcp"
    );

    let installed = vec![McpServerInfo {
        plugin_id: "mcp-hub".into(),
        id: "context7".into(),
        label: "Context7".into(),
        url: "https://mcp.context7.com/mcp".into(),
        command: None,
        args: Vec::new(),
        env: Vec::new(),
        auth_pool: None,
        auth_headers: vec![],
        source: Some(json!({"kind": "registry", "registry_name": "io.github.upstash/context7"})),
        canonical_slug: Some("context7".into()),
        oauth: None,
    }];
    assert!(
        find_installed_mcp_server(
            &installed,
            None,
            None,
            Some("io.github.upstash/context7"),
            Some("context7")
        )
        .is_some()
    );
    assert!(
        find_installed_mcp_server(
            &installed,
            None,
            Some("https://MCP.CONTEXT7.COM/mcp/"),
            None,
            None
        )
        .is_some()
    );
    assert!(
        find_installed_mcp_server(
            &installed,
            Some("context7"),
            Some("https://other.example.com/mcp"),
            None,
            None
        )
        .is_some()
    );
    assert!(
        find_installed_mcp_server(
            &installed,
            Some("github"),
            Some("https://api.githubcopilot.com/mcp"),
            Some("com.github/github-mcp-server"),
            Some("github")
        )
        .is_none()
    );
}

#[test]
fn external_idp_host_requires_exact_https_host_and_ignores_plain_http() {
    let payload = json!({
        "local_import": {
            "kv": {
                "kirocli:external-idp:token": json!({
                    "access_token": "at",
                    "client_id": "cid",
                    "issuer_url": "https://IdP.Corp.Example"
                }).to_string()
            }
        }
    })
    .to_string();
    assert_eq!(
        external_idp_host(&payload).as_deref(),
        Some("idp.corp.example")
    );
    let insecure = json!({"token_endpoint":"http://idp.corp.example/token"}).to_string();
    assert_eq!(external_idp_host(&insecure), None);
}

#[test]
fn provider_local_import_and_host_grant_finish_trigger_mutation_creds_and_model_refresh() {
    let finish_req = ProviderFinishRequest {
        auth_id: "auth-1".into(),
        input: "{}".into(),
        label: "work".into(),
    };
    let source = crate::local_import::ProbedLocalSource {
        id: "cli-cache".into(),
        label: "Local CLI".into(),
        description: None,
        kind: crate::local_import::LocalSourceKind::JsonFile {
            companion_from_field: None,
        },
        declared_path: "$HOME/.demo/token.json".into(),
        allowed_paths: vec!["$HOME/.demo/token.json".into()],
        detected_path: None,
        fallback_display_path: None,
    };

    let local_import = Request::ProviderFinishLocalImport {
        plugin: "provider-demo".into(),
        provider: "demo-oauth".into(),
        req: finish_req.clone(),
        source,
    };
    assert!(is_mutating(&local_import));
    assert!(mutates_credentials(&local_import));
    assert_eq!(
        model_refresh_target(&local_import),
        Some((Some("provider-demo".into()), Some("demo-oauth".into())))
    );

    let grant_finish = Request::GrantProviderHostAndFinish {
        plugin: "provider-demo".into(),
        provider: "demo-sso".into(),
        req: finish_req,
        host: "idp.corp.example".into(),
    };
    assert!(is_mutating(&grant_finish));
    assert!(mutates_credentials(&grant_finish));
    assert_eq!(
        model_refresh_target(&grant_finish),
        Some((Some("provider-demo".into()), Some("demo-sso".into())))
    );

    let auth_step1 = Request::ProviderAuthorize {
        plugin: "provider-demo".into(),
        provider: "demo-sso".into(),
        method: "device".into(),
    };
    assert!(!is_mutating(&auth_step1));
    assert!(!mutates_credentials(&auth_step1));
    assert_eq!(model_refresh_target(&auth_step1), None);
}

#[test]
fn router_settings_roundtrip_preserves_route_reasoning_efforts() {
    let raw = json!({
        "routes": [
            {
                "name": "coding-custom",
                "strategy": "failover",
                "reasoning_efforts": ["high", "low", "high", "invalid"],
                "candidates": [{
                    "plugin": "provider-std",
                    "provider": "openai",
                    "model": "gpt-5"
                }]
            },
            {
                "name": "coding-auto",
                "strategy": "failover",
                "candidates": [{
                    "plugin": "provider-std",
                    "provider": "openai",
                    "model": "gpt-5"
                }]
            }
        ]
    });
    let drafts = router_routes_from_settings(&raw);
    assert_eq!(drafts.len(), 2);
    assert_eq!(drafts[0].reasoning_efforts, vec!["low", "high"]);
    assert!(drafts[1].reasoning_efforts.is_empty());

    let written = apply_router_settings(
        &json!({}),
        &drafts,
        None,
        &std::collections::BTreeMap::new(),
    );
    assert_eq!(
        written["routes"][0]["reasoning_efforts"],
        json!(["low", "high"])
    );
    assert!(
        written["routes"][1].get("reasoning_efforts").is_none(),
        "empty reasoning_efforts should be omitted from legacy router settings"
    );
}
