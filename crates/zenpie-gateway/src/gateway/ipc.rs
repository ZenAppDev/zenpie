use std::sync::Arc;

use serde_json::{Value, json};

use super::{Shared, admin};

fn ok(v: Value) -> Vec<u8> {
    zenpie_x::json::to_vec(&json!({ "ok": v })).unwrap_or_default()
}

fn err(msg: impl std::fmt::Display) -> Vec<u8> {
    zenpie_x::json::to_vec(&json!({ "err": msg.to_string() })).unwrap_or_default()
}

fn str_arg<'a>(req: &'a Value, name: &str) -> Result<&'a str, String> {
    req.get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("缺少参数 {name}"))
}

pub(crate) async fn handle(s: Arc<Shared>, raw: Vec<u8>) -> Vec<u8> {
    let req: Value = match zenpie_x::json::from_slice(&raw) {
        Ok(v) => v,
        Err(e) => return err(format!("请求不是合法 JSON：{e}")),
    };
    let cmd = req.get("cmd").and_then(Value::as_str).unwrap_or_default();
    let result: Result<Value, String> = async {
        match cmd {
            "status" => {
                let mut val = zenpie_x::json::to_value(s.status_snapshot()).unwrap_or(Value::Null);
                let headless = !s.host_policy.allow_dylib_plugins;
                let stdio_mcp = s.allow_stdio_mcp;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("pid".into(), json!(std::process::id()));
                    obj.insert("headless".into(), json!(headless));
                    obj.insert("allow_stdio_mcp".into(), json!(stdio_mcp));
                }
                Ok(val)
            }
            "stop" => {
                s.request_shutdown();
                Ok(json!("stopping"))
            }
            "admin-key.add" => {
                let label = req.get("label").and_then(Value::as_str).unwrap_or("cli");
                admin::create_admin_key(&s, label)
                    .map(|r| zenpie_x::json::to_value(r).unwrap_or(Value::Null))
                    .map_err(|e| e.to_string())
            }
            "admin-key.list" => Ok(json!(
                s.config()
                    .admin_keys
                    .iter()
                    .map(|k| json!({"id": k.id, "label": k.label, "created_at": k.created_at}))
                    .collect::<Vec<_>>()
            )),
            "admin-key.remove" => admin::delete_admin_key(&s, str_arg(&req, "id")?, true)
                .map(|()| json!("removed"))
                .map_err(|e| e.to_string()),
            "admin-key.rotate" => {
                let id = str_arg(&req, "id")?;
                let label = s
                    .config()
                    .admin_keys
                    .iter()
                    .find(|k| k.id == id)
                    .map(|k| k.label.clone())
                    .ok_or_else(|| format!("管理 Key {id} 不存在"))?;
                let fresh = admin::create_admin_key(&s, &label).map_err(|e| e.to_string())?;
                admin::delete_admin_key(&s, id, true).map_err(|e| e.to_string())?;
                Ok(zenpie_x::json::to_value(fresh).unwrap_or(Value::Null))
            }
            "api-key.list" => Ok(json!(
                s.config()
                    .api_keys
                    .iter()
                    .map(|k| json!({
                        "id": k.id,
                        "label": k.label,
                        "agent": k.agent,
                        "models": k.models,
                        "allowed_zones": k.allowed_zones,
                        "allowed_envs": k.allowed_envs,
                        "profile": k.profile,
                        "created_at": k.created_at,
                    }))
                    .collect::<Vec<_>>()
            )),
            "api-key.add" => {
                let label = req
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or("cli")
                    .to_string();
                let agent = req.get("agent").and_then(Value::as_str).map(str::to_string);
                let str_vec = |field: &str| {
                    req.get(field)
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default()
                };
                admin::create_api_key(
                    &s,
                    admin::ApiKeySpec {
                        label,
                        agent,
                        models: str_vec("models"),
                        allowed_zones: str_vec("allowed_zones"),
                        allowed_envs: str_vec("allowed_envs"),
                        profile: req
                            .get("profile")
                            .and_then(Value::as_str)
                            .filter(|p| !p.is_empty())
                            .map(str::to_string),
                    },
                )
                .map(|r| zenpie_x::json::to_value(r).unwrap_or(Value::Null))
                .map_err(|e| e.to_string())
            }
            "api-key.remove" => admin::delete_api_key(&s, str_arg(&req, "id")?)
                .map(|()| json!("removed"))
                .map_err(|e| e.to_string()),
            "api-key.rotate" => {
                let id = str_arg(&req, "id")?;
                let spec = s
                    .config()
                    .api_keys
                    .iter()
                    .find(|k| k.id == id)
                    .map(|k| admin::ApiKeySpec {
                        label: k.label.clone(),
                        agent: k.agent.clone(),
                        models: k.models.clone(),
                        allowed_zones: k.allowed_zones.clone(),
                        allowed_envs: k.allowed_envs.clone(),
                        profile: k.profile.clone(),
                    })
                    .ok_or_else(|| format!("AI 调用密钥 {id} 不存在"))?;
                let fresh = admin::create_api_key(&s, spec).map_err(|e| e.to_string())?;
                admin::delete_api_key(&s, id).map_err(|e| e.to_string())?;
                Ok(zenpie_x::json::to_value(fresh).unwrap_or(Value::Null))
            }
            "plugins.list" => Ok(zenpie_x::json::to_value(s.plugin_infos()).unwrap_or(Value::Null)),
            "plugins.confirm" => s
                .confirm_plugin(str_arg(&req, "id")?, str_arg(&req, "sha256")?)
                .await
                .map(|()| json!("confirmed"))
                .map_err(|e| e.to_string()),
            "plugins.enable" | "plugins.disable" => s
                .set_enabled(str_arg(&req, "id")?, cmd == "plugins.enable")
                .await
                .map(|()| json!("ok"))
                .map_err(|e| e.to_string()),
            "plugins.reload" => s
                .reload_plugin(str_arg(&req, "id")?)
                .await
                .map(|()| json!("reloaded"))
                .map_err(|e| e.to_string()),
            "plugins.refresh" => s
                .refresh_plugins()
                .await
                .map(|()| json!("refreshed"))
                .map_err(|e| e.to_string()),
            "plugins.remove" => s
                .remove_plugin(str_arg(&req, "id")?)
                .await
                .map(|()| json!("removed"))
                .map_err(|e| e.to_string()),
            "sources.list" => s.sources().map(|v| json!(v)).map_err(|e| e.to_string()),
            "sources.add" => s
                .add_source(
                    str_arg(&req, "id")?,
                    str_arg(&req, "repository")?,
                    req.get("index_url").and_then(Value::as_str),
                )
                .map(|v| json!(v))
                .map_err(|e| e.to_string()),
            "sources.remove" => s
                .remove_source(str_arg(&req, "id")?)
                .map(|()| json!("removed"))
                .map_err(|e| e.to_string()),
            "plugins.discover" => s
                .discover(
                    req.get("source").and_then(Value::as_str),
                    req.get("mark_seen")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                )
                .await
                .map_err(|e| e.to_string()),
            "plugins.check-updates" => s
                .check_updates()
                .await
                .map(|v| json!(v))
                .map_err(|e| e.to_string()),
            "plugins.preview" => s
                .preview(
                    str_arg(&req, "id")?,
                    req.get("source").and_then(Value::as_str),
                )
                .await
                .map(|v| json!(v))
                .map_err(|e| e.to_string()),
            "plugins.preview-dev" => s
                .preview_dev(std::path::Path::new(str_arg(&req, "dir")?))
                .map(|v| json!(v))
                .map_err(|e| e.to_string()),
            "plugins.apply" => s
                .apply_staged_with_options(
                    str_arg(&req, "id")?,
                    str_arg(&req, "sha256")?,
                    req.get("enable").and_then(Value::as_bool),
                )
                .await
                .map_err(|e| e.to_string()),
            "plugins.update-unchanged" => {
                s.update_unchanged_perms().await.map_err(|e| e.to_string())
            }
            "plugins.rollback" => s
                .rollback_plugin(str_arg(&req, "id")?)
                .await
                .map(|v| json!({"version": v}))
                .map_err(|e| e.to_string()),
            "plugins.pin" | "plugins.unpin" => s
                .set_pinned(str_arg(&req, "id")?, cmd == "plugins.pin")
                .map(|()| json!("ok"))
                .map_err(|e| e.to_string()),
            "plugins.switch" => s
                .activate_exclusive(str_arg(&req, "id")?)
                .await
                .map_err(|e| e.to_string()),
            "peers.list" => Ok(zenpie_x::json::to_value(s.list_peers()).unwrap_or(Value::Null)),
            "peers.add" => {
                let add: zenpie_api::AddPeerRequest =
                    zenpie_x::json::from_value(req.get("peer").cloned().unwrap_or(Value::Null))
                        .map_err(|e| format!("参数 peer 不合法：{e}"))?;
                s.add_peer(add)
                    .await
                    .map(|p| zenpie_x::json::to_value(p).unwrap_or(Value::Null))
                    .map_err(|e| e.to_string())
            }
            "peers.remove" => s
                .remove_peer(str_arg(&req, "id")?)
                .map(|()| json!("removed"))
                .map_err(|e| e.to_string()),
            "peers.probe" => s
                .probe_peer(str_arg(&req, "id")?)
                .await
                .map(|p| zenpie_x::json::to_value(p).unwrap_or(Value::Null))
                .map_err(|e| e.to_string()),
            "sync.status" => super::sync::sync_status(&s)
                .await
                .map(|v| zenpie_x::json::to_value(v).unwrap_or(Value::Null))
                .map_err(|e| e.to_string()),
            "sync.test" => {
                let test_req: zenpie_api::SyncTestRequest =
                    zenpie_x::json::from_value(req.get("request").cloned().unwrap_or(Value::Null))
                        .unwrap_or_default();
                super::sync::sync_test(&s, test_req)
                    .await
                    .map(|v| zenpie_x::json::to_value(v).unwrap_or(Value::Null))
                    .map_err(|e| e.to_string())
            }
            "sync.config" => {
                let cfg: zenpie_api::SyncConfigDto =
                    zenpie_x::json::from_value(req.get("config").cloned().unwrap_or(Value::Null))
                        .map_err(|e| format!("参数 config 不合法：{e}"))?;
                super::sync::update_sync_config(&s, cfg)
                    .map(|v| zenpie_x::json::to_value(v).unwrap_or(Value::Null))
                    .map_err(|e| e.to_string())
            }
            "sync.fetch" => super::sync::sync_fetch(&s)
                .await
                .map(|v| zenpie_x::json::to_value(v).unwrap_or(Value::Null))
                .map_err(|e| e.to_string()),
            "sync.pull" => {
                let apply = req.get("apply").and_then(Value::as_bool).unwrap_or(false);
                super::sync::sync_pull(&s, apply)
                    .await
                    .map(|v| zenpie_x::json::to_value(v).unwrap_or(Value::Null))
                    .map_err(|e| e.to_string())
            }
            "sync.push" => {
                let message = req.get("message").and_then(Value::as_str);
                super::sync::sync_push(&s, message)
                    .await
                    .map(|v| zenpie_x::json::to_value(v).unwrap_or(Value::Null))
                    .map_err(|e| e.to_string())
            }
            "sync.resolve" => {
                let path = str_arg(&req, "path")?;
                let choice = match str_arg(&req, "choice")? {
                    "accept_remote" => zenpie_api::SyncResolutionChoice::AcceptRemote,
                    "keep_local" => zenpie_api::SyncResolutionChoice::KeepLocal,
                    other => {
                        return Err(format!(
                            "未知裁决选项 {other}（仅支持 keep_local / accept_remote）"
                        ));
                    }
                };
                super::sync::sync_resolve(&s, path, choice)
                    .await
                    .map(|v| zenpie_x::json::to_value(v).unwrap_or(Value::Null))
                    .map_err(|e| e.to_string())
            }
            "dev.advance-clock" => {
                if !s.dev_network {
                    Err("仅开发测试模式（--dev-allow-private-network）允许推进时钟".to_string())
                } else {
                    let delta = req
                        .get("ms")
                        .and_then(Value::as_u64)
                        .ok_or_else(|| "缺少非负整数参数 ms".to_string())?;
                    let now_ms = s.clock.advance_ms(delta);
                    Ok(json!({ "now_ms": now_ms }))
                }
            }
            other => Err(format!("未知命令 {other}")),
        }
    }
    .await;
    match result {
        Ok(v) => ok(v),
        Err(e) => err(e),
    }
}

