use super::*;
use crate::gateway::mcp_servers::{canonical_mcp_slug, normalize_mcp_url, validate_mcp_url};

#[test]
fn custom_underscore_header_name_is_accepted_and_transport_headers_rejected() {
    assert!(safe_header_name("context7_api_key"));
    assert!(safe_header_name("x-api-key"));
    assert!(safe_header_name("authorization"));
    assert!(!safe_header_name("host"));
    assert!(!safe_header_name("mcp-session-id"));
    assert!(!safe_header_name("bad header"));
}

#[test]
fn manual_add_update_rotate_and_delete_preserves_encryption_and_cleans_pools() {
    let key = MasterKey::generate().expect("key");
    let mut cfg = GatewayConfig::default();

    // Add Context7 with custom header CONTEXT7_API_KEY
    let add_req = AddMcpServerRequest {
        id: Some("context7".into()),
        label: "Context7".into(),
        url: "https://mcp.context7.com/mcp".into(),
        auth_headers: vec![McpAuthHeaderInput {
            name: "CONTEXT7_API_KEY".into(),
            bearer: false,
            pool: None,
            secret: Some("ctx7sk-initial-1111".into()),
            label: Some("main".into()),
        }],
        agents: vec!["claude".into()],
        ..AddMcpServerRequest::default()
    };
    let Ok((url, host)) = validate_mcp_url(&add_req.url, false) else {
        panic!("valid https");
    };
    let id = add_server_to_config(&mut cfg, &key, "mcp-hub", &add_req, Some((&url, &host)))
        .expect("add");
    assert_eq!(id, "context7");
    assert!(
        cfg.granted_hosts["mcp-hub"]
            .iter()
            .any(|h| h == "mcp.context7.com")
    );
    let settings = cfg.settings("mcp-hub", MODULE);
    assert!(
        !settings.to_string().contains("ctx7sk-initial-1111"),
        "明文不得落入 plugin_settings"
    );
    let pool_name = settings["servers"][0]["auth_headers"][0]["pool"]
        .as_str()
        .expect("pool")
        .to_string();
    let plain = cfg.pool_keys(&key, "mcp-hub", &pool_name).expect("plain");
    assert_eq!(plain.len(), 1);
    assert_eq!(plain[0].secret, "ctx7sk-initial-1111");

    // Update: rotate secret in place and rename label
    let upd_req = UpdateMcpServerRequest {
        label: Some("Context7 Docs".into()),
        url: None,
        auth_headers: Some(vec![McpAuthHeaderInput {
            name: "CONTEXT7_API_KEY".into(),
            bearer: false,
            pool: Some(pool_name.clone()),
            secret: Some("ctx7sk-rotated-2222".into()),
            label: Some("rotated".into()),
        }]),
        ..UpdateMcpServerRequest::default()
    };
    let rotated = update_server_in_config(&mut cfg, &key, "mcp-hub", "context7", &upd_req, None)
        .expect("update");
    assert_eq!(rotated.len(), 1);
    assert_eq!(rotated[0].1, pool_name);
    let plain = cfg.pool_keys(&key, "mcp-hub", &pool_name).expect("plain");
    assert_eq!(plain[0].secret, "ctx7sk-rotated-2222");
    assert_eq!(plain[0].label, "rotated");
    assert_eq!(
        cfg.settings("mcp-hub", MODULE)["assignments"][0]["label"],
        "Context7 Docs"
    );

    // Update: switch to single Bearer Authorization writes only auth_headers + cleans old pool
    let bearer_req = UpdateMcpServerRequest {
        auth_headers: Some(vec![McpAuthHeaderInput {
            name: "Authorization".into(),
            bearer: true,
            pool: None,
            secret: Some("ctx7sk-bearer-3333".into()),
            label: None,
        }]),
        ..UpdateMcpServerRequest::default()
    };
    update_server_in_config(&mut cfg, &key, "mcp-hub", "context7", &bearer_req, None)
        .expect("switch to bearer");
    assert!(
        !cfg.has_pool_keys("mcp-hub", &pool_name),
        "旧孤立池应被清理"
    );
    let srv = &cfg.settings("mcp-hub", MODULE)["servers"][0];
    assert!(srv.get("auth_pool").is_none());
    assert_eq!(srv["auth_headers"][0]["pool"], "context7");
    assert_eq!(
        cfg.pool_keys(&key, "mcp-hub", "context7").expect("plain")[0].secret,
        "ctx7sk-bearer-3333"
    );

    // Delete removes server, assignment, and dedicated keypool
    delete_server_from_config(&mut cfg, "mcp-hub", "context7").expect("delete");
    let settings = cfg.settings("mcp-hub", MODULE);
    assert!(settings["servers"].as_array().expect("servers").is_empty());
    assert!(
        settings["assignments"]
            .as_array()
            .expect("assignments")
            .is_empty()
    );
    assert!(!cfg.has_pool_keys("mcp-hub", "context7"));
}

