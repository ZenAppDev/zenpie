//! Shared single-key add/edit modal sheet called by MCP / WebSearch / Plugins / Usage pages.

use std::collections::BTreeSet;
use std::rc::Rc;

use gpui_kit::base::Disableable;
use gpui_kit::component::WindowExt;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::*;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    AddPoolKeyRequest, PoolKeyStatus, UpdatePoolKeyRequest, UpdateProviderModelsSelectionRequest,
};

use super::{
    field_label, next_sheet_anim_id, send_hub_request, sheet_error_box, sheet_info_bar,
    sheet_ok_box,
};
use crate::hub::{Request, Response};
use crate::session::Command;
use crate::ui::ShellView;
use crate::ui::motion::animate_sheet_enter;

enum KeySheetMode {
    Add {
        plugin: String,
        pool: String,
    },
    Edit {
        plugin: String,
        pool: String,
        key: PoolKeyStatus,
    },
}

struct SingleKeySheetView {
    tx: UnboundedSender<Command>,
    mode: KeySheetMode,
    label_input: Entity<InputState>,
    secret_input: Entity<InputState>,
    weight_input: Entity<InputState>,
    priority_input: Entity<InputState>,
    busy: bool,
    error: Option<String>,
    done: Option<String>,
    sheet_anim_id: SharedString,
    _task: Option<Task<()>>,
}

/// Open single-key add sheet (shared by MCP / WebSearch / Plugins / Usage).
pub(in crate::ui) fn open_add_key_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    plugin: String,
    pool: String,
    title: impl Into<String>,
) {
    let title = title.into();
    let label_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("例如：主力密钥 / 团队账号")
            .default_value("default")
    });
    let secret_input = cx.new(|cx| {
        InputState::new(window, cx)
            .masked(true)
            .placeholder("粘贴 API 密钥或访问令牌（本地加密保存）")
    });
    let weight_input = cx.new(|cx| InputState::new(window, cx).default_value("1"));
    let priority_input = cx.new(|cx| InputState::new(window, cx).default_value("0"));
    let focus_target = secret_input.clone();
    let sheet_anim_id = next_sheet_anim_id("add-key-sheet");

    let view = cx.new(|_| SingleKeySheetView {
        tx,
        mode: KeySheetMode::Add { plugin, pool },
        label_input,
        secret_input,
        weight_input,
        priority_input,
        busy: false,
        error: None,
        done: None,
        sheet_anim_id,
        _task: None,
    });
    let first = Rc::new(std::cell::Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(480.))
            .overlay_closable(false)
            .title(title.clone())
            .child(view.clone())
    });
}

/// Open single-key edit/replace sheet (shared by MCP / WebSearch / Plugins).
pub(in crate::ui) fn open_edit_key_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    plugin: String,
    pool: String,
    key: PoolKeyStatus,
) {
    let title = format!("修改密钥 · {pool}");
    let label_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("备注名称")
            .default_value(key.label.clone())
    });
    let secret_input = cx.new(|cx| {
        InputState::new(window, cx)
            .masked(true)
            .placeholder("留空保留原密钥，填入新值将立即替换并恢复可用状态")
    });
    let weight_input =
        cx.new(|cx| InputState::new(window, cx).default_value(key.weight.to_string()));
    let priority_input =
        cx.new(|cx| InputState::new(window, cx).default_value(key.priority.to_string()));
    let focus_target = secret_input.clone();
    let sheet_anim_id = next_sheet_anim_id("edit-key-sheet");

    let view = cx.new(|_| SingleKeySheetView {
        tx,
        mode: KeySheetMode::Edit { plugin, pool, key },
        label_input,
        secret_input,
        weight_input,
        priority_input,
        busy: false,
        error: None,
        done: None,
        sheet_anim_id,
        _task: None,
    });
    let first = Rc::new(std::cell::Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(480.))
            .overlay_closable(false)
            .title(title.clone())
            .child(view.clone())
    });
}

impl SingleKeySheetView {
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let label = self.label_input.read(cx).value().trim().to_string();
        let secret = self.secret_input.read(cx).value().trim().to_string();
        let weight = self
            .weight_input
            .read(cx)
            .value()
            .trim()
            .parse::<u32>()
            .unwrap_or(1)
            .max(1);
        let priority = self
            .priority_input
            .read(cx)
            .value()
            .trim()
            .parse::<u32>()
            .unwrap_or(0);

