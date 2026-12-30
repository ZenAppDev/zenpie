//! Provider OAuth / Device-Code / Local-Import login and declarative plugin settings IPC.

use std::collections::BTreeMap;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};
use zenpie_abi::json::{Map as AbiMap, Value as AbiValue};
use zenpie_api::{
    FieldKind, FieldSpec, McpOAuthAuthorizeRequest, McpOAuthFinishRequest, ProbedLocalImport,
    ProviderFinishRequest,
};
use zenpie_gui_model::hub::{Request, Response};
use zenpie_gui_model::i18n::{HostKey, host_f, host_t};
use zenpie_gui_model::oauth_loopback::{
    OAuthLoopbackEvent, OAuthLoopbackStartRequest, extract_localhost_callback_target,
};
use zenpie_gui_model::plugins::{PluginDrawerRequest, PluginDrawerResponse, PluginHost};
use zenpie_gui_model::session::Command;

use super::{AppActor, snapshot_locked};
use crate::json_bridge::{abi_to_serde, serde_to_abi};
use crate::snapshot::UiSnapshot;

const SETTINGS_WAIT_TIMEOUT: Duration = Duration::from_secs(4);
const LOOPBACK_START_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_PENDING_GRANTS: usize = 8;

pub(super) struct ActiveLoopback {
    pub(super) handle_id: String,
    pub(super) session_id: Option<String>,
    pub(super) rx: Receiver<OAuthLoopbackEvent>,
}

