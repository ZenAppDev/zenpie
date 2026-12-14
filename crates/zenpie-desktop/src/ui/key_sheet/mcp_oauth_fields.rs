//! OAuth 2.1 form-seeding, masked client-secret editor, and prepare-payload helpers
//! for the MCP server edit drawer (`mcp_sheets.rs`).

use std::fmt;

use cpui::Ui;
use serde_json::{Map, Value, json};
use zenpie_api::McpServerInfo;
use zenpie_decl::FieldSpec;

use super::field_label;
use crate::hub::PreparedMcpSecret;
use crate::tokens::{Palette, size};
use crate::ui::components::c;
use crate::ui::plugins::decl_action_form::DeclActionFormState;

pub(super) struct SecretRowDraft {
    pub(super) name: String,
    pub(super) secret: String,
    pub(super) bearer: bool,
    pub(super) existing_pool: Option<String>,
    pub(super) existing_mask: Option<String>,
}

impl fmt::Debug for SecretRowDraft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretRowDraft")
            .field("name", &self.name)
            .field("secret", &"<redacted>")
            .field("bearer", &self.bearer)
            .field("existing_pool", &self.existing_pool)
            .field("existing_mask", &self.existing_mask)
            .finish()
    }
}

#[derive(Default)]
pub(super) struct OAuthClientSecretDraft {
    pub(super) secret: String,
    pub(super) clear: bool,
}

impl fmt::Debug for OAuthClientSecretDraft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthClientSecretDraft")
            .field("secret", &"<redacted>")
            .field("clear", &self.clear)
            .finish()
    }
}

pub(super) fn next_default_env_name(rows: &[SecretRowDraft]) -> String {
    let base = "API_KEY";
    if !rows
        .iter()
        .any(|r| r.name.trim().eq_ignore_ascii_case(base))
    {
        return base.to_string();
    }
    for n in 2.. {
        let cand = format!("{base}_{n}");
        if !rows
            .iter()
            .any(|r| r.name.trim().eq_ignore_ascii_case(&cand))
        {
            return cand;
        }
    }
    unreachable!("unbounded counter always finds a unique env name")
}

fn initial_oauth_fields(server: &McpServerInfo) -> (&'static str, String, String, String) {
    let default_auth_mode = if server.oauth.as_ref().is_some_and(|o| o.enabled) {
        "oauth"
    } else if !server.auth_headers.is_empty() {
        "headers"
    } else {
        "none"
    };
    let oauth_client_id = server
        .oauth
        .as_ref()
        .and_then(|o| o.client_id.clone())
        .unwrap_or_default();
    let oauth_callback_port = server
        .oauth
        .as_ref()
        .and_then(|o| o.callback_port)
        .map(|p| p.to_string())
        .unwrap_or_default();
    let oauth_scopes = server
        .oauth
        .as_ref()
        .and_then(|o| o.custom_scopes.clone())
        .unwrap_or_default();
    (
        default_auth_mode,
        oauth_client_id,
        oauth_callback_port,
        oauth_scopes,
    )
}

pub(super) fn seed_oauth_edit_initial(server: &McpServerInfo, initial: &mut Map<String, Value>) {
    let (auth_mode, client_id, callback_port, scopes) = initial_oauth_fields(server);
    initial.insert("auth_mode".into(), json!(auth_mode));
    initial.insert("oauth_client_id".into(), json!(client_id));
    initial.insert("oauth_callback_port".into(), json!(callback_port));
    initial.insert("oauth_scopes".into(), json!(scopes));
}

pub(super) fn seed_oauth_edit_form(server: &McpServerInfo, form: &mut DeclActionFormState) {
    let (auth_mode, client_id, callback_port, scopes) = initial_oauth_fields(server);
    form.select
        .entry("auth_mode".into())
        .or_insert_with(|| auth_mode.to_string());
    form.text
        .entry("oauth_client_id".into())
        .or_insert(client_id);
    form.text
        .entry("oauth_callback_port".into())
        .or_insert(callback_port);
    form.text.entry("oauth_scopes".into()).or_insert(scopes);
}

