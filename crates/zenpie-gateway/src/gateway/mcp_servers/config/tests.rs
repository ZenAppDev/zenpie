use super::*;
use crate::gateway::mcp_servers::validate_mcp_url;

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
fn secret_extraction_validates_http_headers_and_strips_plaintext_from_meta() {
    let (slots, meta) = extract_header_secrets_and_meta(&[McpAuthHeaderInput {
        name: "CONTEXT7_API_KEY".into(),
        bearer: false,
        pool: None,
        secret: Some("ctx7sk-secret-123".into()),
        label: Some("main".into()),
    }])
    .expect("valid header");
    assert_eq!(slots.len(), 1);
    assert_eq!(slots[0].secret.as_deref(), Some("ctx7sk-secret-123"));
    assert_eq!(meta[0]["has_value"], true);
    assert!(!meta[0].to_string().contains("ctx7sk-secret-123"));

    assert!(
        extract_header_secrets_and_meta(&[McpAuthHeaderInput {
            name: "x-api-key".into(),
            bearer: false,
            pool: None,
            secret: Some("bad\r\nheader".into()),
            label: None,
        }])
        .is_err()
    );
}

#[test]
fn commit_prepared_upsert_and_delete_encrypt_rotate_check_freshness_and_clean_pools() {
    let key = MasterKey::generate().expect("key");
    let mut cfg = GatewayConfig::default();
    let plugin_id = "sample-mcp-plugin";
    let settings0 = cfg.settings(plugin_id, MODULE);

    let add_plan = json!({
        "ok": true,
        "id": "context7",
        "transport": "http",
        "host": "mcp.context7.com",
        "settings": {
            "servers": [{
                "id": "context7",
                "label": "Context7",
                "url": "https://mcp.context7.com/mcp",
                "auth_headers": [{"name": "context7_api_key", "pool": "mcp-context7-0", "bearer": false}]
            }],
            "assignments": []
        },
        "secret_ops": [{
            "kind": "header",
            "index": 0,
            "name": "context7_api_key",
            "pool": "mcp-context7-0",
            "existed_on_server": false,
            "has_value": true
        }],
        "orphan_pools": []
    });
    let slots = vec![SecretSlot {
        secret: Some("ctx7sk-initial-1111".into()),
        label: Some("main".into()),
        fallback_name: "context7_api_key".into(),
    }];

    let committed = commit_prepared_upsert(
        &mut cfg,
        &PreparedUpsertCommit {
            master_key: &key,
            plugin_id,
            expected_settings: &settings0,
            plan: &add_plan,
            header_slots: &slots,
            env_slots: &[],
            validated_host: Some("mcp.context7.com"),
        },
    )
    .expect("commit add");
    assert_eq!(committed.id, "context7");
    assert!(committed.rotated.is_empty());
    assert_eq!(
        cfg.granted_hosts[plugin_id],
        vec!["mcp.context7.com".to_string()]
    );
    assert!(
        !cfg.settings(plugin_id, MODULE)
            .to_string()
            .contains("ctx7sk-initial-1111")
    );
    assert_eq!(
        cfg.pool_keys(&key, plugin_id, "mcp-context7-0")
            .expect("plain")[0]
            .secret,
        "ctx7sk-initial-1111"
    );

    // 并发过期快照必须拒绝写入（TOCTOU 防护）
    assert!(
        commit_prepared_upsert(
            &mut cfg,
            &PreparedUpsertCommit {
                master_key: &key,
                plugin_id,
                expected_settings: &settings0,
                plan: &add_plan,
                header_slots: &slots,
                env_slots: &[],
                validated_host: None,
            },
        )
        .is_err()
    );

    // 密钥轮换与孤立池清理
    let settings1 = cfg.settings(plugin_id, MODULE);
    let rotate_plan = json!({
        "ok": true,
        "id": "context7",
        "transport": "http",
        "settings": {
            "servers": [{
                "id": "context7",
                "label": "Context7",
                "url": "https://mcp.context7.com/mcp",
                "auth_headers": [{"name": "authorization", "pool": "context7", "bearer": true}]
            }],
            "assignments": []
        },
        "secret_ops": [{
            "kind": "header",
            "index": 0,
            "name": "authorization",
            "pool": "context7",
            "existed_on_server": false,
            "has_value": true
        }],
        "orphan_pools": ["mcp-context7-0"]
    });
    let bearer_slot = vec![SecretSlot {
        secret: Some("ctx7sk-bearer-3333".into()),
        label: None,
        fallback_name: "authorization".into(),
    }];
    commit_prepared_upsert(
        &mut cfg,
        &PreparedUpsertCommit {
            master_key: &key,
            plugin_id,
            expected_settings: &settings1,
            plan: &rotate_plan,
            header_slots: &bearer_slot,
            env_slots: &[],
            validated_host: None,
        },
    )
    .expect("rotate");
    assert!(!cfg.has_pool_keys(plugin_id, "mcp-context7-0"));
    assert_eq!(
        cfg.pool_keys(&key, plugin_id, "context7").expect("bearer")[0].secret,
        "ctx7sk-bearer-3333"
    );

    // 删除并清理孤立池
    let settings2 = cfg.settings(plugin_id, MODULE);
    let delete_plan = json!({
        "ok": true,
        "id": "context7",
        "settings": {"servers": [], "assignments": []},
        "orphan_pools": ["context7"]
    });
    commit_prepared_delete(&mut cfg, plugin_id, &settings2, &delete_plan).expect("delete");
    assert!(!cfg.has_pool_keys(plugin_id, "context7"));
}

#[test]
fn mcp_url_policy_allows_http_intranet_localhost_and_rejects_dangerous_targets() {
    for ok in [
        "http://127.0.0.1:17321/mcp",
        "http://[::1]:17321/mcp",
        "https://127.0.0.1:17321/mcp",
        "https://[::1]:17321/mcp",
        "http://localhost:17321/mcp",
        "http://api.localhost:17321/mcp",
        "http://mcp.corp.internal:8080/mcp",
        "http://192.168.1.2/mcp",
        "http://10.0.0.1/mcp",
        "http://172.16.0.1/mcp",
        "http://100.64.0.5:8080/mcp",
        "http://[fd12:3456::1]:8080/mcp",
        "https://mcp.example.com/mcp",
        "http://mcp.example.com/mcp",
    ] {
        assert!(
            validate_mcp_url(ok, false).is_ok(),
            "合法 HTTP/HTTPS 内网/回环/公网 MCP 地址应放行：{ok}"
        );
    }
    for bad in [
        "http://169.254.169.254/latest/meta-data",
        "http://[::ffff:169.254.169.254]/mcp",
        "http://0.0.0.0:17321/mcp",
        "http://224.0.0.1/mcp",
        "http://[fe80::1]:17321/mcp",
        "http://[ff02::1]:17321/mcp",
        "http://user:pass@mcp.corp.internal/mcp",
        "http://mcp.corp.internal/mcp#frag",
        "http://mcp.corp.internal/{token}",
        "ftp://mcp.corp.internal/mcp",
    ] {
        assert!(
            validate_mcp_url(bad, false).is_err(),
            "危险不可路由地址、内联凭据、占位符与非法协议必须拒绝：{bad}"
        );
    }
}
