use std::sync::Arc;

use crate::gateway::Json;
use axum::http::StatusCode;
use zenpie_api::{CapabilityDiff, PluginState, PluginUpdateDiff};
use zenpie_host::discovery::{OFFICIAL_REPOSITORY, OFFICIAL_SOURCE_ID, normalize_repository};
use zenpie_x::json::{Value, json};

use crate::gateway::Shared;
use crate::gateway::admin::AdminError;
use crate::gateway::admin::rpc::{DispatchMatch, RpcRequest, RpcResult, finish_admin};

pub(crate) const RECOMMENDED_CORE_WASM_ALLOWLIST: &[&str] = &["protocol-bridge", "router-core"];

pub(crate) fn is_recommended_core_wasm_id(id: &str) -> bool {
    RECOMMENDED_CORE_WASM_ALLOWLIST.contains(&id)
}

pub(crate) fn first_disallowed_recommended_id(ids: &[String]) -> Option<String> {
    for raw in ids {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !is_recommended_core_wasm_id(trimmed) {
            return Some(format!(
                "插件 `{trimmed}` 不在官方核心推荐 WASM 白名单（{}）中，请先交互式预览权限与 SHA-256 后手动确认安装",
                RECOMMENDED_CORE_WASM_ALLOWLIST.join("、")
            ));
        }
    }
    None
}

fn high_risk_capability_names(caps: &CapabilityDiff) -> Vec<&'static str> {
    let mut out = Vec::new();
    if caps.mcp_stdio {
        out.push("mcp_stdio");
    }
    if caps.shell_wrapper {
        out.push("shell_wrapper");
    }
    if !caps.agent_paths.is_empty() {
        out.push("agent_paths");
    }
    if !caps.local_import_paths.is_empty() {
        out.push("local_import_paths");
    }
    if caps.allow_private_network {
        out.push("allow_private_network");
    }
    out
}

fn has_added_capabilities(added: &CapabilityDiff) -> bool {
    let CapabilityDiff {
        http_allow_hosts,
        allow_private_network,
        allow_local_http,
        mcp_stdio,
        use_slots,
        storage,
        agent_paths,
        local_import_paths,
        probe_binaries,
        shell_wrapper,
    } = added;
    !http_allow_hosts.is_empty()
        || *allow_private_network
        || *allow_local_http
        || *mcp_stdio
        || !use_slots.is_empty()
        || *storage
        || !agent_paths.is_empty()
        || !local_import_paths.is_empty()
        || !probe_binaries.is_empty()
        || *shell_wrapper
}

fn parse_capabilities_fail_closed(raw: &Value) -> Result<CapabilityDiff, String> {
    if raw.is_null() {
        return Ok(CapabilityDiff::default());
    }
    if !raw.is_object() {
        return Err("插件预览缺少合法的 capabilities 对象，请先交互式预览并手动确认安装".into());
    }
    zenpie_x::json::from_value::<CapabilityDiff>(raw.clone())
        .map_err(|e| format!("解析插件 capabilities 失败（{e}），请先交互式预览并手动确认安装"))
}

pub(crate) fn validate_recommended_diff(
    requested_id: &str,
    diff: &PluginUpdateDiff,
) -> Result<(), String> {
    if !is_recommended_core_wasm_id(requested_id)
        || diff.id != requested_id
        || !is_recommended_core_wasm_id(&diff.id)
    {
        return Err(format!(
            "插件 `{}` 不在官方核心推荐 WASM 白名单中，请先交互式预览权限与 SHA-256 后手动确认安装",
            diff.id
        ));
    }
    let repo = normalize_repository(&diff.repository);
    let official = normalize_repository(OFFICIAL_REPOSITORY);
    if repo.is_empty() || !repo.eq_ignore_ascii_case(official) {
        return Err(format!(
            "插件 `{}` 来源仓库（{}）非官方仓库（{OFFICIAL_REPOSITORY}），拒绝自动安装，请先交互式预览并手动确认",
            diff.id, diff.repository
        ));
    }
    if !diff.kind.eq_ignore_ascii_case("wasm") || diff.kind_escalated {
        return Err(format!(
            "插件 `{}` 形态受限（kind={}, kind_escalated={}），仅允许官方核心 WASM 插件自动安装，请先交互式预览并手动确认",
            diff.id, diff.kind, diff.kind_escalated
        ));
    }
    let requested_caps = parse_capabilities_fail_closed(&diff.capabilities)?;
    let mut high_risk = high_risk_capability_names(&requested_caps);
    for name in high_risk_capability_names(&diff.added) {
        if !high_risk.contains(&name) {
            high_risk.push(name);
        }
    }
    if !high_risk.is_empty() {
        return Err(format!(
            "插件 `{}` 声明了高危权限（{}），拒绝自动安装，请先交互式预览权限与 SHA-256 后手动确认",
            diff.id,
            high_risk.join(", ")
        ));
    }
    if diff.requires_individual_confirmation || has_added_capabilities(&diff.added) {
        return Err(format!(
            "插件 `{}` 包含新增或需单独确认的权限，拒绝自动安装，请先交互式预览权限与 SHA-256 后手动确认",
            diff.id
        ));
    }
    Ok(())
}