        let request = match &self.mode {
            KeySheetMode::Add { plugin, pool } => {
                if secret.is_empty() {
                    self.error = Some("请填写 API 密钥或访问令牌".into());
                    cx.notify();
                    return;
                }
                Request::AddPoolKey {
                    plugin: plugin.clone(),
                    pool: pool.clone(),
                    req: AddPoolKeyRequest {
                        label: if label.is_empty() {
                            "default".into()
                        } else {
                            label
                        },
                        secret,
                        weight,
                        priority,
                    },
                }
            }
            KeySheetMode::Edit { plugin, pool, key } => Request::UpdatePoolKey {
                plugin: plugin.clone(),
                pool: pool.clone(),
                key_id: key.id,
                req: UpdatePoolKeyRequest {
                    label: Some(if label.is_empty() {
                        key.label.clone()
                    } else {
                        label
                    }),
                    secret: (!secret.is_empty()).then_some(secret),
                    weight: Some(weight),
                    priority: Some(priority),
                },
            },
        };

        self.busy = true;
        self.error = None;
        self._task = Some(send_hub_request(
            self.tx.clone(),
            request,
            window,
            cx,
            |view, res, window, cx| {
                view.busy = false;
                match res {
                    Ok(Response::Added(msg)) => {
                        view.done = Some(msg);
                        window.close_sheet(cx);
                    }
                    Ok(_) => window.close_sheet(cx),
                    Err(e) => view.error = Some(e),
                }
            },
        ));
        cx.notify();
    }
}

impl Render for SingleKeySheetView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = div().flex().flex_col().gap_3().pb_4();
        if let Some(err) = &self.error {
            body = body.child(sheet_error_box(err, cx));
        }
        if let Some(ok) = &self.done {
            body = body.child(sheet_ok_box(ok, cx));
        }
        match &self.mode {
            KeySheetMode::Add { plugin, pool } => {
                body = body.child(sheet_info_bar(format!("密钥标识：{plugin} · {pool}"), cx));
            }
            KeySheetMode::Edit { plugin, pool, key } => {
                body = body.child(sheet_info_bar(
                    format!("当前已保存密钥 {}（{} · {}）", key.masked, plugin, pool),
                    cx,
                ));
            }
        }
        let secret_label = match &self.mode {
            KeySheetMode::Edit { .. } => "新密钥（留空保留原密钥）",
            KeySheetMode::Add { .. } => "API 密钥 / 访问令牌",
        };
        body = body
            .child(field_label("备注名称", Some("便于区分多把密钥"), cx))
            .child(Input::new(&self.label_input))
            .child(field_label(
                secret_label,
                Some("本地加密保存，点击右侧眼睛切换可见"),
                cx,
            ))
            .child(Input::new(&self.secret_input).mask_toggle())
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(field_label("权重", Some(">= 1"), cx))
                            .child(Input::new(&self.weight_input)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(field_label("优先级", Some("数字越小越先使用"), cx))
                            .child(Input::new(&self.priority_input)),
                    ),
            )
            .child(
                div()
                    .pt_2()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("key-sheet-cancel")
                            .label("取消")
                            .ghost()
                            .disabled(self.busy)
                            .on_click(|_, window, cx| window.close_sheet(cx)),
                    )
                    .child(
                        Button::new("key-sheet-submit")
                            .label(match &self.mode {
                                KeySheetMode::Edit { .. } => "保存修改",
                                KeySheetMode::Add { .. } => "保存密钥",
                            })
                            .primary()
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit(window, cx);
                            })),
                    ),
            );
        animate_sheet_enter(body, self.sheet_anim_id.clone(), false)
    }
}

impl ShellView {
    /// Open single-key add modal for a `(plugin, secret_id)` target on the active workspace.
    pub fn open_secret_add_sheet(
        &self,
        plugin: String,
        pool: String,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(live) = &self.live {
            open_add_key_sheet(window, cx, live.tx.clone(), plugin, pool, title);
        }
    }

    /// Open single-key edit/replace modal for an existing saved key on the active workspace.
    pub fn open_secret_edit_sheet(
        &self,
        plugin: String,
        pool: String,
        key: PoolKeyStatus,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(live) = &self.live {
            open_edit_key_sheet(window, cx, live.tx.clone(), plugin, pool, key);
        }
    }
}

pub(in crate::ui) fn format_context_tokens(tokens: u64) -> String {
    match tokens {
        1_048_576 | 1_000_000 => "1M".to_string(),
        2_097_152 | 2_000_000 => "2M".to_string(),
        524_288 | 512_000 => "512K".to_string(),
        262_144 | 256_000 => "256K".to_string(),
        200_000 => "200K".to_string(),
        131_072 | 128_000 => "128K".to_string(),
        65_536 | 64_000 => "64K".to_string(),
        32_768 | 32_000 => "32K".to_string(),
        16_384 | 16_000 => "16K".to_string(),
        8_192 | 8_000 => "8K".to_string(),
        v if v >= 1_000_000 => {
            if v.is_multiple_of(1_000_000) {
                format!("{}M", v / 1_000_000)
            } else {
                format!("{:.1}M", v as f64 / 1_000_000.0)
            }
        }
        v if v >= 1_000 => {
            if v.is_multiple_of(1_000) {
                format!("{}K", v / 1_000)
            } else {
                format!("{}K", (v + 500) / 1_000)
            }
        }
        v => v.to_string(),
    }
}

