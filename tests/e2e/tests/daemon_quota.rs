//! Layer B（`daemon`）：`GET /api/v1/providers/quota` 端到端验收。
//!
//! 全部使用仓内 Hermetic Wasm 夹具（`tests/e2e/fixtures/guest`），零外网依赖，覆盖：
//! - 管理面鉴权拦截（未带 / 错误 `X-Zenpie-Admin-Key` 返回 `401`）；
//! - 零 provider 场景返回空列表；
//! - 多插件并发聚合、排序稳定性、`quota_pool` 透传；
//! - `Ok`（滚动窗口订阅 + PAYG 余额）、`Unconfigured`（`invalid-input` / `not-found`）、
//!   `Unsupported`（`list-providers` 声明短路 + 运行时返回 `unsupported`）、
//!   `Error`（单供应商故障隔离 + 错误信息敏感凭据脱敏）。

#![forbid(unsafe_code)]

use std::path::Path;

use serde_json::json;
use zenpie_api::{AddPoolKeyRequest, ProviderQuotaStatus, UpdatePoolKeyRequest, paths};
use zenpie_desktop::client::AdminClient;
use zenpie_e2e::daemon::{Daemon, DaemonOptions, http_client};
use zenpie_e2e::{GuestVariant, guest_wasm};

fn install_provider_fixture(home: &Path, id: &str) {
    let plugins_dir = home.join("data/plugins");
    std::fs::create_dir_all(&plugins_dir).expect("mkdir plugins");
    let mut spec = zenpie_e2e::PluginSpec::new(id, zenpie_host::Slot::Provider);
    spec.activation = zenpie_host::Activation::Eager;
    spec.custom_entry_bytes = Some(guest_wasm(GuestVariant::Gateway).to_vec());
    spec.write_to_dir(&plugins_dir.join(id));
}