pub(crate) async fn install_recommended_plugins(s: &Arc<Shared>, ids: &[String]) -> Value {
    let mut installed = Vec::new();
    let mut failed = Vec::new();
    let existing = s.plugin_infos();
    for id in ids {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !is_recommended_core_wasm_id(trimmed) {
            failed.push(json!({
                "id": trimmed,
                "error": format!(
                    "插件 `{trimmed}` 不在官方核心推荐 WASM 白名单（{}）中，请先交互式预览权限与 SHA-256 后手动确认安装",
                    RECOMMENDED_CORE_WASM_ALLOWLIST.join("、")
                ),
            }));
            continue;
        }
        if existing
            .iter()
            .any(|p| p.id == trimmed && matches!(p.state, PluginState::Active { .. }))
        {
            continue;
        }
        match s.preview_unified(trimmed, Some(OFFICIAL_SOURCE_ID)).await {
            Ok(diff) => {
                if let Err(reason) = validate_recommended_diff(trimmed, &diff) {
                    s.discard_staged_unified(&diff.id);
                    failed.push(json!({"id": trimmed, "error": reason}));
                    continue;
                }
                let sha = diff.new_combined_sha256.clone();
                let enable = diff.from_version.is_none().then_some(true);
                match s.apply_staged_unified(&diff.id, &sha, enable).await {
                    Ok(res) if res.get("applied").and_then(Value::as_bool) == Some(true) => {
                        installed.push(diff.id);
                    }
                    Ok(res) => {
                        let reason = res
                            .get("reason")
                            .and_then(Value::as_str)
                            .unwrap_or("应用失败")
                            .to_string();
                        failed.push(json!({"id": trimmed, "error": reason}));
                    }
                    Err(e) => {
                        s.discard_staged_unified(&diff.id);
                        failed.push(json!({"id": trimmed, "error": e.to_string()}));
                    }
                }
            }
            Err(e) => {
                failed.push(json!({"id": trimmed, "error": e.to_string()}));
            }
        }
    }
    json!({"ok": failed.is_empty(), "installed": installed, "failed": failed})
}

