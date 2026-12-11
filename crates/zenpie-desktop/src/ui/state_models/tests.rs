use gpui_kit::AppContext as _;
use tokio::sync::mpsc::unbounded_channel;
use zenpie_api::{PoolKeyStatus, PoolStatus, UpdatePoolKeyRequest};

use super::*;
use crate::demo::DemoMode;
use crate::hub::Request as HubRequest;
use crate::session::{Command, Update};
use crate::ui::shell::NavTab;
use crate::ui::state::{DesktopModel, DesktopStore, OAuthFlowStage};

#[test]
fn oauth_detection_and_demo_authorize_finish_flow_work() {
    let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Models);
    // Normal 夹具中 github-copilot 具备 oauth_device 能力，anthropic 仅支持 api_key
    assert!(model.is_provider_oauth_capable("provider-copilot", "github-copilot"));
    assert_eq!(
        model
            .provider_oauth_method("provider-copilot", "github-copilot")
            .as_deref(),
        Some("oauth_device")
    );
    assert!(!model.is_provider_oauth_capable("provider-std", "anthropic"));

    // 未配置密钥的 github-copilot 与 deepseek 在 visible_model_pools 中可见且排在真实 keypools 之后
    let visible = model.visible_model_pools();
    assert_eq!(visible.len(), 6);
    assert_eq!(visible[0].pool, "anthropic");
    assert!(visible.iter().any(|p| p.pool == "deepseek"));
    assert!(visible.iter().any(|p| p.pool == "github-copilot"));

    // 第一步：获取设备码进入 AwaitingUser
    let (plugin, provider, method) =
        model.start_provider_oauth("provider-copilot", "github-copilot", None);
    assert_eq!(plugin, "provider-copilot");
    assert_eq!(provider, "github-copilot");
    assert_eq!(method, "oauth_device");
    let flow = model.oauth_flow().expect("oauth flow should exist");
    assert_eq!(flow.stage, OAuthFlowStage::AwaitingUser);
    assert_eq!(flow.user_code.as_deref(), Some("ZP42-K9Q7"));
    assert_eq!(
        flow.verification_uri.as_deref(),
        Some("https://github.com/login/device")
    );

    // 模拟错误回调 -> Failed + error，不写入密钥
    let err = model
        .finish_provider_oauth("error", None)
        .expect_err("error input should fail in demo");
    assert!(err.contains("过期"));
    assert_eq!(
        model.oauth_flow().expect("oauth flow").stage,
        OAuthFlowStage::Failed
    );
    assert!(model.find_pool("github-copilot").is_none());

    // 正常完成授权入池 -> Succeeded + 真实密钥写入 keypools
    let (_, _, req) = model
        .finish_provider_oauth("", Some("个人 Copilot"))
        .expect("finish oauth should succeed");
    assert_eq!(req.label, "个人 Copilot");
    assert_eq!(
        model.oauth_flow().expect("oauth flow").stage,
        OAuthFlowStage::Succeeded
    );
    let copilot_pool = model
        .find_pool("github-copilot")
        .expect("copilot pool should be created");
    assert_eq!(copilot_pool.keys.len(), 1);
    assert_eq!(copilot_pool.keys[0].label, "个人 Copilot");
    assert_eq!(copilot_pool.keys[0].health, "healthy");

    // Esc 顶层优先关闭 oauth_flow，不误关底层抽屉
    model.open_pool_in_models("github-copilot");
    assert!(model.handle_escape());
    assert!(model.oauth_flow().is_none());
    assert_eq!(model.models_drawer_pool.as_deref(), Some("github-copilot"));
    assert!(model.handle_escape());
    assert!(model.models_drawer_pool.is_none());
}