#[test]
fn legacy_auth_pool_extracts_as_bearer_authorization() {
    let legacy = json!({
        "id": "context7",
        "label": "Context7",
        "url": "https://mcp.context7.com/mcp",
        "auth_pool": "context7"
    });
    let refs = extract_server_header_refs(&legacy);
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].name, "authorization");
    assert_eq!(refs[0].pool, "context7");
    assert!(refs[0].bearer);
}

#[test]
fn loopback_http_and_stdio_env_are_supported_without_plaintext_secrets() {
    assert!(validate_mcp_url("http://127.0.0.1:17321/mcp", false).is_ok());
    assert!(validate_mcp_url("http://[::1]:17321/mcp", false).is_ok());
    assert!(validate_mcp_url("https://mcp.example.com/mcp", false).is_ok());
    for bad in [
        "http://192.168.1.2/mcp",
        "http://10.0.0.1/mcp",
        "http://172.16.0.1/mcp",
        "http://169.254.169.254/latest/meta-data",
        "http://[::ffff:169.254.169.254]/mcp",
        "http://[::ffff:127.0.0.1]:17321/mcp",
        "http://0.0.0.0:17321/mcp",
        "http://[fe80::1]:17321/mcp",
        "http://localhost:17321/mcp",
        "http://api.localhost:17321/mcp",
        "https://127.0.0.1:17321/mcp",
        "https://[::1]:17321/mcp",
    ] {
        assert!(
            validate_mcp_url(bad, false).is_err(),
            "非回环 IP 明文 HTTP 或回环 HTTPS 必须拒绝：{bad}"
        );
    }

    let key = MasterKey::generate().expect("key");
    let mut cfg = GatewayConfig::default();

    // HTTP 服务不得携带 args 或 env
    let bad_http = AddMcpServerRequest {
        label: "Bad HTTP".into(),
        url: "https://mcp.example.com/mcp".into(),
        args: vec!["--flag".into()],
        ..AddMcpServerRequest::default()
    };
    let Ok((u, h)) = validate_mcp_url(&bad_http.url, false) else {
        panic!("valid url");
    };
    assert!(add_server_to_config(&mut cfg, &key, "mcp-hub", &bad_http, Some((&u, &h))).is_err());

    // stdio command 拒绝 .. 穿越与控制字符
    for bad_cmd in ["../bin/mcp", "mcp\nserver", "   "] {
        let bad_stdio = AddMcpServerRequest {
            label: "Bad Stdio".into(),
            command: Some(bad_cmd.into()),
            ..AddMcpServerRequest::default()
        };
        assert!(add_server_to_config(&mut cfg, &key, "mcp-hub", &bad_stdio, None).is_err());
    }

    let req = AddMcpServerRequest {
        id: Some("computer-use".into()),
        label: "Computer Use".into(),
        command: Some("computer-use".into()),
        args: vec!["--profile".into(), "default".into()],
        env: vec![zenpie_api::McpEnvInput {
            name: "MCP_TOKEN".into(),
            secret: Some("secret value with spaces".into()),
            ..zenpie_api::McpEnvInput::default()
        }],
        agents: vec!["claude".into()],
        ..AddMcpServerRequest::default()
    };
    add_server_to_config(&mut cfg, &key, "mcp-hub", &req, None).expect("add stdio");
    let settings = cfg.settings("mcp-hub", MODULE);
    let server = &settings["servers"][0];
    assert_eq!(server["command"], "computer-use");
    assert_eq!(server["args"][1], "default");
    assert!(server.get("url").is_none());
    assert!(!settings.to_string().contains("secret value with spaces"));
    let pool = server["env"][0]["pool"]
        .as_str()
        .expect("env pool")
        .to_string();
    assert_eq!(
        cfg.pool_keys(&key, "mcp-hub", &pool).expect("env value")[0].secret,
        "secret value with spaces"
    );

    // 更新：保留原 env + 新增第二个 env（即便误传重复 pool 也不冲突覆写），池名应含 server_id
    let update = UpdateMcpServerRequest {
        command: Some("computer-use-next".into()),
        args: Some(vec!["--readonly".into()]),
        env: Some(vec![
            zenpie_api::McpEnvInput {
                name: "MCP_TOKEN".into(),
                pool: Some(pool.clone()),
                ..zenpie_api::McpEnvInput::default()
            },
            zenpie_api::McpEnvInput {
                name: "SECOND_KEY".into(),
                pool: Some(pool.clone()),
                secret: Some("second-secret-value".into()),
                ..zenpie_api::McpEnvInput::default()
            },
        ]),
        ..UpdateMcpServerRequest::default()
    };
    update_server_in_config(&mut cfg, &key, "mcp-hub", "computer-use", &update, None)
        .expect("update stdio");
    let server = &cfg.settings("mcp-hub", MODULE)["servers"][0];
    assert_eq!(server["command"], "computer-use-next");
    assert_eq!(server["args"][0], "--readonly");
    let second_pool = server["env"][1]["pool"]
        .as_str()
        .expect("second env pool")
        .to_string();
    assert_ne!(second_pool, pool, "重复传入旧池名时不得覆写首个变量");
    assert!(
        second_pool.contains("computer-use-env"),
        "新增 env 池名应归属 server_id：{second_pool}"
    );
    assert_eq!(
        cfg.pool_keys(&key, "mcp-hub", &pool)
            .expect("preserved env")[0]
            .secret,
        "secret value with spaces"
    );
    assert_eq!(
        cfg.pool_keys(&key, "mcp-hub", &second_pool)
            .expect("second env")[0]
            .secret,
        "second-secret-value"
    );

    // 删除环境变量应清理孤立 KeyPool
    let remove_second = UpdateMcpServerRequest {
        env: Some(vec![zenpie_api::McpEnvInput {
            name: "MCP_TOKEN".into(),
            pool: Some(pool.clone()),
            ..zenpie_api::McpEnvInput::default()
        }]),
        ..UpdateMcpServerRequest::default()
    };
    update_server_in_config(
        &mut cfg,
        &key,
        "mcp-hub",
        "computer-use",
        &remove_second,
        None,
    )
    .expect("remove second env");
    assert!(!cfg.has_pool_keys("mcp-hub", &second_pool));

    delete_server_from_config(&mut cfg, "mcp-hub", "computer-use").expect("delete stdio");
    assert!(!cfg.has_pool_keys("mcp-hub", &pool));
}