pub(super) struct PendingHostGrant {
    pub(super) plugin: String,
    pub(super) provider: String,
    pub(super) req: ProviderFinishRequest,
    pub(super) host: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiLocalImportSource {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
    pub detected: bool,
    pub display_path: String,
    pub read_scope_hint: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiLocalImport {
    pub session_id: String,
    pub sources: Vec<UiLocalImportSource>,
    pub allow_manual_paste: bool,
}

impl From<ProbedLocalImport> for UiLocalImport {
    fn from(p: ProbedLocalImport) -> Self {
        Self {
            session_id: p.session_id,
            sources: p
                .sources
                .into_iter()
                .map(|s| UiLocalImportSource {
                    display_path: s.display_path(),
                    read_scope_hint: s.read_scope_hint(),
                    id: s.id,
                    label: s.label,
                    description: s.description,
                    detected: s.detected,
                })
                .collect(),
            allow_manual_paste: p.allow_manual_paste,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiAuthStart {
    pub auth_id: String,
    pub method: String,
    /// `"local_import" | "loopback" | "callback_manual" | "device_code"`
    pub mode: &'static str,
    pub verification_uri: Option<String>,
    pub user_code: Option<String>,
    pub instructions: Option<String>,
    pub interval_secs: u64,
    pub host_code_verifier: Option<String>,
    pub redirect_origin: Option<String>,
    pub loopback_handle_id: Option<String>,
    pub loopback_port: Option<u16>,
    pub loopback_error: Option<String>,
    pub local_import: Option<UiLocalImport>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum UiLoopbackPoll {
    Pending,
    Received { target: String },
    Timeout,
    Error { error: String },
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum UiAuthFinishResult {
    Done {
        message: String,
        snapshot: Box<UiSnapshot>,
    },
    Pending,
    HostGrantRequired {
        grant_token: String,
        host: String,
    },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiSelectOption {
    pub value: String,
    pub label: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiVisibleWhen {
    pub field: String,
    pub equals: Value,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiConfigField {
    pub key: String,
    pub label: String,
    pub description: Option<String>,
    pub group: Option<String>,
    pub kind: &'static str,
    pub required: bool,
    pub default: Option<Value>,
    pub placeholder: Option<String>,
    pub advanced: bool,
    pub options: Vec<UiSelectOption>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub visible_when: Option<UiVisibleWhen>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiPluginSettings {
    pub plugin: String,
    pub module: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub fields: Vec<UiConfigField>,
    pub values: BTreeMap<String, Value>,
    pub granted_hosts: Vec<String>,
    pub manifest_hosts: Vec<String>,
    pub allow_private_network: bool,
    pub has_test_action: bool,
    pub status_summary: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiTestConnectionResult {
    pub ok: bool,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum UiMcpOAuthStart {
    #[serde(rename_all = "camelCase")]
    Ready {
        auth_id: String,
        verification_uri: String,
        loopback_handle_id: Option<String>,
        loopback_port: Option<u16>,
        loopback_error: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    HostGrantRequired {
        plugin_id: String,
        hosts: Vec<String>,
        message: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum UiMcpOAuthFinish {
    #[serde(rename_all = "camelCase")]
    Done {
        message: String,
        snapshot: Box<UiSnapshot>,
    },
    #[serde(rename_all = "camelCase")]
    HostGrantRequired {
        plugin_id: String,
        hosts: Vec<String>,
        message: Option<String>,
    },
}

fn json_str(val: &AbiValue, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| val.get(*k).and_then(AbiValue::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

pub fn format_finish_input(
    raw_input: &str,
    host_code_verifier: Option<&str>,
    redirect_origin: Option<&str>,
) -> String {
    if let Some(verifier) = host_code_verifier.filter(|s| !s.is_empty()) {
        json!({
            "callback_url": raw_input.trim(),
            "code_verifier": verifier,
            "redirect_origin": redirect_origin.unwrap_or(""),
        })
        .to_string()
    } else {
        raw_input.trim().to_string()
    }
}

pub fn is_pending_auth_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    ["pending", "refused", "slow_down"]
        .iter()
        .any(|k| lower.contains(k))
        || ["等待", "尚未完成", "授权未完成"]
            .iter()
            .any(|k| err.contains(k))
}

fn manifest_capabilities_of(capabilities: &AbiValue) -> (Vec<String>, bool) {
    let hosts = capabilities
        .get("http_allow_hosts")
        .and_then(AbiValue::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(AbiValue::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let allow_private = capabilities
        .get("allow_private_network")
        .and_then(AbiValue::as_bool)
        .unwrap_or(false);
    (hosts, allow_private)
}

fn project_field(spec: &FieldSpec) -> Option<UiConfigField> {
    if matches!(spec.kind, FieldKind::Secret { .. } | FieldKind::Unknown) {
        return None;
    }
    let (options, min, max) = match &spec.kind {
        FieldKind::Select { options } | FieldKind::MultiSelect { options } => (
            options
                .iter()
                .map(|o| UiSelectOption {
                    value: o.value.clone(),
                    label: if o.label.trim().is_empty() {
                        o.value.clone()
                    } else {
                        o.label.clone()
                    },
                    description: o.description.clone(),
                })
                .collect(),
            None,
            None,
        ),
        FieldKind::Integer { min, max } => {
            (Vec::new(), min.map(|v| v as f64), max.map(|v| v as f64))
        }
        FieldKind::Number { min, max } => (Vec::new(), *min, *max),
        _ => (Vec::new(), None, None),
    };
    Some(UiConfigField {
        key: spec.key.clone(),
        label: if spec.label.trim().is_empty() {
            spec.key.clone()
        } else {
            spec.label.clone()
        },
        description: spec.description.clone(),
        group: spec.group.clone(),
        kind: spec.kind.kind_str(),
        required: spec.required,
        default: spec.default.as_ref().map(abi_to_serde),
        placeholder: spec.placeholder.clone(),
        advanced: spec.advanced,
        options,
        min,
        max,
        visible_when: spec.visible_when.as_ref().map(|v| UiVisibleWhen {
            field: v.field.clone(),
            equals: abi_to_serde(&v.equals),
        }),
    })
}

pub struct VendorAuthFinishArgs {
    pub plugin: String,
    pub provider: String,
    pub auth_id: String,
    pub input: String,
    pub label: String,
    pub host_code_verifier: Option<String>,
    pub redirect_origin: Option<String>,
}

impl AppActor {
    fn cancel_active_loopback_locked(&self, st: &mut super::State) -> Option<String> {
        st.oauth_loopback
            .take()
            .and_then(|active| active.session_id)
    }

    pub fn vendor_auth_cancel_loopback(&self, handle_id: Option<String>) {
        let session_id = {
            let mut st = self.lock_state();
            let matches = match (&st.oauth_loopback, &handle_id) {
                (Some(active), Some(wanted)) => active.handle_id == *wanted,
                (Some(_), None) => true,
                _ => false,
            };
            if matches {
                self.cancel_active_loopback_locked(&mut st)
            } else {
                None
            }
        };
        if let Some(session_id) = session_id {
            self.send_commands(vec![Command::CancelOAuthLoopback { session_id }]);
        }
    }

    pub fn vendor_auth_poll_loopback(&self, handle_id: String) -> UiLoopbackPoll {
        let mut st = self.lock_state();
        let Some(active) = st.oauth_loopback.as_mut() else {
            return UiLoopbackPoll::Pending;
        };
        if active.handle_id != handle_id {
            return UiLoopbackPoll::Pending;
        }
        match active.rx.try_recv() {
            Ok(OAuthLoopbackEvent::Started(started)) => {
                active.session_id = Some(started.session_id);
                UiLoopbackPoll::Pending
            }
            Ok(OAuthLoopbackEvent::Received { target }) => {
                st.oauth_loopback = None;
                UiLoopbackPoll::Received { target }
            }
            Ok(OAuthLoopbackEvent::Timeout) => {
                st.oauth_loopback = None;
                UiLoopbackPoll::Timeout
            }
            Ok(OAuthLoopbackEvent::Error(error)) => {
                st.oauth_loopback = None;
                UiLoopbackPoll::Error { error }
            }
            Err(TryRecvError::Empty) => UiLoopbackPoll::Pending,
            Err(TryRecvError::Disconnected) => {
                st.oauth_loopback = None;
                UiLoopbackPoll::Timeout
            }
        }
    }

    pub async fn vendor_auth_start(
        &self,
        plugin: String,
        provider: String,
        method: String,
    ) -> Result<UiAuthStart, String> {
        self.vendor_auth_cancel_loopback(None);
        let resp = self
            .ask_hub(Request::ProviderAuthorize {
                plugin: plugin.clone(),
                provider: provider.clone(),
                method: method.clone(),
            })
            .await?;
        let Response::ProviderAuthorized(val) = resp else {
            return Err(host_t(HostKey::AuthInvalidAuthorizeResponse).into());
        };
        let auth_id = json_str(&val, &["auth_id", "device_code"])
            .ok_or_else(|| host_t(HostKey::AuthMissingSessionId).to_string())?;
        let verification_uri = json_str(
            &val,
            &["verification_uri_complete", "verification_uri", "url"],
        );
        let user_code = json_str(&val, &["user_code"]);
        let instructions = json_str(&val, &["instructions", "message"]);
        let interval_secs = val
            .get("interval")
            .and_then(AbiValue::as_u64)
            .unwrap_or(5)
            .clamp(2, 15);
        let host_code_verifier = json_str(&val, &["host_code_verifier"]);

        if val.get("local_import").is_some_and(|v| !v.is_null()) {
            let (reply, rx) = std::sync::mpsc::channel();
            self.send_commands(vec![Command::ProbeLocalImport {
                plugin_id: plugin,
                authorize_response: val,
                reply,
            }]);
            let probed = tauri::async_runtime::spawn_blocking(move || {
                rx.recv_timeout(Duration::from_secs(10))
                    .map_err(|_| host_t(HostKey::AuthLocalImportTimeout).to_string())?
            })
            .await
            .map_err(|_| host_t(HostKey::AuthLocalImportFailed).to_string())??;
            let local = probed
                .ok_or_else(|| host_t(HostKey::AuthMissingLocalImportInfo).to_string())?;
            return Ok(UiAuthStart {
                auth_id,
                method,
                mode: "local_import",
                verification_uri: None,
                user_code: None,
                instructions,
                interval_secs,
                host_code_verifier: None,
                redirect_origin: None,
                loopback_handle_id: None,
                loopback_port: None,
                loopback_error: None,
                local_import: Some(UiLocalImport::from(local)),
            });
        }

        let cb = extract_localhost_callback_target(&val, verification_uri.as_deref());
        let redirect_origin = cb.as_ref().map(|t| t.origin.clone());
        let is_local_workspace = self.lock_state().live.workspace_active.is_local();

        if let Some(target) = cb {
            if !is_local_workspace {
                return Ok(UiAuthStart {
                    auth_id,
                    method,
                    mode: "callback_manual",
                    verification_uri,
                    user_code,
                    instructions,
                    interval_secs,
                    host_code_verifier,
                    redirect_origin,
                    loopback_handle_id: None,
                    loopback_port: None,
                    loopback_error: Some(host_t(HostKey::AuthRemoteNoLoopback).into()),
                    local_import: None,
                });
            }

            let use_localhost = target.origin.starts_with("http://localhost");
            let req = OAuthLoopbackStartRequest {
                use_localhost,
                port: target.port,
                path: target.path.clone(),
                paths: target.paths.clone(),
            };
            let (reply, rx) = std::sync::mpsc::channel();
            self.send_commands(vec![Command::StartOAuthLoopback {
                request: req,
                reply,
            }]);

            let (first, rx) = tauri::async_runtime::spawn_blocking(move || {
                let first = rx.recv_timeout(LOOPBACK_START_TIMEOUT).ok();
                (first, rx)
            })
            .await
            .map_err(|_| host_t(HostKey::AuthLoopbackStartFailed).to_string())?;

            let handle_id = format!(
                "lb-{}",
                self.next_undo
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            );
            match first {
                Some(OAuthLoopbackEvent::Started(started)) => {
                    let bound_port = started.bound_port;
                    let origin = started.origin;
                    let mut st = self.lock_state();
                    st.oauth_loopback = Some(ActiveLoopback {
                        handle_id: handle_id.clone(),
                        session_id: Some(started.session_id),
                        rx,
                    });
                    return Ok(UiAuthStart {
                        auth_id,
                        method,
                        mode: "loopback",
                        verification_uri,
                        user_code,
                        instructions,
                        interval_secs,
                        host_code_verifier,
                        redirect_origin: Some(origin),
                        loopback_handle_id: Some(handle_id),
                        loopback_port: Some(bound_port),
                        loopback_error: None,
                        local_import: None,
                    });
                }
                Some(OAuthLoopbackEvent::Error(err)) => {
                    return Ok(UiAuthStart {
                        auth_id,
                        method,
                        mode: "callback_manual",
                        verification_uri,
                        user_code,
                        instructions,
                        interval_secs,
                        host_code_verifier,
                        redirect_origin,
                        loopback_handle_id: None,
                        loopback_port: None,
                        loopback_error: Some({
                            let port = target.port.to_string();
                            host_f(
                                HostKey::AuthLoopbackPortFailed,
                                &[("port", &port), ("detail", &err)],
                            )
                        }),
                        local_import: None,
                    });
                }
                _ => {
                    let mut st = self.lock_state();
                    st.oauth_loopback = Some(ActiveLoopback {
                        handle_id: handle_id.clone(),
                        session_id: None,
                        rx,
                    });
                    return Ok(UiAuthStart {
                        auth_id,
                        method,
                        mode: "loopback",
                        verification_uri,
                        user_code,
                        instructions,
                        interval_secs,
                        host_code_verifier,
                        redirect_origin,
                        loopback_handle_id: Some(handle_id),
                        loopback_port: Some(target.port),
                        loopback_error: None,
                        local_import: None,
                    });
                }
            }
        }

        Ok(UiAuthStart {
            auth_id,
            method,
            mode: "device_code",
            verification_uri,
            user_code,
            instructions,
            interval_secs,
            host_code_verifier,
            redirect_origin,
            loopback_handle_id: None,
            loopback_port: None,
            loopback_error: None,
            local_import: None,
        })
    }

    async fn finish_auth_response(
        &self,
        plugin: &str,
        provider: &str,
        result: Result<Response, String>,
    ) -> Result<UiAuthFinishResult, String> {
        match result {
            Ok(Response::Added(message)) => {
                self.vendor_auth_cancel_loopback(None);
                let target_plugin = plugin.to_string();
                let target_provider = provider.to_string();
                self.wait_for(|live| {
                    live.vendor_rows()
                        .iter()
                        .any(|v| v.at.plugin == target_plugin && v.at.id == target_provider)
                })
                .await;
                let snap = self.snapshot();
                self.emit_snapshot(&snap);
                Ok(UiAuthFinishResult::Done {
                    message,
                    snapshot: Box::new(snap),
                })
            }
            Ok(Response::ProviderHostGrantRequired {
                plugin,
                provider,
                req,
                host,
            }) => {
                let token = format!(
                    "grant-{}",
                    self.next_undo
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                );
                let mut st = self.lock_state();
                while st.pending_host_grants.len() >= MAX_PENDING_GRANTS {
                    if let Some(oldest) = st.pending_host_grants.keys().next().cloned() {
                        st.pending_host_grants.remove(&oldest);
                    } else {
                        break;
                    }
                }
                st.pending_host_grants.insert(
                    token.clone(),
                    PendingHostGrant {
                        plugin,
                        provider,
                        req,
                        host: host.clone(),
                    },
                );
                Ok(UiAuthFinishResult::HostGrantRequired {
                    grant_token: token,
                    host,
                })
            }
            Ok(_) => {
                let snap = self.snapshot();
                self.emit_snapshot(&snap);
                Ok(UiAuthFinishResult::Done {
                    message: host_t(HostKey::AuthLoginCompleted).into(),
                    snapshot: Box::new(snap),
                })
            }
            Err(e) if is_pending_auth_error(&e) => Ok(UiAuthFinishResult::Pending),
            Err(e) => Err(e),
        }
    }

    pub async fn vendor_auth_finish(
        &self,
        args: VendorAuthFinishArgs,
    ) -> Result<UiAuthFinishResult, String> {
        let formatted = format_finish_input(
            &args.input,
            args.host_code_verifier.as_deref(),
            args.redirect_origin.as_deref(),
        );
        let res = self
            .ask_hub(Request::ProviderFinish {
                plugin: args.plugin.clone(),
                provider: args.provider.clone(),
                req: ProviderFinishRequest {
                    auth_id: args.auth_id,
                    input: formatted,
                    label: args.label.trim().to_string(),
                },
            })
            .await;
        self.finish_auth_response(&args.plugin, &args.provider, res)
            .await
    }

    pub async fn vendor_auth_finish_local_import(
        &self,
        plugin: String,
        provider: String,
        auth_id: String,
        session_id: String,
        source_id: String,
        label: String,
    ) -> Result<UiAuthFinishResult, String> {
        let res = self
            .ask_hub(Request::ProviderFinishLocalImport {
                plugin: plugin.clone(),
                provider: provider.clone(),
                req: ProviderFinishRequest {
                    auth_id,
                    input: String::new(),
                    label: label.trim().to_string(),
                },
                session_id,
                source_id,
            })
            .await;
        self.finish_auth_response(&plugin, &provider, res).await
    }

    pub async fn vendor_auth_grant_and_finish(
        &self,
        grant_token: String,
    ) -> Result<UiAuthFinishResult, String> {
        let grant = self
            .lock_state()
            .pending_host_grants
            .remove(&grant_token)
            .ok_or_else(|| host_t(HostKey::AuthGrantExpired).to_string())?;
        let plugin = grant.plugin.clone();
        let provider = grant.provider.clone();
        let res = self
            .ask_hub(Request::GrantProviderHostAndFinish {
                plugin: grant.plugin,
                provider: grant.provider,
                req: grant.req,
                host: grant.host,
            })
            .await;
        self.finish_auth_response(&plugin, &provider, res).await
    }

    pub async fn vendor_load_settings(&self, plugin: String) -> Result<UiPluginSettings, String> {
        let mut ui = self.lock_state().live.plugin_ui(&plugin).cloned();
        if ui.is_none() {
            self.send_commands(vec![Command::LoadPluginUi(plugin.clone())]);
            let plugin_wait = plugin.clone();
            let _ = tokio::time::timeout(SETTINGS_WAIT_TIMEOUT, async {
                while self.lock_state().live.plugin_ui(&plugin_wait).is_none() {
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
            })
            .await;
            ui = self.lock_state().live.plugin_ui(&plugin).cloned();
        }
        let ui = ui.ok_or_else(|| host_t(HostKey::AuthLoadSettingsFailed).to_string())?;
        let schema = ui.config_schema.clone().unwrap_or_default();
        let module = schema
            .module
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "default".to_string());

        let (reply, rx) = std::sync::mpsc::channel();
        self.send_commands(vec![Command::PluginAction {
            request: Box::new(PluginDrawerRequest::LoadDetail {
                id: plugin.clone(),
                host: PluginHost::Gateway,
                module: module.clone(),
            }),
            reply,
        }]);
        let detail = tauri::async_runtime::spawn_blocking(move || {
            rx.recv_timeout(Duration::from_secs(10))
                .map_err(|_| host_t(HostKey::AuthLoadSettingsTimeout).to_string())?
        })
        .await
        .map_err(|_| host_t(HostKey::AuthLoadSettingsError).to_string())??;

        let PluginDrawerResponse::Detail(detail) = detail else {
            return Err(host_t(HostKey::AuthParseSettingsFailed).into());
        };

        let fields: Vec<UiConfigField> = schema.fields.iter().filter_map(project_field).collect();
        let allowed_keys: std::collections::BTreeSet<&str> =
            fields.iter().map(|f| f.key.as_str()).collect();
        let mut values = BTreeMap::new();
        if let Some(obj) = detail.settings.as_object() {
            for (k, v) in obj {
                if allowed_keys.contains(k.as_str()) {
                    values.insert(k.clone(), abi_to_serde(v));
                }
            }
        }
        let has_test_action = ui
            .actions
            .iter()
            .chain(schema.actions.iter())
            .any(|a| a.id == "test_connection");
        let status_summary = ui.status.and_then(|s| s.summary);
        let (manifest_hosts, allow_private_network) = {
            let st = self.lock_state();
            st.live
                .installed_plugins()
                .iter()
                .find(|p| p.id == plugin)
                .map(|p| manifest_capabilities_of(&p.capabilities))
                .unwrap_or_default()
        };

        Ok(UiPluginSettings {
            plugin,
            module,
            title: schema.title,
            description: schema.description,
            fields,
            values,
            granted_hosts: detail.granted_hosts,
            manifest_hosts,
            allow_private_network,
            has_test_action,
            status_summary,
        })
    }

    pub async fn vendor_save_settings(
        &self,
        plugin: String,
        provider: Option<String>,
        module: String,
        values: BTreeMap<String, Value>,
        granted_hosts: Option<Vec<String>>,
    ) -> Result<UiSnapshot, String> {
        let mut map = AbiMap::new();
        for (k, v) in values {
            if k != "granted_hosts" {
                map.insert(k, serde_to_abi(&v));
            }
        }
        let (reply, rx) = std::sync::mpsc::channel();
        self.send_commands(vec![Command::PluginAction {
            request: Box::new(PluginDrawerRequest::SaveDetail {
                id: plugin.clone(),
                host: PluginHost::Gateway,
                module,
                granted_hosts,
                settings: AbiValue::Object(map),
            }),
            reply,
        }]);
        let saved = tauri::async_runtime::spawn_blocking(move || {
            rx.recv_timeout(Duration::from_secs(12))
                .map_err(|_| host_t(HostKey::AuthSaveSettingsTimeout).to_string())?
        })
        .await
        .map_err(|_| host_t(HostKey::AuthSaveSettingsError).to_string())??;
        let PluginDrawerResponse::Detail(_) = saved else {
            return Err(host_t(HostKey::AuthSaveSettingsUnexpected).into());
        };

        let snap = {
            let mut st = self.lock_state();
            st.live.mark_plugin_configured(&plugin);
            snapshot_locked(&st)
        };
        self.send_commands(vec![Command::RefreshProviderModels {
            plugin_id: Some(plugin.clone()),
            provider_id: provider,
            sync_routes: true,
        }]);
        self.emit_snapshot(&snap);
        Ok(snap)
    }

    pub async fn vendor_test_connection(
        &self,
        plugin: String,
    ) -> Result<UiTestConnectionResult, String> {
        let resp = self
            .ask_hub(Request::PluginUiAction {
                plugin_id: plugin,
                module: "default".into(),
                call: zenpie_x::json::json!({ "action": "test_connection" }),
            })
            .await?;
        let Response::PluginUiAction(val) = resp else {
            return Err(host_t(HostKey::AuthTestConnUnexpected).into());
        };
        let ok = val.get("ok").and_then(AbiValue::as_bool).unwrap_or(true);
        let message = val
            .get("message")
            .and_then(AbiValue::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                if ok {
                    host_t(HostKey::AuthTestConnOk).into()
                } else {
                    host_t(HostKey::AuthTestConnFailed).into()
                }
            });
        Ok(UiTestConnectionResult { ok, message })
    }

    pub async fn mcp_oauth_start(
        &self,
        server_id: String,
        grant_plugin_id: Option<String>,
        grant_hosts: Option<Vec<String>>,
    ) -> Result<UiMcpOAuthStart, String> {
        self.vendor_auth_cancel_loopback(None);
        let is_local_workspace = self.lock_state().live.workspace_active.is_local();
        let callback_port = self
            .lock_state()
            .live
            .mcp_oauth_callback_port(&server_id)
            .unwrap_or(0);

        let (redirect_uri, loopback_handle_id, loopback_port, loopback_error) =
            if is_local_workspace {
                let req = OAuthLoopbackStartRequest {
                    use_localhost: false,
                    port: callback_port,
                    path: "/oauth/callback".into(),
                    paths: vec!["/oauth/callback".into(), "/callback".into()],
                };
                let (reply, rx) = std::sync::mpsc::channel();
                self.send_commands(vec![Command::StartOAuthLoopback {
                    request: req,
                    reply,
                }]);
                let (first, rx) = tauri::async_runtime::spawn_blocking(move || {
                    let first = rx.recv_timeout(LOOPBACK_START_TIMEOUT).ok();
                    (first, rx)
                })
                .await
                .map_err(|_| host_t(HostKey::AuthLoopbackStartFailed).to_string())?;
                let handle_id = format!(
                    "lb-{}",
                    self.next_undo
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                );
                match first {
                    Some(OAuthLoopbackEvent::Started(started)) => {
                        let uri = started.redirect_uri;
                        let port = started.bound_port;
                        let mut st = self.lock_state();
                        st.oauth_loopback = Some(ActiveLoopback {
                            handle_id: handle_id.clone(),
                            session_id: Some(started.session_id),
                            rx,
                        });
                        (uri, Some(handle_id), Some(port), None)
                    }
                    Some(OAuthLoopbackEvent::Error(err)) => (
                        format!(
                            "http://127.0.0.1:{}/oauth/callback",
                            if callback_port == 0 {
                                1456
                            } else {
                                callback_port
                            }
                        ),
                        None,
                        None,
                        Some(host_f(
                            HostKey::AuthMcpLoopbackFailed,
                            &[("detail", &err)],
                        )),
                    ),
                    _ => (
                        format!(
                            "http://127.0.0.1:{}/oauth/callback",
                            if callback_port == 0 {
                                1456
                            } else {
                                callback_port
                            }
                        ),
                        None,
                        None,
                        Some(host_t(HostKey::AuthMcpLoopbackTimeout).into()),
                    ),
                }
            } else {
                (
                    format!(
                        "http://127.0.0.1:{}/oauth/callback",
                        if callback_port == 0 {
                            1456
                        } else {
                            callback_port
                        }
                    ),
                    None,
                    None,
                    Some(host_t(HostKey::AuthMcpRemoteNoLoopback).into()),
                )
            };

        let auth_req = McpOAuthAuthorizeRequest {
            redirect_uri,
            client_id: None,
            scopes: None,
        };
        let hub_req = match (grant_plugin_id, grant_hosts) {
            (Some(plugin_id), Some(hosts)) if !hosts.is_empty() => {
                Request::GrantMcpOAuthHostsAndAuthorize {
                    plugin_id,
                    server_id,
                    hosts,
                    req: auth_req,
                }
            }
            _ => Request::McpOAuthAuthorize {
                server_id,
                req: auth_req,
            },
        };
        let resp = match self.ask_hub(hub_req).await {
            Ok(r) => r,
            Err(e) => {
                self.vendor_auth_cancel_loopback(loopback_handle_id);
                return Err(e);
            }
        };
        let Response::McpOAuthAuthorized(res) = resp else {
            self.vendor_auth_cancel_loopback(loopback_handle_id);
            return Err(host_t(HostKey::AuthMcpAuthUnexpected).into());
        };
        if !res.hosts.is_empty() && res.verification_uri.is_none() {
            self.vendor_auth_cancel_loopback(loopback_handle_id);
            return Ok(UiMcpOAuthStart::HostGrantRequired {
                plugin_id: res.plugin_id,
                hosts: res.hosts,
                message: res.message,
            });
        }
        let Some(auth_id) = res.auth_id.filter(|s| !s.is_empty()) else {
            self.vendor_auth_cancel_loopback(loopback_handle_id);
            return Err(res
                .message
                .unwrap_or_else(|| host_t(HostKey::AuthMcpMissingAuthId).into()));
        };
        let Some(verification_uri) = res.verification_uri.filter(|s| !s.is_empty()) else {
            self.vendor_auth_cancel_loopback(loopback_handle_id);
            return Err(res
                .message
                .unwrap_or_else(|| host_t(HostKey::AuthMcpMissingAuthUrl).into()));
        };
        Ok(UiMcpOAuthStart::Ready {
            auth_id,
            verification_uri,
            loopback_handle_id,
            loopback_port,
            loopback_error,
        })
    }

    pub async fn mcp_oauth_finish(
        &self,
        server_id: String,
        auth_id: String,
        callback_url: String,
        grant_plugin_id: Option<String>,
        grant_hosts: Option<Vec<String>>,
    ) -> Result<UiMcpOAuthFinish, String> {
        let req = McpOAuthFinishRequest {
            auth_id,
            callback_url: callback_url.trim().to_string(),
        };
        let hub_req = match (grant_plugin_id, grant_hosts) {
            (Some(plugin_id), Some(hosts)) if !hosts.is_empty() => {
                Request::GrantMcpOAuthHostsAndFinish {
                    plugin_id,
                    server_id,
                    hosts,
                    req,
                }
            }
            _ => Request::McpOAuthFinish { server_id, req },
        };
        let resp = self.ask_hub(hub_req).await?;
        let Response::McpOAuthFinished(res) = resp else {
            return Err(host_t(HostKey::AuthMcpFinishUnexpected).into());
        };
        if !res.hosts.is_empty() && res.server.is_none() {
            return Ok(UiMcpOAuthFinish::HostGrantRequired {
                plugin_id: res.plugin_id,
                hosts: res.hosts,
                message: res.message,
            });
        }
        self.vendor_auth_cancel_loopback(None);
        let snap = self.snapshot();
        self.emit_snapshot(&snap);
        Ok(UiMcpOAuthFinish::Done {
            message: res
                .message
                .unwrap_or_else(|| host_t(HostKey::AuthMcpLoginCompleted).into()),
            snapshot: Box::new(snap),
        })
    }

    pub async fn mcp_oauth_logout(&self, server_id: String) -> Result<UiSnapshot, String> {
        let _ = self.ask_hub(Request::McpOAuthLogout { server_id }).await?;
        let snap = self.snapshot();
        self.emit_snapshot(&snap);
        Ok(snap)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        format_finish_input, is_pending_auth_error, manifest_capabilities_of, project_field,
    };
    use serde_json::json;
    use zenpie_api::{FieldKind, FieldSpec};

    #[test]
    fn manifest_capabilities_extracts_hosts_and_private_network_flag() {
        let (hosts, priv_net) = manifest_capabilities_of(&zenpie_x::json::json!({
            "http_allow_hosts": ["Ollama.com", " api.example.com ", ""],
            "allow_private_network": true
        }));
        assert_eq!(hosts, vec!["ollama.com", "api.example.com"]);
        assert!(priv_net);

        let (empty_hosts, no_priv) = manifest_capabilities_of(&zenpie_x::json::json!({}));
        assert!(empty_hosts.is_empty());
        assert!(!no_priv);
    }

    #[test]
    fn format_finish_input_wraps_pkce_payload_only_when_verifier_present() {
        assert_eq!(
            format_finish_input("  raw-code  ", None, Some("http://localhost:1455")),
            "raw-code"
        );
        let wrapped = format_finish_input(
            "http://localhost:1455/auth/callback?code=abc",
            Some("verifier-123"),
            Some("http://localhost:1455"),
        );
        let parsed: serde_json::Value = serde_json::from_str(&wrapped).expect("valid json");
        assert_eq!(
            parsed,
            json!({
                "callback_url": "http://localhost:1455/auth/callback?code=abc",
                "code_verifier": "verifier-123",
                "redirect_origin": "http://localhost:1455",
            })
        );
    }

    #[test]
    fn pending_auth_error_detects_device_code_wait_states() {
        assert!(is_pending_auth_error("authorization_pending"));
        assert!(is_pending_auth_error("refused: slow_down"));
        assert!(is_pending_auth_error("用户尚未完成授权"));
        assert!(!is_pending_auth_error("expired_token"));
        assert!(!is_pending_auth_error("access_denied"));
    }

    #[test]
    fn project_field_skips_secret_and_unknown_kinds() {
        let secret = FieldSpec {
            key: "api_key".into(),
            kind: FieldKind::Secret {
                pool: "azure".into(),
            },
            ..Default::default()
        };
        assert!(project_field(&secret).is_none());

        let endpoint = FieldSpec {
            key: "endpoint".into(),
            label: "Azure 资源地址".into(),
            kind: FieldKind::Text,
            required: true,
            ..Default::default()
        };
        let ui = project_field(&endpoint).expect("text field projected");
        assert_eq!(ui.key, "endpoint");
        assert_eq!(ui.kind, "text");
        assert!(ui.required);
    }
}