#[test]
fn custom_provider_std_crud_and_validation_work_in_demo() {
    let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Models);
    // 初始含预置自定义实例 deepseek
    assert!(model.is_custom_provider_std_pool("deepseek"));

    // 校验非法 ID 与非法 URL
    model.open_custom_provider_drawer_new();
    assert!(
        model
            .save_custom_provider(
                "bad id!",
                "Bad",
                "openai",
                "https://api.example.com/v1",
                None
            )
            .is_err()
    );
    assert!(
        model
            .custom_provider_drawer()
            .and_then(|d| d.error.as_deref())
            .is_some()
    );
    assert!(
        model
            .save_custom_provider("acme-llm", "Acme", "openai", "not-a-url", None)
            .is_err()
    );

    // 新增带首把 API Key 的 Gemini 兼容供应商
    let plan = model
        .save_custom_provider(
            "acme-gemini",
            "Acme Gemini Proxy",
            "gemini",
            "https://gemini.acme.example.com/v1",
            Some("AIzaSyAcmeSecretKey9988"),
        )
        .expect("save custom provider");
    assert_eq!(plan.id, "acme-gemini");
    assert_eq!(plan.protocol, "gemini");
    assert!(model.custom_provider_drawer().is_none());
    assert_eq!(model.models_drawer_pool.as_deref(), Some("acme-gemini"));
    let pool = model
        .find_pool("acme-gemini")
        .expect("new custom pool should exist");
    assert_eq!(pool.keys.len(), 1);
    assert!(!pool.keys[0].masked.contains("SecretKey"));
    assert!(pool.keys[0].masked.ends_with("9988"));

    // 编辑已有自定义供应商
    assert!(model.open_custom_provider_drawer_edit("acme-gemini"));
    assert_eq!(
        model
            .custom_provider_drawer()
            .and_then(|d| d.editing_id.as_deref()),
        Some("acme-gemini")
    );
    model
        .save_custom_provider(
            "acme-gemini",
            "Acme Claude Proxy",
            "anthropic",
            "https://claude.acme.example.com",
            None,
        )
        .expect("edit custom provider");
    let updated = model
        .find_provider_std_instance("acme-gemini")
        .expect("updated instance");
    assert_eq!(updated.label, "Acme Claude Proxy");
    assert_eq!(updated.protocol, "anthropic");
    assert_eq!(updated.base_url, "https://claude.acme.example.com");

    // 删除自定义供应商
    assert!(model.delete_provider_std_instance("acme-gemini"));
    assert!(!model.is_custom_provider_std_pool("acme-gemini"));
    assert!(model.find_pool("acme-gemini").is_none());
    assert!(model.models_drawer_pool.is_none());
}

#[test]
fn key_label_edit_and_secret_rotation_reset_health_state() {
    let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Models);
    // 先触发 429 限流，让 Anthropic Key #1 进入 cooldown
    assert!(model.toggle_demo_429_simulation());
    let before = model.find_pool("anthropic").expect("anthropic");
    assert_eq!(before.keys[0].health, "cooldown");
    assert!(before.keys[0].cooldown_secs.is_some());

    // 1. 仅编辑备注：不重置健康态
    let req_label = model
        .update_pool_key("provider-std", "anthropic", 1, Some("生产主力 Key"), None)
        .expect("update key label");
    assert_eq!(req_label.label.as_deref(), Some("生产主力 Key"));
    assert!(req_label.secret.is_none());
    let after_label = model.find_pool("anthropic").expect("anthropic");
    assert_eq!(after_label.keys[0].label, "生产主力 Key");
    assert_eq!(after_label.keys[0].health, "cooldown");

    // 2. 轮换密钥：更新脱敏摘要并自动重置健康与 429 冷却态
    let req_rotate = model
        .update_pool_key(
            "provider-std",
            "anthropic",
            1,
            None,
            Some("sk-ant-api03-rotated-new-7z4k"),
        )
        .expect("rotate key secret");
    assert!(req_rotate.secret.is_some());
    let after_rotate = model.find_pool("anthropic").expect("anthropic");
    assert_eq!(after_rotate.keys[0].health, "healthy");
    assert_eq!(after_rotate.keys[0].cooldown_secs, None);
    assert!(after_rotate.keys[0].masked.ends_with("7z4k"));
    assert!(!after_rotate.keys[0].masked.contains("rotated"));
    assert!(
        model
            .key_meta("provider-std", "anthropic", 1)
            .and_then(|m| m.last_error.as_deref())
            .is_none()
    );
}

#[test]
fn remote_node_model_split_only_matches_known_peers_or_peer_owner() {
    let model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Models);
    let peers = model.known_remote_peer_ids();
    assert!(peers.contains("hk-gpu"));
    assert_eq!(
        split_remote_node_model("hk-gpu/deepseek-r1", &peers, Some("peer:hk-gpu")),
        Some(("hk-gpu", "deepseek-r1"))
    );
    assert_eq!(
        split_remote_node_model("hk-gpu/deepseek-r1", &peers, None),
        Some(("hk-gpu", "deepseek-r1"))
    );
    // 普通云厂商模型前缀不误判为远程节点
    assert_eq!(
        split_remote_node_model("anthropic/claude-sonnet-4-6", &peers, Some("zenpie")),
        None
    );
}