#[test]
fn duplicate_url_and_canonical_id_are_rejected_with_conflict() {
    assert_eq!(
        normalize_mcp_url("HTTPS://MCP.Context7.com:443/mcp/"),
        "https://mcp.context7.com/mcp"
    );
    assert_eq!(canonical_mcp_slug("io.github.upstash/context7"), "context7");
    assert_eq!(canonical_mcp_slug("mcp-context7"), "context7");
    assert_eq!(canonical_mcp_slug("com.notion/mcp"), "notion");

    let key = MasterKey::generate().expect("key");
    let mut cfg = GatewayConfig::default();
    let req1 = AddMcpServerRequest {
        id: Some("context7".into()),
        label: "Context7".into(),
        url: "https://mcp.context7.com/mcp".into(),
        ..AddMcpServerRequest::default()
    };
    let Ok((u1, h1)) = validate_mcp_url(&req1.url, false) else {
        panic!("valid url");
    };
    add_server_to_config(&mut cfg, &key, "mcp-hub", &req1, Some((&u1, &h1))).expect("first add");

    // 同地址（大小写与末尾斜杠不同）即使未指定 id 也应返回 Conflict
    let req_dup_url = AddMcpServerRequest {
        id: None,
        label: "Another Label".into(),
        url: "HTTPS://MCP.CONTEXT7.COM/mcp/".into(),
        ..AddMcpServerRequest::default()
    };
    let Ok((u2, h2)) = validate_mcp_url(&req_dup_url.url, false) else {
        panic!("valid url");
    };
    let err = add_server_to_config(&mut cfg, &key, "mcp-hub", &req_dup_url, Some((&u2, &h2)))
        .expect_err("duplicate url must conflict");
    assert!(matches!(err, McpMutateError::Conflict(_)));

    // 同规范 ID（mcp-context7 vs context7）应返回 Conflict
    let req_dup_id = AddMcpServerRequest {
        id: Some("mcp-context7".into()),
        label: "Context7 Alt".into(),
        url: "https://alt.example.com/mcp".into(),
        ..AddMcpServerRequest::default()
    };
    let Ok((u3, h3)) = validate_mcp_url(&req_dup_id.url, false) else {
        panic!("valid url");
    };
    let err = add_server_to_config(&mut cfg, &key, "mcp-hub", &req_dup_id, Some((&u3, &h3)))
        .expect_err("canonical id must conflict");
    assert!(matches!(err, McpMutateError::Conflict(_)));

    // Registry 名称 io.github.upstash/context7 与手动安装的 context7 亦命中去重
    let settings = cfg.settings("mcp-hub", MODULE);
    assert!(
        find_duplicate_server(
            &settings,
            None,
            Some("https://other.example.com/mcp"),
            Some("io.github.upstash/context7"),
            None
        )
        .is_some()
    );
}
