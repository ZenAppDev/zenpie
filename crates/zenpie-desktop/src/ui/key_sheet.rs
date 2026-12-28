pub mod mcp_oauth_fields;
pub mod mcp_sheets;
pub mod pool_modal;

use crate::ui::components::{ContainerDynExt, c, c_alpha, label, weight};
use cpui::Ui;
pub use desktop_model::format::format_context_tokens;
use desktop_model::hub::{Request, Response};
use desktop_model::session::{HubStream, SessionClient};
use desktop_model::tokens::{Palette, size, type_scale};
pub use desktop_model::viewmodels::models_catalog::{
    effective_extra_pools, primary_pools_for_plugin, resolve_extra_pools,
};
pub use mcp_sheets::KeySheetHost;
pub use pool_modal::PoolKeyModalState;
use std::collections::BTreeSet;
use std::fmt::Display;
use zenpie_api::{KeyPoolSpec, UpdateProviderModelsSelectionRequest};

pub use desktop_model::util::open_external_url;

pub struct PendingHubCall {
    stream: Option<HubStream>,
    immediate_error: Option<String>,
}

impl std::fmt::Debug for PendingHubCall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingHubCall").finish_non_exhaustive()
    }
}

impl PendingHubCall {
    pub fn start(tx: &SessionClient, request: Request) -> Self {
        match tx.hub(request) {
            Ok(stream) => Self {
                stream: Some(stream),
                immediate_error: None,
            },
            Err(err) => Self {
                stream: None,
                immediate_error: Some(err),
            },
        }
    }

    pub fn poll(&mut self, _ui: &mut Ui<'_>) -> Option<Result<Response, String>> {
        if let Some(err) = self.immediate_error.take() {
            return Some(Err(err));
        }
        let stream = self.stream.as_ref()?;
        let (events, closed) = stream.drain();
        for (done, res) in events {
            if done {
                self.stream = None;
                return Some(res);
            }
        }
        if closed {
            self.stream = None;
            return Some(Err("本地服务连接已断开".into()));
        }
        None
    }
}

#[inline(never)]
fn field_label_dyn(ui: &mut Ui<'_>, p: &Palette, title: &dyn Display, hint: Option<&str>) {
    ui.row()
        .w_fill()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(8.0)
        .show(|ui| {
            label(ui, type_scale::SUB, p.text_primary, title).font_weight(weight(500));
            if let Some(h) = hint {
                label(ui, type_scale::CAPTION, p.text_secondary, h);
            }
        });
}

pub fn field_label(ui: &mut Ui<'_>, p: &Palette, title: impl Display, hint: Option<&str>) {
    field_label_dyn(ui, p, &title, hint);
}

#[inline(never)]
fn tinted_box_dyn(ui: &mut Ui<'_>, bg: u32, fg: u32, border: Option<u32>, msg: &dyn Display) {
    ui.row()
        .w_fill()
        .px(12.0)
        .py(9.0)
        .rounded(size::CARD_RADIUS)
        .bg(c(bg))
        .when(border.is_some(), |r| {
            r.border(1.0, c_alpha(border.unwrap_or(fg), 0.25))
        })
        .show(|ui| {
            label(ui, type_scale::SUB, fg, msg).w_fill();
        });
}

pub fn sheet_error_box(ui: &mut Ui<'_>, p: &Palette, err: &str) {
    tinted_box_dyn(ui, p.error_soft, p.error, Some(p.error), &err);
}

pub fn sheet_ok_box(ui: &mut Ui<'_>, p: &Palette, msg: &str) {
    tinted_box_dyn(ui, p.ok_soft, p.ok, Some(p.ok), &msg);
}

pub fn sheet_info_bar(ui: &mut Ui<'_>, p: &Palette, msg: impl Display) {
    tinted_box_dyn(ui, p.surface_container_high, p.text_secondary, None, &msg);
}