pub(super) fn build_mcp_edit_payload(
    server: &McpServerInfo,
    form: &DeclActionFormState,
    secret_rows: &[SecretRowDraft],
    oauth_secret: &OAuthClientSecretDraft,
    inputs: &[FieldSpec],
) -> Result<(Map<String, Value>, Vec<PreparedMcpSecret>), String> {
    let mut values = form.build_values(inputs)?;
    let is_stdio = server.command.is_some();
    let auth_mode =
        values
            .get("auth_mode")
            .and_then(Value::as_str)
            .unwrap_or(if secret_rows.is_empty() {
                "none"
            } else {
                "headers"
            });
    if !is_stdio && auth_mode == "oauth" {
        if oauth_secret.clear {
            values.insert("clear_oauth_client_secret".into(), json!(true));
        }
        let mut secrets = Vec::new();
        let trimmed_cs = oauth_secret.secret.trim();
        let has_existing = server.oauth.as_ref().is_some_and(|o| o.has_client_secret);
        if !trimmed_cs.is_empty() || (has_existing && !oauth_secret.clear) {
            secrets.push(PreparedMcpSecret {
                kind: "oauth_client_secret".into(),
                name: "oauth_client_secret".into(),
                bearer: false,
                secret: (!trimmed_cs.is_empty()).then(|| trimmed_cs.to_string()),
                existing_pool: has_existing.then(|| "existing".into()),
                has_existing_secret: has_existing,
            });
        }
        return Ok((values, secrets));
    }
    if !is_stdio && auth_mode == "none" {
        return Ok((values, Vec::new()));
    }
    let kind = if is_stdio { "env" } else { "header" };
    let mut secrets = Vec::with_capacity(secret_rows.len());
    for row in secret_rows {
        let name = row.name.trim().to_string();
        if name.is_empty() {
            return Err(if is_stdio {
                "存在空白环境变量名，请填写或移除该行".into()
            } else {
                "存在空白请求头名称，请填写或移除该行".into()
            });
        }
        let secret_opt = if is_stdio {
            (!row.secret.is_empty()).then(|| row.secret.clone())
        } else {
            let trimmed = row.secret.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        };
        let has_existing_secret = row.existing_pool.is_some() && row.existing_mask.is_some();
        if secret_opt.is_none() && !has_existing_secret {
            return Err(if is_stdio {
                format!("环境变量「{name}」必须填写值或移除该行")
            } else {
                format!("请求头「{name}」必须填写密钥或移除该行")
            });
        }
        secrets.push(PreparedMcpSecret {
            kind: kind.to_string(),
            name,
            bearer: row.bearer,
            secret: secret_opt,
            existing_pool: row.existing_pool.clone(),
            has_existing_secret,
        });
    }
    Ok((values, secrets))
}

pub(super) fn render_oauth_client_secret_section(
    ui: &mut Ui<'_>,
    p: &Palette,
    has_existing_cs: bool,
    draft: &mut OAuthClientSecretDraft,
    busy: bool,
) {
    ui.column()
        .w_fill()
        .p(12.0)
        .gap(8.0)
        .rounded(size::CARD_RADIUS)
        .bg(c(p.surface_container_high))
        .children(|ui| {
            field_label(
                ui,
                p,
                "自定义 OAuth App Client Secret（选填）",
                Some(if has_existing_cs {
                    "已加密保存；留空保持不变，填入新值将替换原密钥"
                } else {
                    "动态注册可留空；仅固定 OAuth App 需要填写（本地加密存储）"
                }),
            );
            ui.text_input(&mut draft.secret)
                .password()
                .revealable()
                .disabled(busy || draft.clear)
                .placeholder(if has_existing_cs {
                    "留空保留已保存的 Client Secret"
                } else {
                    "可选 Client Secret（本地加密存储）"
                })
                .w_fill();
            if has_existing_cs {
                ui.checkbox(&mut draft.clear, "清除已保存的 Client Secret");
            }
        });
}
