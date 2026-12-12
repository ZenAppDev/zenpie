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
fn upsert_provider_std_instance_validates_and_extracts_host() {
    let (next, host) = upsert_provider_std_instance(
        &json!({}),
        "deepseek",
        "DeepSeek",
        "openai",
        "https://api.deepseek.com/v1",
    )
    .expect("upsert");
    assert_eq!(host.as_deref(), Some("api.deepseek.com"));
    assert_eq!(next["instances"][0]["id"], "deepseek");
    let after = remove_provider_std_instance(&next, "deepseek");
    assert!(after["instances"].as_array().expect("arr").is_empty());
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
    // 搜索黄页命中 io.github.upstash/context7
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
    // 手动添加相同地址（大小写与末尾斜杠不同）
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
    // 粘贴 JSON 含规范等价 ID mcp-context7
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
    // 不相关服务不误判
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
fn search_sources_to_dto_and_custom_hosts_extraction() {
    let sources = vec![
        SearchSourceDraft {
            id: "anysearch".into(),
            kind: "anysearch".into(),
            base_url: "https://api.anysearch.com".into(),
            pool: None,
            enabled: true,
        },
        SearchSourceDraft {
            id: "my-searx".into(),
            kind: "searxng".into(),
            base_url: "https://search.corp.example:8443/search".into(),
            pool: None,
            enabled: true,
        },
    ];
    let dto = search_sources_to_dto(&sources);
    assert_eq!(dto.sources.len(), 2);
    assert_eq!(dto.sources[0].base_url, None);
    assert_eq!(
        dto.sources[1].base_url.as_deref(),
        Some("https://search.corp.example:8443/search")
    );
    assert_eq!(
        custom_search_hosts(&sources),
        vec!["search.corp.example".to_string()]
    );
    assert_eq!(
        custom_search_dto_hosts(&dto),
        vec!["search.corp.example".to_string()]
    );
}

#[test]
fn search_sources_live_at_top_level_of_web_search_plugin_settings() {
    // 读取：顶层 `sources` 优先，旧的 `search.sources` 仍能读出。
    let top = json!({"sources": [{"id": "tavily", "kind": "tavily", "enabled": true}]});
    assert_eq!(search_config_from_settings(&top).sources[0].id, "tavily");
    let legacy = json!({"search": {"sources": [{"id": "exa", "kind": "exa", "enabled": true}]}});
    assert_eq!(search_config_from_settings(&legacy).sources[0].id, "exa");
    assert!(search_config_from_settings(&json!({})).sources.is_empty());

    // 写入：落到顶层 `sources`，保留其它字段，去掉旧的 `search` 嵌套。
    let current = json!({"mix": true, "search": {"sources": []}});
    let next = apply_search_sources_to_settings(
        &current,
        &[SearchSourceDraft {
            id: "searx".into(),
            kind: "searxng".into(),
            base_url: "https://sx.example.com".into(),
            pool: None,
            enabled: true,
        }],
    );
    assert_eq!(next["mix"], json!(true));
    assert!(next.get("search").is_none());
    assert_eq!(next["sources"][0]["id"], "searx");
    assert_eq!(next["sources"][0]["base_url"], "https://sx.example.com");
}