pub fn labeled_input(
    ui: &mut Ui<'_>,
    p: &Palette,
    title: &str,
    hint: Option<&str>,
    val: &mut String,
    placeholder: &str,
) {
    field_label(ui, p, title, hint);
    ui.text_input(val).placeholder(placeholder).w_fill();
}

pub fn sheet_cancel_save(ui: &mut Ui<'_>, busy: bool, save_label: &str) -> (bool, bool) {
    sheet_cancel_save_ex(ui, busy, busy, busy, save_label)
}

#[inline(never)]
pub fn sheet_cancel_save_ex(
    ui: &mut Ui<'_>,
    cancel_disabled: bool,
    save_disabled: bool,
    save_loading: bool,
    save_label: &str,
) -> (bool, bool) {
    let (mut cancel, mut save) = (false, false);
    ui.row().items_center().gap(8.0).show(|ui| {
        cancel = ui
            .button("取消")
            .ghost()
            .disabled(cancel_disabled)
            .clicked();
        save = ui
            .button(save_label)
            .primary()
            .disabled(save_disabled)
            .loading(save_loading)
            .clicked();
    });
    (cancel, save)
}

pub fn format_extra_pool_subtitle(spec: &KeyPoolSpec) -> Option<String> {
    let mut parts = Vec::new();
    if spec.optional {
        parts.push("选填");
    }
    if let Some(p) = spec.purpose.as_deref() {
        let label = match p.trim().to_ascii_lowercase().as_str() {
            "quota" => Some("用量/额度查询"),
            "billing" => Some("账单与余额"),
            "admin" | "management" => Some("管理接口"),
            _ => None,
        };
        if let Some(l) = label {
            parts.push(l);
        }
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

pub fn format_protocol_name(proto: &str) -> &'static str {
    match desktop_model::agent_sync::normalize_protocol(proto).as_str() {
        "openai_chat" => "OpenAI Chat",
        "openai_responses" => "OpenAI Responses",
        "anthropic" => "Anthropic Messages",
        "gemini" => "Google Gemini",
        "embeddings" => "Embeddings",
        "rerank" => "Rerank",
        "systemone" => "SystemOne",
        _ => "兼容接口",
    }
}

pub fn format_protocols_line(protocols: &[String]) -> String {
    let mut names = Vec::new();
    for proto in protocols {
        let lbl = format_protocol_name(proto);
        if !names.contains(&lbl) {
            names.push(lbl);
        }
    }
    if names.is_empty() {
        "OpenAI Chat".into()
    } else {
        names.join(" · ")
    }
}

pub fn compute_model_selection_request(
    plugin_id: &str,
    provider_id: &str,
    prefer_allowlist: bool,
    all_model_ids: &[String],
    enabled_set: &BTreeSet<String>,
) -> UpdateProviderModelsSelectionRequest {
    let (enabled, disabled): (Vec<String>, Vec<String>) = all_model_ids
        .iter()
        .cloned()
        .partition(|id| enabled_set.contains(id));
    let total = all_model_ids.len();
    let use_allowlist = (prefer_allowlist || (total >= 6 && enabled.len() * 2 < total))
        && (prefer_allowlist || !disabled.is_empty());
    UpdateProviderModelsSelectionRequest {
        plugin_id: plugin_id.into(),
        provider_id: provider_id.into(),
        mode: if use_allowlist { "allowlist" } else { "all" }.into(),
        enabled: if use_allowlist { enabled } else { Vec::new() },
        disabled: if use_allowlist { Vec::new() } else { disabled },
    }
}

pub fn secret_placeholder_for_prefixes(prefixes: &[String], is_edit: bool) -> String {
    if is_edit {
        return "留空保留当前密钥，填入新值将立即替换并恢复可用状态".into();
    }
    if prefixes.is_empty() {
        return "粘贴 API 密钥（本地加密保存）".into();
    }
    let sample = prefixes
        .iter()
        .take(2)
        .cloned()
        .collect::<Vec<_>>()
        .join(" / ");
    format!("粘贴密钥（前缀如 {sample}…，本地加密保存）")
}