#[derive(Debug, Clone)]
pub struct InitialBootstrap {
    pub admin_key: zenpie_api::NewKeyResponse,
    pub api_key: zenpie_api::NewKeyResponse,
    pub zone: String,
    pub env: Option<String>,
}

impl Shared {
    pub fn bootstrap_initial_keys_if_empty(
        &self,
    ) -> Result<Option<InitialBootstrap>, super::GatewayError> {
        let (is_empty, zone, env) = {
            let cfg = self.config();
            (
                cfg.admin_keys.is_empty() && cfg.api_keys.is_empty(),
                cfg.zone.clone(),
                cfg.env.clone(),
            )
        };
        if !is_empty {
            return Ok(None);
        }
        let admin_key = admin::create_admin_key(self, "initial-admin")?;
        let api_key = admin::create_api_key(
            self,
            admin::ApiKeySpec {
                label: "initial-api".to_string(),
                ..admin::ApiKeySpec::default()
            },
        )?;
        Ok(Some(InitialBootstrap {
            admin_key,
            api_key,
            zone,
            env,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zenpie_core::config::GatewayConfig;
    use zenpie_core::crypto::MasterKey;
    use zenpie_host::HostPolicy;
    use zenpie_host::probe::CrashGuard;
    use zenpie_host::wasm::HttpPolicy;
    use zenpie_x::dirs::Dirs;

    fn make_shared(http_policy: HttpPolicy) -> (tempfile::TempDir, Arc<Shared>) {
        make_shared_with(http_policy, HostPolicy::default(), true)
    }

    fn make_shared_with(
        http_policy: HttpPolicy,
        host_policy: HostPolicy,
        allow_stdio_mcp: bool,
    ) -> (tempfile::TempDir, Arc<Shared>) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = Dirs::under(tmp.path());
        dirs.ensure().expect("ensure dirs");
        let key = MasterKey::from_bytes([0x42; 32]);
        let guard = Arc::new(CrashGuard::open(dirs.state.clone()).expect("guard"));
        let shared = Shared::new(crate::gateway::SharedInit {
            dirs,
            instance_id: "inst_test".into(),
            key,
            config: GatewayConfig::default(),
            host_policy,
            http_policy,
            allow_stdio_mcp,
            guard,
            safe_mode: false,
        })
        .expect("shared");
        (tmp, shared)
    }

    #[tokio::test]
    async fn production_config_rejects_clock_advance_and_keeps_zero_offset() {
        let (_tmp, shared) = make_shared(HttpPolicy::default());
        assert!(!shared.dev_network);
        assert_eq!(shared.clock.offset_ms(), 0);

        let raw = zenpie_x::json::to_vec(&json!({"cmd": "dev.advance-clock", "ms": 30_000}))
            .expect("json");
        let resp: Value =
            zenpie_x::json::from_slice(&handle(Arc::clone(&shared), raw).await).expect("resp");
        assert!(
            resp.get("err").is_some(),
            "生产配置必须拒绝时钟推进：{resp}"
        );
        assert_eq!(shared.clock.offset_ms(), 0, "生产配置下时钟偏移必须恒为 0");
    }

    #[tokio::test]
    async fn dev_mode_advances_clock_via_local_ipc() {
        let (_tmp, shared) = make_shared(HttpPolicy::permissive_for_tests());
        assert!(shared.dev_network);
        let before = shared.now_ms();
        let raw = zenpie_x::json::to_vec(&json!({"cmd": "dev.advance-clock", "ms": 30_000}))
            .expect("json");
        let resp: Value =
            zenpie_x::json::from_slice(&handle(Arc::clone(&shared), raw).await).expect("resp");
        let now_ms = resp["ok"]["now_ms"].as_u64().expect("now_ms");
        assert!(now_ms >= before + 30_000);
        assert_eq!(shared.clock.offset_ms(), 30_000);
    }

    #[test]
    fn bootstrap_initial_keys_mints_once_when_both_key_lists_empty() {
        let (_tmp, shared) = make_shared(HttpPolicy::default());
        let first = shared
            .bootstrap_initial_keys_if_empty()
            .expect("bootstrap")
            .expect("should mint on empty config");
        assert!(first.admin_key.secret.starts_with("zpa_"));
        assert!(first.api_key.secret.starts_with("zpk_"));
        assert_eq!(shared.config().admin_keys.len(), 1);
        assert_eq!(shared.config().admin_keys[0].label, "initial-admin");
        assert_eq!(shared.config().api_keys.len(), 1);
        assert_eq!(shared.config().api_keys[0].label, "initial-api");

        let second = shared
            .bootstrap_initial_keys_if_empty()
            .expect("second check");
        assert!(second.is_none(), "已有密钥时不得重复签发");
    }

    #[tokio::test]
    async fn api_key_list_and_rotate_work_over_ipc() {
        let (_tmp, shared) = make_shared(HttpPolicy::default());
        let add_raw = zenpie_x::json::to_vec(&json!({
            "cmd": "api-key.add",
            "label": "cursor-dev",
            "agent": "cursor",
            "models": ["gpt-5"],
        }))
        .expect("json");
        let added: Value =
            zenpie_x::json::from_slice(&handle(Arc::clone(&shared), add_raw).await).expect("resp");
        let old_id = added["ok"]["id"].as_str().expect("id").to_string();
        let old_secret = added["ok"]["secret"].as_str().expect("secret").to_string();
        assert!(old_secret.starts_with("zpk_"));

        let list_raw = zenpie_x::json::to_vec(&json!({"cmd": "api-key.list"})).expect("json");
        let listed: Value =
            zenpie_x::json::from_slice(&handle(Arc::clone(&shared), list_raw).await).expect("resp");
        let arr = listed["ok"].as_array().expect("array");
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["id"], old_id);
        assert_eq!(arr[0]["label"], "cursor-dev");
        assert_eq!(arr[0]["agent"], "cursor");

        let rot_raw =
            zenpie_x::json::to_vec(&json!({"cmd": "api-key.rotate", "id": old_id})).expect("json");
        let rotated: Value =
            zenpie_x::json::from_slice(&handle(Arc::clone(&shared), rot_raw).await).expect("resp");
        let new_id = rotated["ok"]["id"].as_str().expect("new id");
        let new_secret = rotated["ok"]["secret"].as_str().expect("new secret");
        assert_ne!(new_id, old_id);
        assert_ne!(new_secret, old_secret);
        assert!(new_secret.starts_with("zpk_"));

        let list_after: Value = zenpie_x::json::from_slice(
            &handle(
                Arc::clone(&shared),
                zenpie_x::json::to_vec(&json!({"cmd": "api-key.list"})).expect("json"),
            )
            .await,
        )
        .expect("resp");
        let arr_after = list_after["ok"].as_array().expect("array");
        assert_eq!(arr_after.len(), 1);
        assert_eq!(arr_after[0]["id"], new_id);
        assert_eq!(arr_after[0]["label"], "cursor-dev");
        assert_eq!(arr_after[0]["agent"], "cursor");
        assert_eq!(arr_after[0]["models"], json!(["gpt-5"]));
    }

    #[tokio::test]
    async fn status_reports_headless_and_allow_stdio_mcp_flags() {
        let (_tmp1, default_shared) = make_shared(HttpPolicy::default());
        let req = zenpie_x::json::to_vec(&json!({"cmd": "status"})).expect("json");
        let default_raw = handle(Arc::clone(&default_shared), req.clone()).await;
        let default_resp: Value = zenpie_x::json::from_slice(&default_raw).expect("resp");
        let ok = &default_resp["ok"];
        assert_eq!(ok["headless"], json!(false));
        assert_eq!(ok["allow_stdio_mcp"], json!(true));

        let policy = HostPolicy::headless();
        let (_tmp2, headless_shared) = make_shared_with(HttpPolicy::default(), policy, false);
        let headless_raw = handle(Arc::clone(&headless_shared), req).await;
        let headless_resp: Value = zenpie_x::json::from_slice(&headless_raw).expect("resp");
        let ok = &headless_resp["ok"];
        assert_eq!(ok["headless"], json!(true));
        assert_eq!(ok["allow_stdio_mcp"], json!(false));
    }
}
