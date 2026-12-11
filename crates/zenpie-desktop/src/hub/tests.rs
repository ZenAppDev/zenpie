use serde_json::{Value, json};
use zenpie_api::McpServerInfo;

use super::provider_router::PROVIDER_STD_BUILTINS;
use super::*;

#[test]
fn parse_mcp_servers_json_extracts_custom_and_bearer_headers() {
    let raw = r#"{
        "mcpServers": {
            "context7": {
                "url": "https://mcp.context7.com/mcp",
                "headers": {
                    "CONTEXT7_API_KEY": "ctx7sk-abc"
                }
            },
            "github": {
                "httpUrl": "https://api.githubcopilot.com/mcp",
                "headers": {
                    "Authorization": "Bearer ghp_secret_99"
                }
            },
            "local-stdio": {
                "command": "npx",
                "args": ["-y", "demo"]
            }
        }
    }"#;
    let parsed =
        parse_mcp_servers_json(raw, Some("mcp-hub".into()), vec!["claude".into()]).expect("parse");
    assert_eq!(parsed.len(), 2);
    let ctx7 = parsed
        .iter()
        .find(|s| s.id.as_deref() == Some("context7"))
        .expect("ctx7");
    assert_eq!(ctx7.auth_headers.len(), 1);
    assert_eq!(ctx7.auth_headers[0].name, "CONTEXT7_API_KEY");
    assert!(!ctx7.auth_headers[0].bearer);
    assert_eq!(ctx7.auth_headers[0].secret.as_deref(), Some("ctx7sk-abc"));

    let gh = parsed
        .iter()
        .find(|s| s.id.as_deref() == Some("github"))
        .expect("gh");
    assert_eq!(gh.auth_headers[0].name, "Authorization");
    assert!(gh.auth_headers[0].bearer);
    assert_eq!(gh.auth_headers[0].secret.as_deref(), Some("ghp_secret_99"));

    let stdio_only = r#"{"mcpServers":{"x":{"command":"uvx"}}}"#;
    assert!(parse_mcp_servers_json(stdio_only, None, vec![]).is_err());
}

#[test]
fn search_sources_and_router_settings_roundtrip() {
    let initial = json!({
        "servers": [{"id": "context7", "url": "https://mcp.context7.com/mcp"}],
        "search": {
            "mcp_tool": "context7::search",
            "mix": true,
            "sources": [
                "anysearch",
                {"id": "tavily", "kind": "tavily", "enabled": false, "mix": true},
                {"id": "exa", "kind": "exa", "mix": false}
            ]
        }
    });
    let list = search_sources_from_settings(&initial);
    assert_eq!(list.len(), 3);
    assert_eq!(list[0].id, "anysearch");
    assert!(list[0].enabled);
    assert_eq!(list[0].mix, None);
    assert_eq!(list[1].id, "tavily");
    assert!(!list[1].enabled);
    assert_eq!(list[1].mix, Some(true));
    assert_eq!(list[2].id, "exa");
    assert_eq!(list[2].mix, Some(false));
    let next = apply_search_sources_to_settings(&initial, &list);
    assert_eq!(next["servers"], initial["servers"]);
    assert_eq!(next["search"]["mcp_tool"], "context7::search");
    assert_eq!(next["search"]["mix"], true);
    assert_eq!(search_sources_from_settings(&next), list);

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
fn plugin_instances(settings: &Value) -> Vec<(String, String, String)> {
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
        _ => PROVIDER_STD_BUILTINS
            .iter()
            .map(|(id, kind, base)| (id.to_string(), kind.to_string(), base.to_string()))
            .collect(),
    }
}

fn has(list: &[(String, String, String)], id: &str, kind: &str, base: &str) -> bool {
    list.iter()
        .any(|(i, k, b)| i == id && k == kind && b == base)
}