#[gpui_kit::test]
async fn live_store_dispatches_oauth_provider_std_key_update_and_advanced_routing_commands(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (cmd_tx, mut cmd_rx) = unbounded_channel::<Command>();
    let (upd_tx, upd_rx) = unbounded_channel::<Update>();

    let store = cx.new(|cx| DesktopStore::from_live_channel(NavTab::Models, cmd_tx, upd_rx, cx));

    // 1. Live OAuth Authorize -> ProviderAuthorized -> Finish
    store.update(cx, |s, cx| {
        s.start_provider_oauth(
            "provider-copilot",
            "github-copilot",
            Some("device_code"),
            cx,
        );
        assert_eq!(
            s.model().oauth_flow().map(|f| f.stage),
            Some(OAuthFlowStage::Authorizing)
        );
    });
    assert!(matches!(
        cmd_rx.try_recv().expect("ProviderAuthorize cmd"),
        Command::HubRequest { ref tag, ref request }
            if tag.starts_with("oauth:authorize:")
                && matches!(**request, HubRequest::ProviderAuthorize { .. })
    ));

    upd_tx
        .send(Update::HubOutcome {
            tag: "oauth:authorize:github-copilot".into(),
            done: true,
            result: Ok(crate::hub::Response::ProviderAuthorized(
                serde_json::json!({
                    "verification_uri": "https://github.com/login/device",
                    "user_code": "LIVE-9988",
                    "device_code": "dev-tok-1",
                    "expires_in": 600
                }),
            )),
        })
        .expect("send ProviderAuthorized");
    cx.run_until_parked();

    store.update(cx, |s, cx| {
        let flow = s.model().oauth_flow().expect("oauth flow");
        assert_eq!(flow.stage, OAuthFlowStage::AwaitingUser);
        assert_eq!(flow.user_code.as_deref(), Some("LIVE-9988"));
        s.finish_provider_oauth("cb-123", Some("工作账号"), cx)
            .expect("finish live oauth");
        assert_eq!(
            s.model().oauth_flow().map(|f| f.stage),
            Some(OAuthFlowStage::Finishing)
        );
    });
    assert!(matches!(
        cmd_rx.try_recv().expect("ProviderFinish cmd"),
        Command::HubRequest { ref tag, ref request }
            if tag.starts_with("oauth:finish:")
                && matches!(**request, HubRequest::ProviderFinish { .. })
    ));

    // 2. Live Custom provider-std Save (+ AddPoolKey) & Delete
    store.update(cx, |s, cx| {
        s.open_custom_provider_drawer_new(cx);
        s.save_custom_provider(
            "local-vllm",
            "Local vLLM",
            "openai",
            "http://127.0.0.1:8000/v1",
            Some("sk-local-vllm-0001"),
            cx,
        )
        .expect("save live custom provider");
    });
    assert!(matches!(
        cmd_rx.try_recv().expect("SaveProviderStdInstance cmd"),
        Command::HubRequest { ref request, .. }
            if matches!(**request, HubRequest::SaveProviderStdInstance { .. })
    ));
    assert!(matches!(
        cmd_rx.try_recv().expect("AddPoolKey cmd"),
        Command::HubRequest { ref request, .. }
            if matches!(**request, HubRequest::AddPoolKey { .. })
    ));

    store.update(cx, |s, cx| {
        assert!(s.delete_provider_std_instance("local-vllm", cx));
    });
    assert!(matches!(
        cmd_rx.try_recv().expect("DeleteProviderStdInstance cmd"),
        Command::HubRequest { ref request, .. }
            if matches!(**request, HubRequest::DeleteProviderStdInstance { .. })
    ));

    // 3. Live Key Update (UpdatePoolKey)
    upd_tx
        .send(Update::KeyPools(vec![PoolStatus {
            plugin: "provider-std".into(),
            pool: "openai".into(),
            strategy: "failover".into(),
            keys: vec![PoolKeyStatus {
                id: 7,
                label: "old".into(),
                masked: "sk-o••••1111".into(),
                health: "cooldown".into(),
                cooldown_secs: Some(30),
                weight: 1,
                priority: 0,
            }],
        }]))
        .expect("send keypools");
    cx.run_until_parked();

    store.update(cx, |s, cx| {
        s.update_pool_key(
            "provider-std",
            "openai",
            7,
            Some("new-label"),
            Some("sk-new-secret-9999"),
            cx,
        )
        .expect("update live pool key");
    });
    assert!(matches!(
        cmd_rx.try_recv().expect("UpdatePoolKey cmd"),
        Command::HubRequest { ref request, .. }
            if matches!(**request, HubRequest::UpdatePoolKey { key_id: 7, .. })
    ));

    // 4. Live Advanced Routing Save (SaveRouterConfig + SaveModelPolicy)
    store.update(cx, |s, cx| {
        s.open_advanced_routing_drawer(cx);
        assert!(s.model().is_advanced_routing_drawer_open());
        let mut router = s.model().router_config().clone();
        router
            .aliases
            .insert("fast".into(), "hk-gpu/deepseek-r1".into());
        router.default_route = Some("hk-gpu/deepseek-r1".into());
        let mut policy = s.model().model_policy().clone();
        policy.global_max_context_tokens = Some(262_144);
        s.save_advanced_routing(router, policy, cx);
    });
    assert!(matches!(
        cmd_rx.try_recv().expect("SaveRouterConfig cmd"),
        Command::SaveRouterConfig(ref cfg) if cfg.aliases.get("fast").map(String::as_str) == Some("hk-gpu/deepseek-r1")
    ));
    assert!(matches!(
        cmd_rx.try_recv().expect("SaveModelPolicy cmd"),
        Command::SaveModelPolicy(ref pol) if pol.global_max_context_tokens == Some(262_144)
    ));

    // 5. Live Key Priority Persistence (UpdatePoolKey with priority: Some(..))
    store.update(cx, |s, cx| {
        s.update_pool_key_priority("provider-std", "openai", 7, 2, cx)
            .expect("update live pool key priority");
    });
    assert!(matches!(
        cmd_rx.try_recv().expect("UpdatePoolKey priority cmd"),
        Command::HubRequest { ref request, .. }
            if matches!(
                **request,
                HubRequest::UpdatePoolKey {
                    key_id: 7,
                    req: UpdatePoolKeyRequest { priority: Some(2), .. },
                    ..
                }
            )
    ));
}