async fn activate_plugin(admin: &AdminClient, id: &str) {
    admin.enable(id).await.expect("enable");
    let sha = admin
        .plugins()
        .await
        .expect("plugins")
        .into_iter()
        .find(|p| p.id == id)
        .and_then(|p| p.sha256)
        .expect("sha256");
    admin.confirm(id, &sha).await.expect("confirm");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_providers_quota_aggregates_statuses_isolates_errors_and_redacts_secrets() {
    let home = tempfile::tempdir().expect("home");
    install_provider_fixture(home.path(), "e2e-quota-a");
    install_provider_fixture(home.path(), "e2e-quota-b");

    let daemon = Daemon::start(home.path(), &DaemonOptions::default());
    let admin = daemon.admin_client();
    let admin_url = format!("http://{}{}", daemon.admin, paths::PROVIDERS_QUOTA);

    // 1. 管理面鉴权拦截：无 Key / 错 Key 必须返回 401
    let unauth = http_client().get(&admin_url).send().await.expect("unauth");
    assert_eq!(unauth.status().as_u16(), 401);
    let wrong = http_client()
        .get(&admin_url)
        .header("x-zenpie-admin-key", "wrong-key")
        .send()
        .await
        .expect("wrong key");
    assert_eq!(wrong.status().as_u16(), 401);

    // 2. 尚未激活任何 provider 插件时返回空列表
    let empty = admin.provider_quotas().await.expect("empty quotas");
    assert!(empty.entries.is_empty());
    assert!(empty.fetched_at > 0);

    // 3. 激活两个 provider 插件并配置全量状态夹具
    activate_plugin(&admin, "e2e-quota-a").await;
    activate_plugin(&admin, "e2e-quota-b").await;

    admin
        .put_settings(
            "e2e-quota-a",
            "default",
            &json!({
                "providers": [
                    {
                        "id": "sub-ok",
                        "label": "Sub Plan",
                        "quota_supported": true,
                        "quota_pool": "zenmux-management"
                    },
                    {
                        "id": "payg-ok",
                        "name": "PAYG Wallet",
                        "quota_supported": true
                    },
                    {
                        "id": "need-key",
                        "label": "Need Mgmt Key",
                        "quota_pool": "zenmux-management"
                    },
                    {
                        "id": "need-oauth",
                        "label": "Need OAuth"
                    },
                    {
                        "id": "skip-hint",
                        "label": "Static Unsupported",
                        "quota_supported": false
                    },
                    {
                        "id": "err-unsupported",
                        "label": "Runtime Unsupported"
                    },
                    {
                        "id": "broken-secret",
                        "label": "Broken Upstream"
                    }
                ],
                "quota_modes": {
                    "sub-ok": "windows_ok",
                    "payg-ok": "balance_ok",
                    "need-key": "unconfigured",
                    "need-oauth": "not_found",
                    "skip-hint": "error_with_secret",
                    "err-unsupported": "unsupported",
                    "broken-secret": "error_with_secret"
                }
            }),
        )
        .await
        .expect("settings a");

    admin
        .put_settings(
            "e2e-quota-b",
            "default",
            &json!({
                "providers": [{"id": "wallet", "label": "Peer Wallet"}],
                "quota_modes": {"wallet": "balance_ok"}
            }),
        )
        .await
        .expect("settings b");

    let resp = admin.provider_quotas().await.expect("provider quotas");
    assert_eq!(resp.entries.len(), 8);

    // 排序稳定：按 (plugin_id, provider_id) 升序
    let keys: Vec<(&str, &str)> = resp
        .entries
        .iter()
        .map(|e| (e.plugin_id.as_str(), e.provider_id.as_str()))
        .collect();
    let mut sorted = keys.clone();
    sorted.sort();
    assert_eq!(keys, sorted);

    let by_id = |plugin: &str, provider: &str| {
        resp.entries
            .iter()
            .find(|e| e.plugin_id == plugin && e.provider_id == provider)
            .unwrap_or_else(|| panic!("missing {plugin}/{provider}"))
    };

    // Ok：订阅滚动窗口 + warning + quota_pool 透传
    let sub = by_id("e2e-quota-a", "sub-ok");
    assert_eq!(sub.status, ProviderQuotaStatus::Ok);
    assert_eq!(sub.label, "Fixture Subscription");
    assert_eq!(sub.quota_pool.as_deref(), Some("zenmux-management"));
    let sub_q = sub.quota.as_ref().expect("sub quota");
    assert_eq!(sub_q.tier.as_deref(), Some("Pro"));
    assert_eq!(sub_q.healthy, Some(false));
    let sub_warn = sub_q.warning.as_deref().unwrap_or("");
    assert!(sub_warn.contains("接近 5 小时窗口上限"));
    assert!(
        !sub_warn.contains("sk-ok-warn-leak-1122"),
        "ok.warning 明文凭据不得泄露：{sub_warn}"
    );
    assert_eq!(sub_q.unit.as_deref(), Some("Flows"));
    assert_eq!(sub_q.windows.len(), 2);
    assert_eq!(sub_q.windows[0].name, "5 小时");
    assert_eq!(sub_q.windows[0].usage_percent, Some(85.0));
    assert_eq!(sub_q.windows[0].remaining_resets, Some(2));
    assert_eq!(sub_q.windows[1].used, None);
    assert_eq!(sub_q.windows[1].limit, Some(20000.0));
    let sub_raw = sub_q.raw.as_ref().expect("sub raw");
    assert_eq!(
        sub_raw.get("received_pool").and_then(|v| v.as_str()),
        Some("zenmux-management")
    );
    let sub_raw_text = sub_raw.to_string();
    assert!(
        !sub_raw_text.contains("sk-ok-warn-leak-1122"),
        "quota.raw 中的 warning 凭据不得泄露：{sub_raw_text}"
    );
    assert!(
        !sub_raw_text.contains("vela_ctrl_raw_leak_3344"),
        "quota.raw 扩展字段中的凭据不得泄露：{sub_raw_text}"
    );

    // Ok：PAYG 余额
    let payg = by_id("e2e-quota-a", "payg-ok");
    assert_eq!(payg.status, ProviderQuotaStatus::Ok);
    let payg_q = payg.quota.as_ref().expect("payg quota");
    assert_eq!(payg_q.display.as_deref(), Some("$12.3456"));
    assert_eq!(payg_q.balance, Some(12.3456));
    assert_eq!(payg_q.top_up, Some(10.0));
    assert_eq!(payg_q.bonus, Some(2.3456));

    // Unconfigured：invalid-input 与 not-found 都归一化为 Unconfigured
    let need_key = by_id("e2e-quota-a", "need-key");
    assert_eq!(need_key.status, ProviderQuotaStatus::Unconfigured);
    assert_eq!(need_key.quota_pool.as_deref(), Some("zenmux-management"));
    assert!(
        need_key
            .message
            .as_deref()
            .unwrap_or("")
            .contains("zenmux-management")
    );

    let need_oauth = by_id("e2e-quota-a", "need-oauth");
    assert_eq!(need_oauth.status, ProviderQuotaStatus::Unconfigured);
    assert!(
        need_oauth
            .message
            .as_deref()
            .unwrap_or("")
            .contains("OAuth")
    );

    // Unsupported：quota_supported=false 直接短路（不会触发 error_with_secret）
    let skip_hint = by_id("e2e-quota-a", "skip-hint");
    assert_eq!(skip_hint.status, ProviderQuotaStatus::Unsupported);

    // Unsupported：运行时返回 unsupported
    let err_unsup = by_id("e2e-quota-a", "err-unsupported");
    assert_eq!(err_unsup.status, ProviderQuotaStatus::Unsupported);

    // Error：隔离错误且脱敏明文 Key
    let broken = by_id("e2e-quota-a", "broken-secret");
    assert_eq!(broken.status, ProviderQuotaStatus::Error);
    let broken_msg = broken.message.as_deref().unwrap_or("");
    assert!(
        !broken_msg.contains("sk-secret-leak-99998888"),
        "明文凭据不得泄露：{broken_msg}"
    );
    assert!(
        broken_msg.contains("••••"),
        "应包含脱敏占位符：{broken_msg}"
    );

    // 第二个插件未受第一个插件报错影响
    let peer_wallet = by_id("e2e-quota-b", "wallet");
    assert_eq!(peer_wallet.status, ProviderQuotaStatus::Ok);
    assert_eq!(
        peer_wallet
            .quota
            .as_ref()
            .and_then(|q| q.display.as_deref()),
        Some("$12.3456")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_adaptive_quota_providers_list_and_keypool_rotation() {
    let home = tempfile::tempdir().expect("home");
    install_provider_fixture(home.path(), "e2e-minimax");

    let daemon = Daemon::start(home.path(), &DaemonOptions::default());
    let admin = daemon.admin_client();
    activate_plugin(&admin, "e2e-minimax").await;

    admin
        .put_settings(
            "e2e-minimax",
            "default",
            &json!({
                "providers": [
                    {"id": "minimax-cn", "name": "MiniMax CN", "auth": ["api_key"], "quota_supported": true},
                    {"id": "minimax-global", "name": "MiniMax Global", "auth": ["api_key"], "quota_supported": true},
                    {"id": "oauth-only", "name": "OAuth Demo", "auth": ["device_code"], "quota_supported": false}
                ],
                "quota_modes": {
                    "minimax-cn": "windows_ok",
                    "minimax-global": "windows_ok"
                }
            }),
        )
        .await
        .expect("settings");

    // 1. GET /api/v1/providers 即使 0 Key 也返回全部活跃供应商及认证方式
    let providers = admin.providers().await.expect("providers");
    assert_eq!(providers.len(), 3);
    assert_eq!(providers[0].provider_id, "minimax-cn");
    assert_eq!(providers[0].auth, vec!["api_key".to_string()]);
    assert_eq!(providers[2].provider_id, "oauth-only");
    assert_eq!(providers[2].auth, vec!["device_code".to_string()]);

    // 2. 自适应配额：未绑定任何 Key 时返回空，不展示未绑定的区域
    let none_bound = admin
        .provider_quotas_configured()
        .await
        .expect("configured empty");
    assert!(none_bound.entries.is_empty());

    // 3. 仅绑定 minimax-cn 后：自适应配额只返回 minimax-cn，隐藏 minimax-global 与不支持配额的项
    let added = admin
        .add_pool_key(
            "e2e-minimax",
            "minimax-cn",
            &AddPoolKeyRequest {
                label: "cn-old".into(),
                secret: "sk-cn-initial-1111".into(),
                weight: 1,
                priority: 0,
            },
        )
        .await
        .expect("add cn key");
    let key_id = added["id"].as_u64().expect("key id");

    let cn_only = admin
        .provider_quotas_configured()
        .await
        .expect("configured cn only");
    assert_eq!(cn_only.entries.len(), 1);
    assert_eq!(cn_only.entries[0].provider_id, "minimax-cn");
    assert_eq!(cn_only.entries[0].status, ProviderQuotaStatus::Ok);

    // 4. PUT /api/v1/keypools/... 原地轮换密钥并修改备注/权重
    admin
        .update_pool_key(
            "e2e-minimax",
            "minimax-cn",
            key_id,
            &UpdatePoolKeyRequest {
                label: Some("cn-rotated".into()),
                secret: Some("sk-cn-rotated-9999".into()),
                weight: Some(3),
                priority: Some(1),
            },
        )
        .await
        .expect("rotate key");
    let pools = admin.keypools().await.expect("keypools");
    let cn_pool = pools
        .iter()
        .find(|p| p.plugin == "e2e-minimax" && p.pool == "minimax-cn")
        .expect("cn pool");
    assert_eq!(cn_pool.keys.len(), 1);
    assert_eq!(cn_pool.keys[0].label, "cn-rotated");
    assert_eq!(cn_pool.keys[0].weight, 3);
    assert_eq!(cn_pool.keys[0].priority, 1);
    assert!(cn_pool.keys[0].masked.ends_with("9999"));
    assert!(!cn_pool.keys[0].masked.contains("rotated"));
}