#[test]
fn upsert_provider_std_instance_validates_and_extracts_host() {
    let (next, host) = upsert_provider_std_instance(
        &json!({}),
        "deepseek",
        "DeepSeek",
        "openai",
        "https://api.deepseek.com",
    )
    .expect("upsert");
    assert_eq!(host.as_deref(), Some("api.deepseek.com"));
    assert_eq!(next["instances"]["deepseek"]["kind"], "openai");
    assert_eq!(next["instances"]["deepseek"]["label"], "DeepSeek");
    let after = remove_provider_std_instance(&next, "deepseek");
    assert!(after["instances"].get("deepseek").is_none());
    assert!(upsert_provider_std_instance(&json!({}), "Bad Id", "", "openai", "x").is_err());
}

#[test]
fn provider_std_instance_added_from_ui_is_seen_by_plugin_and_keeps_builtins() {
    let (next, _) = upsert_provider_std_instance(
        &json!({}),
        "relay",
        "Relay",
        "anthropic",
        "https://relay.example.com/api",
    )
    .expect("upsert");
    let seen = plugin_instances(&next);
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
        .filter(|i| !i.is_builtin_default())
        .map(|i| i.id)
        .collect();
    assert_eq!(custom, ["relay"]);
}

#[test]
fn provider_std_upsert_keeps_instances_configured_elsewhere() {
    let current = json!({"instances": {
        "relay-openai": {"kind": "openai", "base_url": "https://relay.example.com/api"}
    }});
    let (next, _) = upsert_provider_std_instance(
        &current,
        "relay-anthropic",
        "",
        "anthropic",
        "https://relay.example.com/api",
    )
    .expect("upsert");
    let seen = plugin_instances(&next);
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
    assert_eq!(canonical_mcp_slug("io.github.upstash/context7"), "context7");
    assert_eq!(canonical_mcp_slug("upstash/context7-mcp"), "context7");
    assert_eq!(canonical_mcp_slug("com.notion/mcp"), "notion");

    let installed = vec![McpServerInfo {
        plugin_id: "mcp-hub".into(),
        id: "context7".into(),
        label: "Context7".into(),
        url: "https://mcp.context7.com/mcp".into(),
        auth_pool: None,
        auth_headers: vec![],
        source: Some(json!({"kind": "manual"})),
    }];
    assert!(
        find_installed_mcp_server(
            &installed,
            None,
            None,
            Some("io.github.upstash/context7"),
            Some("Context7")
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
            Some("mcp-context7"),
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
            Some("GitHub")
        )
        .is_none()
    );
}

#[test]
fn custom_search_hosts_extracts_non_default_hosts() {
    let sources = vec![
        SearchSourceDraft {
            id: "anysearch".into(),
            kind: "anysearch".into(),
            base_url: "https://api.anysearch.com".into(),
            pool: None,
            enabled: true,
            mix: None,
        },
        SearchSourceDraft {
            id: "my-searx".into(),
            kind: "searxng".into(),
            base_url: "https://search.corp.example:8443/search".into(),
            pool: None,
            enabled: true,
            mix: None,
        },
    ];
    assert_eq!(
        custom_search_hosts(&sources),
        vec!["search.corp.example".to_string()]
    );
}