#[test]
fn priority_persistence_drawer_exclusion_and_agent_primary_model_binding_work() {
    let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Models);

    // 1. 打开系统抽屉后，打开自定义供应商 / 高级路由抽屉均应通过 close_all_right_drawers 互斥关闭系统抽屉
    model.open_system_drawer(crate::ui::state::SystemSection::Network);
    assert!(model.system_drawer.is_some());
    model.open_custom_provider_drawer_new();
    assert!(model.system_drawer.is_none());
    assert!(model.custom_provider_drawer().is_some());

    model.open_system_drawer(crate::ui::state::SystemSection::Federation);
    assert!(model.system_drawer.is_some());
    assert!(model.open_custom_provider_drawer_edit("deepseek"));
    assert!(model.system_drawer.is_none());
    assert!(model.custom_provider_drawer().is_some());

    model.open_system_drawer(crate::ui::state::SystemSection::Sync);
    assert!(model.system_drawer.is_some());
    model.open_advanced_routing_drawer();
    assert!(model.system_drawer.is_none());
    assert!(model.is_advanced_routing_drawer_open());

    // 2. 真实优先级更新：把 Anthropic Key #1 降为 1，Key #2 升为 0 -> 顺序与主承接密钥同步更新
    let req1 = model
        .update_pool_key_priority("provider-std", "anthropic", 1, 1)
        .expect("demote key 1");
    let req2 = model
        .update_pool_key_priority("provider-std", "anthropic", 2, 0)
        .expect("promote key 2");
    assert_eq!(req1.priority, Some(1));
    assert_eq!(req2.priority, Some(0));
    let pool = model.find_pool("anthropic").expect("anthropic pool");
    let ids: Vec<u64> = pool.keys.iter().map(|k| k.id).collect();
    assert_eq!(ids, vec![2, 1, 3]);
    assert!(
        model
            .key_meta("provider-std", "anthropic", 2)
            .is_some_and(|m| m.is_primary_active)
    );
    assert!(
        !model
            .key_meta("provider-std", "anthropic", 1)
            .is_some_and(|m| m.is_primary_active)
    );

    // 3. 将未使用供应商 minimax-cn 主模型绑定至已接管 Agent（claude）-> 待写入数 +1 且支持撤回
    assert_eq!(model.total_pending_write_count(), 0);
    let (_, _, bound_model, assigned) = model
        .assign_pool_primary_model_to_agent("minimax-cn", "claude")
        .expect("assign minimax-cn primary model to claude");
    assert!(assigned);
    assert!(!bound_model.is_empty());
    assert_eq!(model.total_pending_write_count(), 1);
    assert_eq!(
        model
            .find_agent("claude")
            .and_then(|a| a.policy.default_model.as_deref()),
        Some(bound_model.as_str())
    );
    assert!(model.open_pending_sync_diff(None).is_some());
    model.close_sync_diff_modal();

    // 再次点击同一未落盘绑定可干净撤回至基线
    let (_, _, _, still_assigned) = model
        .assign_pool_primary_model_to_agent("minimax-cn", "claude")
        .expect("revert pending binding");
    assert!(!still_assigned);
    assert_eq!(model.total_pending_write_count(), 0);
}
