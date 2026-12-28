use super::field_label;
use crate::ui::components::{ContainerDynExt, c};
use crate::ui::plugins::decl_action_form::DeclActionFormState;
use cpui::Ui;
use desktop_model::hub::PreparedMcpSecret;
use desktop_model::tokens::{Palette, size};
use std::fmt;
use zenpie_api::McpServerInfo;
use zenpie_api::json::{Map, Value, json};
use zenpie_decl::FieldSpec;

pub struct SecretRowDraft {
    pub uid: u64,
    pub name: String,
    pub secret: String,
    pub bearer: bool,
    pub existing_pool: Option<String>,
    pub existing_mask: Option<String>,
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
pub struct OAuthClientSecretDraft {
    pub secret: String,
    pub clear: bool,
}

impl fmt::Debug for OAuthClientSecretDraft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthClientSecretDraft")
            .field("secret", &"<redacted>")
            .field("clear", &self.clear)
            .finish()
    }
}

pub fn next_default_env_name(rows: &[SecretRowDraft]) -> String {
    let exists = |cand: &str| {
        rows.iter()
            .any(|r| r.name.trim().eq_ignore_ascii_case(cand))
    };
    if !exists("API_KEY") {
        return "API_KEY".into();
    }
    (2..)
        .map(|n| format!("API_KEY_{n}"))
        .find(|cand| !exists(cand))
        .expect("unbounded env name")
}

pub fn initial_oauth_fields(server: &McpServerInfo) -> (&'static str, String, String, String) {
    let oauth = server.oauth.as_ref();
    let mode = if oauth.is_some_and(|o| o.enabled) {
        "oauth"
    } else if !server.auth_headers.is_empty() {
        "headers"
    } else {
        "none"
    };
    (
        mode,
        oauth.and_then(|o| o.client_id.clone()).unwrap_or_default(),
        oauth
            .and_then(|o| o.callback_port)
            .map(|p| p.to_string())
            .unwrap_or_default(),
        oauth
            .and_then(|o| o.custom_scopes.clone())
            .unwrap_or_default(),
    )
}

pub fn seed_oauth_edit_initial(server: &McpServerInfo, initial: &mut Map<String, Value>) {
    let (auth_mode, client_id, callback_port, scopes) = initial_oauth_fields(server);
    for (k, v) in [
        ("auth_mode", auth_mode.to_string()),
        ("oauth_client_id", client_id),
        ("oauth_callback_port", callback_port),
        ("oauth_scopes", scopes),
    ] {
        initial.insert(k.into(), json!(v));
    }
}

pub fn seed_oauth_edit_form(server: &McpServerInfo, form: &mut DeclActionFormState) {
    let (auth_mode, client_id, callback_port, scopes) = initial_oauth_fields(server);
    form.select
        .entry("auth_mode".into())
        .or_insert_with(|| auth_mode.to_string());
    for (k, v) in [
        ("oauth_client_id", client_id),
        ("oauth_callback_port", callback_port),
        ("oauth_scopes", scopes),
    ] {
        form.text.entry(k.into()).or_insert(v);
    }
}

pub fn build_mcp_edit_payload(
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
            return Ok((values, Vec::new()));
        }
        let mut secrets = Vec::new();
        let trimmed = oauth_secret.secret.trim();
        let has_existing = server.oauth.as_ref().is_some_and(|o| o.has_client_secret);
        if !trimmed.is_empty() || has_existing {
            secrets.push(PreparedMcpSecret {
                kind: "oauth_client_secret".into(),
                name: "oauth_client_secret".into(),
                bearer: false,
                secret: (!trimmed.is_empty()).then(|| trimmed.to_string()),
                existing_pool: has_existing.then(|| "existing".into()),
                has_existing_secret: has_existing,
            });
        }
        return Ok((values, secrets));
    }
    if !is_stdio && auth_mode == "none" {
        return Ok((values, Vec::new()));
    }
    let (kind, noun) = if is_stdio {
        ("env", "环境变量")
    } else {
        ("header", "请求头")
    };
    let mut secrets = Vec::with_capacity(secret_rows.len());
    for row in secret_rows {
        let name = row.name.trim().to_string();
        if name.is_empty() {
            return Err(format!("存在空白{noun}名称，请填写或移除该行"));
        }
        let secret_opt = if is_stdio {
            (!row.secret.is_empty()).then(|| row.secret.clone())
        } else {
            let t = row.secret.trim();
            (!t.is_empty()).then(|| t.to_string())
        };
        let has_existing_secret = row.existing_pool.is_some() && row.existing_mask.is_some();
        if secret_opt.is_none() && !has_existing_secret {
            return Err(format!("{noun}「{name}」必须填写值或移除该行"));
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

pub fn render_oauth_secret_input_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    (title, hint): (&str, Option<&str>),
    secret: &mut String,
    placeholder: &str,
    disabled: bool,
    clear: Option<&mut bool>,
) {
    ui.column()
        .w_fill()
        .p(12.0)
        .gap(8.0)
        .rounded(size::CARD_RADIUS)
        .bg(c(p.surface_container_high))
        .show(|ui| {
            field_label(ui, p, title, hint);
            ui.text_input(secret)
                .password()
                .revealable()
                .disabled(disabled)
                .placeholder(placeholder)
                .w_fill();
            if let Some(clear_flag) = clear {
                ui.checkbox(clear_flag, "清除已保存的 Client Secret");
            }
        });
}

pub fn render_oauth_client_secret_section(
    ui: &mut Ui<'_>,
    p: &Palette,
    has_existing_cs: bool,
    draft: &mut OAuthClientSecretDraft,
    busy: bool,
) {
    let (hint, ph) = if has_existing_cs {
        (
            "已加密保存；留空保持不变，填入新值将替换原密钥",
            "留空保留已保存的 Client Secret",
        )
    } else {
        (
            "动态注册可留空；仅固定 OAuth App 需要填写（本地加密存储）",
            "可选 Client Secret（本地加密存储）",
        )
    };
    render_oauth_secret_input_card(
        ui,
        p,
        ("自定义 OAuth App Client Secret（选填）", Some(hint)),
        &mut draft.secret,
        ph,
        busy || draft.clear,
        has_existing_cs.then_some(&mut draft.clear),
    );
}