#[test]
fn selectable_search_kinds_hides_added_single_instance_engines_and_dedups_ids() {
    let mk = |id: &str, kind: &str| SearchSourceDraft {
        id: id.into(),
        kind: kind.into(),
        base_url: default_search_base_url(kind).into(),
        pool: Some(id.into()),
        enabled: true,
        mix: None,
    };

    assert_eq!(selectable_search_kinds(&[], None), vec![0, 1, 2, 3, 4]);
    assert_eq!(default_add_search_kind_index(&[], None), 0);
    assert!(already_added_single_instance_names(&[], None).is_empty());

    let partial = vec![mk("anysearch", "anysearch"), mk("tavily", "tavily")];
    assert_eq!(selectable_search_kinds(&partial, None), vec![2, 3, 4]);
    assert_eq!(default_add_search_kind_index(&partial, None), 2);
    assert_eq!(default_add_search_kind_index(&partial, Some("tavily")), 2);
    assert_eq!(
        already_added_single_instance_names(&partial, None),
        vec!["AnySearch", "Tavily"]
    );

    assert_eq!(selectable_search_kinds(&partial, Some(1)), vec![1, 2, 3, 4]);

    let all_five = vec![
        mk("anysearch", "anysearch"),
        mk("tavily", "tavily"),
        mk("exa", "exa"),
        mk("brave", "brave"),
        SearchSourceDraft {
            id: "searxng".into(),
            kind: "searxng".into(),
            base_url: "https://searx.example.com".into(),
            pool: None,
            enabled: true,
            mix: None,
        },
    ];
    assert_eq!(selectable_search_kinds(&all_five, None), vec![4]);
    assert_eq!(default_add_search_kind_index(&all_five, None), 4);
    assert_eq!(
        next_unique_search_source_id(&all_five, "searxng"),
        "searxng-2"
    );
}

#[test]
fn validate_and_build_search_source_enforces_uniqueness_urls_and_required_pool() {
    let existing = vec![
        SearchSourceDraft {
            id: "tavily".into(),
            kind: "tavily".into(),
            base_url: "https://api.tavily.com".into(),
            pool: Some("tavily".into()),
            enabled: true,
            mix: None,
        },
        SearchSourceDraft {
            id: "searxng".into(),
            kind: "searxng".into(),
            base_url: "https://searx.example.com".into(),
            pool: None,
            enabled: true,
            mix: None,
        },
    ];

    assert!(
        validate_and_build_search_source(
            &existing,
            None,
            "searxng",
            "Tavily",
            "https://searx2.example.com",
            "",
            true
        )
        .is_err()
    );
    assert!(
        validate_and_build_search_source(
            &existing,
            Some(1),
            "searxng",
            "TAVILY",
            "https://searx.example.com",
            "",
            true
        )
        .is_err()
    );
    assert!(
        validate_and_build_search_source(
            &existing,
            None,
            "tavily",
            "tavily-2",
            "https://api.tavily.com",
            "tavily-2",
            true
        )
        .is_err()
    );
    assert!(
        validate_and_build_search_source(
            &existing,
            None,
            "searxng",
            "searxng-2",
            "not-a-url",
            "",
            true
        )
        .is_err()
    );

    let searx2 = validate_and_build_search_source(
        &existing,
        None,
        "searxng",
        "searxng-2",
        "https://searx2.example.com",
        "",
        true,
    )
    .expect("second searxng valid");
    assert_eq!(searx2.id, "searxng-2");
    assert_eq!(searx2.pool, None);

    let exa = validate_and_build_search_source(&existing, None, "exa", "exa", "", "", true)
        .expect("exa valid");
    assert_eq!(exa.base_url, "https://api.exa.ai");
    assert_eq!(exa.pool.as_deref(), Some("exa"));
    assert_eq!(exa.required_or_effective_pool(), Some("exa"));

    let anon =
        validate_and_build_search_source(&existing, None, "anysearch", "anysearch", "", "", true)
            .expect("anysearch valid");
    assert_eq!(anon.pool, None);
    assert_eq!(anon.required_or_effective_pool(), None);

    let (bound_anysearch, key_binding) =
        prepare_search_source_with_initial_key(anon, true, Some("  as-live-secret  "));
    assert_eq!(bound_anysearch.pool.as_deref(), Some("anysearch"));
    assert_eq!(
        key_binding,
        Some((
            "anysearch".to_string(),
            "anysearch 默认密钥".to_string(),
            "as-live-secret".to_string()
        ))
    );

    let (searx_unchanged, searx_key) =
        prepare_search_source_with_initial_key(searx2, true, Some("stray-secret"));
    assert_eq!(searx_unchanged.pool, None);
    assert_eq!(searx_key, None);
}