pub(in crate::ui) fn effort_label_zh(effort: &str) -> Option<&'static str> {
    match effort.trim().to_ascii_lowercase().as_str() {
        "off" | "none" => Some("off"),
        "minimal" => Some("minimal"),
        "low" => Some("low"),
        "medium" => Some("medium"),
        "high" => Some("high"),
        "xhigh" => Some("xhigh"),
        "max" => Some("max"),
        _ => None,
    }
}

pub(in crate::ui) fn format_reasoning_summary(efforts: &[String]) -> Option<String> {
    let mut labels: Vec<&'static str> = Vec::new();
    for raw in efforts {
        if let Some(lbl) = effort_label_zh(raw)
            && !labels.contains(&lbl)
        {
            labels.push(lbl);
        }
    }
    (!labels.is_empty()).then(|| format!("思考深度: {}", labels.join("/")))
}

pub(in crate::ui) fn format_protocol_name(proto: &str) -> &'static str {
    match crate::agent_sync::normalize_protocol(proto).as_str() {
        "openai_chat" => "OpenAI",
        "openai_responses" => "OpenAI Responses",
        "anthropic" => "Claude",
        "gemini" => "Gemini",
        "embeddings" => "Embeddings",
        "rerank" => "Rerank",
        "systemone" => "SystemOne",
        _ => "兼容接口",
    }
}

pub(in crate::ui) fn format_protocols_line(protocols: &[String]) -> String {
    let mut names: Vec<&'static str> = Vec::new();
    for p in protocols {
        let label = format_protocol_name(p);
        if !names.contains(&label) {
            names.push(label);
        }
    }
    if names.is_empty() {
        "OpenAI".to_string()
    } else {
        names.join(" · ")
    }
}

/// Compute smart `UpdateProviderModelsSelectionRequest` switching cleanly between `"all"` and
/// `"allowlist"` so cherry-picking models from large catalogs stays stable across refreshes.
pub(in crate::ui) fn compute_model_selection_request(
    plugin_id: &str,
    provider_id: &str,
    prefer_allowlist: bool,
    all_model_ids: &[String],
    enabled_set: &BTreeSet<String>,
) -> UpdateProviderModelsSelectionRequest {
    let total = all_model_ids.len();
    let enabled_in_catalog: Vec<String> = all_model_ids
        .iter()
        .filter(|id| enabled_set.contains(*id))
        .cloned()
        .collect();
    let disabled_in_catalog: Vec<String> = all_model_ids
        .iter()
        .filter(|id| !enabled_set.contains(*id))
        .cloned()
        .collect();

    if !prefer_allowlist && disabled_in_catalog.is_empty() {
        return UpdateProviderModelsSelectionRequest {
            plugin_id: plugin_id.to_string(),
            provider_id: provider_id.to_string(),
            mode: "all".to_string(),
            enabled: Vec::new(),
            disabled: Vec::new(),
        };
    }

    let use_allowlist = prefer_allowlist || (total >= 6 && enabled_in_catalog.len() * 2 < total);
    if use_allowlist {
        UpdateProviderModelsSelectionRequest {
            plugin_id: plugin_id.to_string(),
            provider_id: provider_id.to_string(),
            mode: "allowlist".to_string(),
            enabled: enabled_in_catalog,
            disabled: Vec::new(),
        }
    } else {
        UpdateProviderModelsSelectionRequest {
            plugin_id: plugin_id.to_string(),
            provider_id: provider_id.to_string(),
            mode: "all".to_string(),
            enabled: Vec::new(),
            disabled: disabled_in_catalog,
        }
    }
}

pub(in crate::ui) fn secret_placeholder_for_prefixes(prefixes: &[String], is_edit: bool) -> String {
    if is_edit {
        return "留空保留当前密钥，填入新值将立即替换并恢复可用状态".to_string();
    }
    if prefixes.is_empty() {
        "粘贴 API 密钥（本地加密保存）".to_string()
    } else {
        let sample = prefixes
            .iter()
            .take(2)
            .cloned()
            .collect::<Vec<_>>()
            .join(" / ");
        format!("粘贴密钥（前缀如 {sample}…，本地加密保存）")
    }
}