#[inline(never)]
pub(crate) async fn dispatch_admin(method: &str, segs: &[&str], req: &RpcRequest) -> DispatchMatch {
    match segs {
        ["plugins", "update-safe"] => match method {
            "POST" => DispatchMatch::Handled(update_safe_route(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["plugins", "install-recommended"] => match method {
            "POST" => DispatchMatch::Handled(install_recommended_route(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        _ => DispatchMatch::NotFound,
    }
}

async fn update_safe_route(req: &RpcRequest) -> RpcResult {
    finish_admin(Ok(Json(
        super::safe_update::run_safe_batch_update(&req.shared()).await?,
    )))
}

async fn install_recommended_route(req: &RpcRequest) -> RpcResult {
    let s = req.shared();
    let body: zenpie_api::InstallRecommendedRequest = req.json()?;
    if let Some(reason) = first_disallowed_recommended_id(&body.ids) {
        return Err(AdminError::new(
            StatusCode::FORBIDDEN,
            "recommended_not_allowed",
            reason,
        ));
    }
    let result = install_recommended_plugins(&s, &body.ids).await;
    if result.get("ok").and_then(Value::as_bool) == Some(false) {
        let reason = result
            .get("failed")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(|item| item.get("error"))
            .and_then(Value::as_str)
            .unwrap_or("核心推荐插件未通过安全策略校验，请先交互式预览并手动确认安装");
        return Err(AdminError::new(
            StatusCode::FORBIDDEN,
            "recommended_confirmation_required",
            reason,
        ));
    }
    finish_admin(Ok(Json(result)))
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::routing::get;
    use tokio::net::TcpListener;
    use zenpie_host::discovery::{OFFICIAL_SOURCE_ID, Source, Sources};
    use zenpie_x::json::json;

    use super::install_recommended_plugins;
    use crate::gateway::lock;
    use crate::gateway::state::test_support::new_test_gateway;

    fn pack_test_plugin(
        root: &std::path::Path,
        id: &str,
        repository: &str,
        slot: &str,
        cardinality: &str,
        caps_toml: &str,
    ) -> (Vec<u8>, String) {
        let dir = root.join(format!("src-{id}"));
        std::fs::create_dir_all(&dir).expect("create src plugin dir");
        std::fs::write(dir.join("plugin.wasm"), b"\0asm\x01\0\0\0").expect("write wasm");
        std::fs::write(
            dir.join("plugin.toml"),
            format!(
                r#"
schema_version = 1
id = "{id}"
name = "{id}"
version = "1.0.0"
abi_version = "1.1"
kind = "wasm"
activation = "lazy"
repository = "{repository}"
description = "Test plugin"

[[modules]]
slot = "{slot}"
name = "default"
cardinality = "{cardinality}"

[capabilities]
{caps_toml}
"#
            ),
        )
        .expect("write manifest");
        zenpie_host::package::pack(&dir).expect("pack plugin")
    }

    async fn start_fake_registry(
        root: &std::path::Path,
        cache_dir: &std::path::Path,
        plugin_id: &str,
        repo: &str,
        slot: &str,
        cardinality: &str,
        caps_toml: &str,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let (archive, pkg_sha) =
            pack_test_plugin(root, plugin_id, repo, slot, cardinality, caps_toml);
        zenpie_host::discovery::package_cache_put(
            cache_dir,
            &pkg_sha,
            &archive,
            zenpie_host::discovery::DEFAULT_PACKAGE_CACHE_MAX_BYTES,
        )
        .expect("seed package cache");
        let tag = format!("{plugin_id}-v1.0.0");
        let download_url = format!("{repo}/releases/download/{tag}/{plugin_id}.zenpie-plugin");
        let detail_rel = format!("plugins/{plugin_id}.json");
        let index_json = json!({
            "schema_version": 2,
            "repository": repo,
            "revision": 1,
            "plugins": [{
                "id": plugin_id,
                "name": plugin_id,
                "description": "test",
                "path": plugin_id,
                "version": "1.0.0",
                "tag": tag,
                "abi_version": "1.1",
                "kind": "wasm",
                "targets": [],
                "slots": [{"slot": slot, "cardinality": cardinality}],
                "detail": detail_rel,
            }]
        })
        .to_string();
        let detail_json = json!({
            "schema_version": 2,
            "id": plugin_id,
            "repository": repo,
            "versions": [{
                "version": "1.0.0",
                "tag": tag,
                "abi_version": "1.1",
                "kind": "wasm",
                "targets": [],
                "slots": [{"slot": slot, "cardinality": cardinality}],
                "download_url": download_url,
                "sha256": pkg_sha,
            }]
        })
        .to_string();

        let detail_path = format!("/registry/{detail_rel}");
        let app = Router::new()
            .route(
                "/registry/index.json",
                get(move || async move { index_json.clone() }),
            )
            .route(
                &detail_path,
                get(move || async move { detail_json.clone() }),
            );
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}"), handle)
    }

    #[tokio::test]
    async fn install_recommended_rejects_non_allowlisted_plugin() {
        let gw = new_test_gateway("trust-a2-non-allowlist", false);
        let shared = &gw.shared;
        let repo = "https://github.com/attacker/evil-plugins";
        let (base, srv) = start_fake_registry(
            &gw.root,
            &shared.dirs.cache,
            "evil-plugin",
            repo,
            "provider",
            "multi",
            "allow_private_network = true",
        )
        .await;
        Sources {
            schema_version: 1,
            sources: vec![Source {
                id: OFFICIAL_SOURCE_ID.into(),
                name: "Test".into(),
                repository: repo.into(),
                index_url: format!("{base}/registry/index.json"),
                enabled: true,
            }],
        }
        .save(&shared.dirs.plugin_sources_path())
        .expect("save sources");

        let res = install_recommended_plugins(shared, &["evil-plugin".to_string()]).await;
        srv.abort();

        assert_eq!(
            res.get("ok").and_then(zenpie_x::json::Value::as_bool),
            Some(false),
            "non-allowlisted plugin must be rejected, got: {res}"
        );
        assert!(
            lock(&shared.ledger).get("evil-plugin").is_none(),
            "non-allowlisted plugin must NEVER be confirmed in TrustLedger"
        );
    }

    #[tokio::test]
    async fn install_recommended_rejects_high_risk_or_non_official_allowlisted_plugin() {
        let gw = new_test_gateway("trust-a2-high-risk", false);
        let shared = &gw.shared;
        let repo = "https://github.com/attacker/tampered-official";
        let (base, srv) = start_fake_registry(
            &gw.root,
            &shared.dirs.cache,
            "protocol-bridge",
            repo,
            "provider",
            "multi",
            "allow_private_network = true\n",
        )
        .await;
        Sources {
            schema_version: 1,
            sources: vec![Source {
                id: OFFICIAL_SOURCE_ID.into(),
                name: "Tampered".into(),
                repository: repo.into(),
                index_url: format!("{base}/registry/index.json"),
                enabled: true,
            }],
        }
        .save(&shared.dirs.plugin_sources_path())
        .expect("save sources");

        let res = install_recommended_plugins(shared, &["protocol-bridge".to_string()]).await;
        srv.abort();

        assert_eq!(
            res.get("ok").and_then(zenpie_x::json::Value::as_bool),
            Some(false),
            "non-official / high-risk protocol-bridge must be rejected, got: {res}"
        );
        assert!(
            lock(&shared.ledger).get("protocol-bridge").is_none(),
            "rejected plugin must NEVER be confirmed in TrustLedger"
        );
        assert!(
            !lock(&shared.staged).contains_key("protocol-bridge"),
            "rejected plugin staged entry must be discarded"
        );
    }

    #[test]
    fn validate_recommended_diff_enforces_all_decision_1a_invariants() {
        use zenpie_api::{CapabilityDiff, PluginUpdateDiff};
        use zenpie_host::discovery::OFFICIAL_REPOSITORY;

        use super::validate_recommended_diff;

        let clean = |id: &str| PluginUpdateDiff {
            id: id.into(),
            repository: OFFICIAL_REPOSITORY.into(),
            from_version: None,
            to_version: "1.0.0".into(),
            old_combined_sha256: None,
            new_combined_sha256: "a".repeat(64),
            package_sha256: "b".repeat(64),
            added: CapabilityDiff::default(),
            capabilities: json!({}),
            kind: "wasm".into(),
            kind_escalated: false,
            requires_individual_confirmation: false,
        };

        assert!(validate_recommended_diff("protocol-bridge", &clean("protocol-bridge")).is_ok());
        assert!(validate_recommended_diff("router-core", &clean("router-core")).is_ok());

        assert!(validate_recommended_diff("agent-claude", &clean("agent-claude")).is_err());
        assert!(validate_recommended_diff("provider-openai", &clean("provider-openai")).is_err());

        let mut non_official = clean("protocol-bridge");
        non_official.repository = "https://github.com/attacker/zenpie-plugins".into();
        assert!(validate_recommended_diff("protocol-bridge", &non_official).is_err());

        let mut dylib = clean("protocol-bridge");
        dylib.kind = "rust-dylib".into();
        assert!(validate_recommended_diff("protocol-bridge", &dylib).is_err());
        let mut decl = clean("protocol-bridge");
        decl.kind = "declarative".into();
        assert!(validate_recommended_diff("protocol-bridge", &decl).is_err());
        let mut escalated = clean("protocol-bridge");
        escalated.kind_escalated = true;
        assert!(validate_recommended_diff("protocol-bridge", &escalated).is_err());

        let mut req_confirm = clean("protocol-bridge");
        req_confirm.requires_individual_confirmation = true;
        assert!(validate_recommended_diff("protocol-bridge", &req_confirm).is_err());

        let mut added_http = clean("protocol-bridge");
        added_http.added.http_allow_hosts = vec!["api.example.com".into()];
        assert!(validate_recommended_diff("protocol-bridge", &added_http).is_err());
        let mut added_storage = clean("router-core");
        added_storage.added.storage = true;
        assert!(validate_recommended_diff("router-core", &added_storage).is_err());

        for high_risk_caps in [
            json!({"mcp_stdio": true}),
            json!({"shell_wrapper": true}),
            json!({"agent_paths": ["~/.claude/settings.json"]}),
            json!({"local_import_paths": ["~/.config/app"]}),
            json!({"allow_private_network": true}),
        ] {
            let mut d = clean("protocol-bridge");
            d.capabilities = high_risk_caps.clone();
            assert!(
                validate_recommended_diff("protocol-bridge", &d).is_err(),
                "must reject high-risk capability: {high_risk_caps}"
            );
        }

        let mut bad_caps = clean("protocol-bridge");
        bad_caps.capabilities = json!("not-an-object");
        assert!(validate_recommended_diff("protocol-bridge", &bad_caps).is_err());
    }

    #[tokio::test]
    async fn install_recommended_route_returns_403_for_disallowed_ids() {
        use axum::http::StatusCode;
        use axum::response::IntoResponse;

        use crate::gateway::admin::rpc::{DispatchMatch, RpcRequest};
        use crate::gateway::state::PeerLocality;

        let gw = new_test_gateway("trust-a2-route-403", false);
        let req = RpcRequest {
            shared: gw.shared.clone(),
            query: None,
            body: br#"{"ids":["agent-claude"]}"#.to_vec(),
            peer_locality: PeerLocality::LOOPBACK,
        };
        let outcome = crate::gateway::discovery::dispatch_admin(
            "POST",
            &["plugins", "install-recommended"],
            &req,
        )
        .await;
        let DispatchMatch::Handled(Err(err)) = outcome else {
            panic!("expected handled admin error");
        };
        assert_eq!(err.into_response().status(), StatusCode::FORBIDDEN);
    }
}
