//! Tab 2 (`上下文与思考深度`) inside `PageId::Routing` (`路由与转发`):
//! - Dirty-checked sync from live `ModelPolicyDto`
//! - Global max context tokens preset pills + custom input (`200K / 524288`)
//! - Per-AI-tool context limit & `默认思考深度` overrides
//! - `联网搜索方式` segmented switch (`自动 | 仅使用模型自带搜索 | 使用搜索工具 | 关闭`)

use cpui::Ui;
use cpui_icons::IconName;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{ModelPolicyDto, WebSearchMode};

use super::route_catalog::{
    PolicyToolRow, collect_policy_tools_from_parts, effort_option_index,
    format_context_input_value, matches_context_preset, normalize_policy_dto,
    parse_context_tokens_input,
};
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, dot, hairline_h, label, pointer_on_hover, section_heading, segmented_control,
    state_layer_hover, tonal_section, weight,
};
use crate::ui::key_sheet::{format_context_tokens, sheet_error_box};
use crate::ui::state::LiveMatrix;

const GLOBAL_CTX_PRESETS: [(&str, Option<u64>); 6] = [
    ("不限制", None),
    ("128K", Some(131_072)),
    ("200K", Some(200_000)),
    ("256K", Some(262_144)),
    ("512K", Some(524_288)),
    ("1M", Some(1_048_576)),
];

const TOOL_CTX_PRESETS: [(&str, Option<u64>); 6] = [
    ("继承全局", None),
    ("128K", Some(131_072)),
    ("200K", Some(200_000)),
    ("256K", Some(262_144)),
    ("512K", Some(524_288)),
    ("1M", Some(1_048_576)),
];

const REASONING_EFFORT_OPTIONS: [(&str, Option<&str>); 8] = [
    ("默认", None),
    ("off", Some("none")),
    ("minimal", Some("minimal")),
    ("low", Some("low")),
    ("medium", Some("medium")),
    ("high", Some("high")),
    ("xhigh", Some("xhigh")),
    ("max", Some("max")),
];

const WEB_SEARCH_MODES: [(WebSearchMode, &str); 4] = [
    (WebSearchMode::Auto, "自动"),
    (WebSearchMode::NativeOnly, "仅使用模型自带搜索"),
    (WebSearchMode::Emulate, "使用搜索工具"),
    (WebSearchMode::Off, "关闭"),
];

/// Persistent immediate-mode state for Tab 2 (`上下文与思考深度`).
#[derive(Debug, Default)]
pub(super) struct ModelPolicyPanelState {
    initialized: bool,
    server_policy: ModelPolicyDto,
    draft: ModelPolicyDto,
    tools: Vec<PolicyToolRow>,
    web_search_mode: WebSearchMode,
    global_ctx_text: String,
    custom_tool_id: Option<String>,
    tool_ctx_text: String,
    error: Option<String>,
}

impl ModelPolicyPanelState {
    fn sync_from_live(&mut self, live: &LiveMatrix) {
        self.web_search_mode = live.web_search_policy.mode;
        self.tools =
            collect_policy_tools_from_parts(&live.agent_rows, &live.agents, &live.model_policy);
        let normalized_live = normalize_policy_dto(&live.model_policy);
        if !self.initialized || normalized_live != self.server_policy {
            self.server_policy = normalized_live.clone();
            self.draft = normalized_live;
            self.global_ctx_text = format_context_input_value(self.draft.global_max_context_tokens);
            self.error = None;
            self.initialized = true;
        }
    }

    fn save(&mut self, tx: &UnboundedSender<Command>) {
        match parse_context_tokens_input(&self.global_ctx_text) {
            Ok(parsed) => self.draft.global_max_context_tokens = parsed,
            Err(msg) => {
                self.error = Some(msg);
                return;
            }
        }
        if let Some(tid) = self.custom_tool_id.clone() {
            match parse_context_tokens_input(&self.tool_ctx_text) {
                Ok(Some(v)) => {
                    self.draft.per_agent_max_context_tokens.insert(tid, v);
                    self.custom_tool_id = None;
                }
                Ok(None) => {
                    self.draft.per_agent_max_context_tokens.remove(&tid);
                    self.custom_tool_id = None;
                }
                Err(msg) => {
                    self.error = Some(msg);
                    return;
                }
            }
        }
        let normalized = normalize_policy_dto(&self.draft);
        self.error = None;
        let _ = tx.send(Command::SaveModelPolicy(normalized));
    }

    pub(super) fn render(&mut self, ui: &mut Ui<'_>, p: &Palette, live: &LiveMatrix) {
        self.sync_from_live(live);
        let tx = live.tx.clone();
        let hover_bg = state_layer_hover(p, false);
        let dirty = normalize_policy_dto(&self.draft) != self.server_policy;

        let mut reset_clicked = false;
        let mut save_clicked = false;
        let mut apply_tool_custom: Option<String> = None;

        ui.column().w_fill().gap(16.0).children(|ui| {
            section_heading(ui, p, IconName::Settings, "上下文长度与默认思考深度", |ui| {
                if dirty && ui.button("还原修改").ghost().small().clicked() {
                    reset_clicked = true;
                }
                if ui
                    .button(if dirty { "保存设置" } else { "已保存" })
                    .primary()
                    .small()
                    .disabled(!dirty)
                    .clicked()
                {
                    save_clicked = true;
                }
            });

            label(
                ui,
                type_scale::SUB,
                p.text_secondary,
                "保存后会自动同步已接入的本机 AI 工具配置；已打开的会话需执行 /reload、重选 /model 或重启工具后生效。",
            );

            if let Some(err) = &self.error {
                sheet_error_box(ui, p, err);
            }

            // 1. Global max context block
            tonal_section(ui, p).p(16.0).gap(10.0).children(|ui| {
                ui.column().w_fill().gap(2.0).children(|ui| {
                    label(ui, type_scale::BODY, p.text_primary, "全局最大上下文长度上限")
                        .font_weight(weight(600));
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        "自动将超过上限的超大上下文模型限制到该值，避免长对话占满费用或触发截断错误；不会放大原本更小的模型。",
                    );
                });

                ui.row().w_fill().items_center().flex_wrap().gap(10.0).children(|ui| {
                    ui.row()
                        .p(3.0)
                        .gap(2.0)
                        .rounded(size::COMPACT_TRACK_RADIUS)
                        .bg(c(p.surface_container_high))
                        .items_center()
                        .flex_wrap()
                        .children(|ui| {
                            for &(lbl, val) in &GLOBAL_CTX_PRESETS {
                                let active =
                                    matches_context_preset(self.draft.global_max_context_tokens, val);
                                let (_, resp) = ui
                                    .row()
                                    .h(28.0)
                                    .px(12.0)
                                    .rounded(size::COMPACT_CONTROL_RADIUS)
                                    .items_center()
                                    .when(active, |d| d.bg(c(p.primary_container)))
                                    .when(!active, |d| d.hover(|h| h.bg(hover_bg)))
                                    .children_with_response(|ui| {
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            if active {
                                                p.on_primary_container
                                            } else {
                                                p.text_secondary
                                            },
                                            lbl,
                                        )
                                        .font_weight(weight(if active { 600 } else { 500 }));
                                    });
                                pointer_on_hover(ui, &resp);
                                if resp.clicked() {
                                    self.draft.global_max_context_tokens = val;
                                    self.global_ctx_text = format_context_input_value(val);
                                    self.error = None;
                                }
                            }
                        });

                    let g_resp = ui
                        .text_input(&mut self.global_ctx_text)
                        .placeholder("自定义，如 200K / 524288")
                        .small()
                        .w(196.0);
                    if g_resp.changed() {
                        match parse_context_tokens_input(&self.global_ctx_text) {
                            Ok(parsed) => {
                                self.draft.global_max_context_tokens = parsed;
                                self.error = None;
                            }
                            Err(msg) => self.error = Some(msg),
                        }
                    }
                });
            });

            // 2. Per-AI-Tool overrides
            ui.column().w_fill().gap(8.0).children(|ui| {
                section_heading(ui, p, IconName::Cpu, "各 AI 工具单独覆盖", |_| {});

                if self.tools.is_empty() {
                    tonal_section(ui, p).p(16.0).children(|ui| {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "暂未检测到已安装的 AI 工具。安装 Claude Code、Codex、OpenCode 或 Zed 后，可在此单独设置每个工具的上下文上限与默认思考深度。",
                        );
                    });
                } else {
                    let tools_snapshot = self.tools.clone();
                    tonal_section(ui, p).overflow_hidden().children(|ui| {
                        for (idx, tool) in tools_snapshot.iter().enumerate() {
                            if idx > 0 {
                                hairline_h(ui, p);
                            }
                            let tool_cap = self
                                .draft
                                .per_agent_max_context_tokens
                                .get(&tool.id)
                                .copied();
                            let tool_effort = self
                                .draft
                                .per_agent_reasoning_effort
                                .get(&tool.id)
                                .map(String::as_str);
                            let is_custom_open =
                                self.custom_tool_id.as_deref() == Some(tool.id.as_str());
                            let is_custom_val = tool_cap.is_some()
                                && !TOOL_CTX_PRESETS
                                    .iter()
                                    .any(|(_, preset)| matches_context_preset(tool_cap, *preset));
                            let effective_cap_label = match tool_cap {
                                Some(v) => format!("当前上限：{}", format_context_tokens(v)),
                                None => match self.draft.global_max_context_tokens {
                                    Some(g) => format!("跟随全局（{}）", format_context_tokens(g)),
                                    None => "跟随全局（不限制）".to_string(),
                                },
                            };
                            let cur_effort_idx = effort_option_index(tool_effort);

                            ui.key(&tool.id, |ui| {
                                ui.column()
                                    .w_fill()
                                    .px(16.0)
                                    .py(12.0)
                                    .gap(8.0)
                                    .children(|ui| {
                                        // Tool header
                                        ui.row()
                                            .w_fill()
                                            .items_center()
                                            .justify_between()
                                            .gap(10.0)
                                            .children(|ui| {
                                                ui.row().items_center().gap(8.0).children(|ui| {
                                                    if tool.detected {
                                                        dot(ui, p, Status::Ok);
                                                    }
                                                    label(
                                                        ui,
                                                        type_scale::BODY,
                                                        p.text_primary,
                                                        &tool.label,
                                                    )
                                                    .font_weight(weight(600));
                                                    label(
                                                        ui,
                                                        type_scale::SUB,
                                                        p.text_tertiary,
                                                        if tool.detected {
                                                            "已安装"
                                                        } else {
                                                            "已保存覆盖"
                                                        },
                                                    );
                                                });
                                                label(
                                                    ui,
                                                    type_scale::SUB,
                                                    p.text_secondary,
                                                    &effective_cap_label,
                                                );
                                            });

                                        // Context limit row
                                        ui.row()
                                            .w_fill()
                                            .items_center()
                                            .justify_between()
                                            .flex_wrap()
                                            .gap(8.0)
                                            .children(|ui| {
                                                label(
                                                    ui,
                                                    type_scale::SUB,
                                                    p.text_secondary,
                                                    "上下文上限",
                                                );
                                                ui.row()
                                                    .p(2.0)
                                                    .gap(2.0)
                                                    .rounded(size::COMPACT_TRACK_RADIUS)
                                                    .bg(c(p.surface_container_high))
                                                    .items_center()
                                                    .flex_wrap()
                                                    .children(|ui| {
                                                        for &(lbl, preset_val) in &TOOL_CTX_PRESETS
                                                        {
                                                            let active = !is_custom_open
                                                                && matches_context_preset(
                                                                    tool_cap,
                                                                    preset_val,
                                                                );
                                                            let (_, resp) = ui
                                                                .row()
                                                                .h(26.0)
                                                                .px(10.0)
                                                                .rounded(
                                                                    size::COMPACT_CONTROL_RADIUS,
                                                                )
                                                                .items_center()
                                                                .when(active, |d| {
                                                                    d.bg(c(p.primary_container))
                                                                })
                                                                .when(!active, |d| {
                                                                    d.hover(|h| h.bg(hover_bg))
                                                                })
                                                                .children_with_response(|ui| {
                                                                    label(
                                                                        ui,
                                                                        type_scale::SUB,
                                                                        if active {
                                                                            p.on_primary_container
                                                                        } else {
                                                                            p.text_secondary
                                                                        },
                                                                        lbl,
                                                                    )
                                                                    .font_weight(weight(
                                                                        if active { 600 } else { 500 },
                                                                    ));
                                                                });
                                                            pointer_on_hover(ui, &resp);
                                                            if resp.clicked() {
                                                                match preset_val {
                                                                    Some(v) => {
                                                                        self.draft
                                                                            .per_agent_max_context_tokens
                                                                            .insert(
                                                                                tool.id.clone(),
                                                                                v,
                                                                            );
                                                                    }
                                                                    None => {
                                                                        self.draft
                                                                            .per_agent_max_context_tokens
                                                                            .remove(&tool.id);
                                                                    }
                                                                }
                                                                if self.custom_tool_id.as_deref()
                                                                    == Some(tool.id.as_str())
                                                                {
                                                                    self.custom_tool_id = None;
                                                                }
                                                                self.error = None;
                                                            }
                                                        }

                                                        let custom_active =
                                                            is_custom_open || is_custom_val;
                                                        let custom_lbl = if is_custom_val
                                                            && let Some(v) = tool_cap
                                                        {
                                                            format!(
                                                                "自定义 ({})",
                                                                format_context_tokens(v)
                                                            )
                                                        } else {
                                                            "自定义".to_string()
                                                        };
                                                        let (_, c_resp) = ui
                                                            .row()
                                                            .h(26.0)
                                                            .px(10.0)
                                                            .rounded(size::COMPACT_CONTROL_RADIUS)
                                                            .items_center()
                                                            .when(custom_active, |d| {
                                                                d.bg(c(p.primary_container))
                                                            })
                                                            .when(!custom_active, |d| {
                                                                d.hover(|h| h.bg(hover_bg))
                                                            })
                                                            .children_with_response(|ui| {
                                                                label(
                                                                    ui,
                                                                    type_scale::SUB,
                                                                    if custom_active {
                                                                        p.on_primary_container
                                                                    } else {
                                                                        p.text_secondary
                                                                    },
                                                                    &custom_lbl,
                                                                )
                                                                .font_weight(weight(
                                                                    if custom_active {
                                                                        600
                                                                    } else {
                                                                        500
                                                                    },
                                                                ));
                                                            });
                                                        pointer_on_hover(ui, &c_resp);
                                                        if c_resp.clicked() {
                                                            if is_custom_open {
                                                                self.custom_tool_id = None;
                                                            } else {
                                                                self.tool_ctx_text =
                                                                    format_context_input_value(
                                                                        tool_cap,
                                                                    );
                                                                self.custom_tool_id =
                                                                    Some(tool.id.clone());
                                                            }
                                                        }
                                                    });
                                            });

                                        // Default reasoning effort row
                                        ui.row()
                                            .w_fill()
                                            .items_center()
                                            .justify_between()
                                            .flex_wrap()
                                            .gap(8.0)
                                            .children(|ui| {
                                                label(
                                                    ui,
                                                    type_scale::SUB,
                                                    p.text_secondary,
                                                    "默认思考深度",
                                                );
                                                ui.row()
                                                    .p(2.0)
                                                    .gap(2.0)
                                                    .rounded(size::COMPACT_TRACK_RADIUS)
                                                    .bg(c(p.surface_container_high))
                                                    .items_center()
                                                    .flex_wrap()
                                                    .children(|ui| {
                                                        for (e_idx, &(lbl, eff_val)) in
                                                            REASONING_EFFORT_OPTIONS
                                                                .iter()
                                                                .enumerate()
                                                        {
                                                            let active = e_idx == cur_effort_idx;
                                                            let (_, resp) = ui
                                                                .row()
                                                                .h(26.0)
                                                                .px(10.0)
                                                                .rounded(
                                                                    size::COMPACT_CONTROL_RADIUS,
                                                                )
                                                                .items_center()
                                                                .when(active, |d| {
                                                                    d.bg(c(p.primary_container))
                                                                })
                                                                .when(!active, |d| {
                                                                    d.hover(|h| h.bg(hover_bg))
                                                                })
                                                                .children_with_response(|ui| {
                                                                    label(
                                                                        ui,
                                                                        type_scale::SUB,
                                                                        if active {
                                                                            p.on_primary_container
                                                                        } else {
                                                                            p.text_secondary
                                                                        },
                                                                        lbl,
                                                                    )
                                                                    .font_weight(weight(
                                                                        if active { 600 } else { 500 },
                                                                    ));
                                                                });
                                                            pointer_on_hover(ui, &resp);
                                                            if resp.clicked() {
                                                                match eff_val {
                                                                    Some(v) => {
                                                                        self.draft
                                                                            .per_agent_reasoning_effort
                                                                            .insert(
                                                                                tool.id.clone(),
                                                                                v.to_string(),
                                                                            );
                                                                    }
                                                                    None => {
                                                                        self.draft
                                                                            .per_agent_reasoning_effort
                                                                            .remove(&tool.id);
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    });
                                            });

                                        // Inline custom context input when open
                                        if is_custom_open {
                                            ui.row()
                                                .w_fill()
                                                .pt(4.0)
                                                .items_center()
                                                .justify_end()
                                                .gap(8.0)
                                                .children(|ui| {
                                                    let t_resp = ui
                                                        .text_input(&mut self.tool_ctx_text)
                                                        .placeholder("如 200K / 300000")
                                                        .small()
                                                        .w(196.0);
                                                    if t_resp.submitted()
                                                        || ui.button("确定").outline().small().clicked()
                                                    {
                                                        apply_tool_custom = Some(tool.id.clone());
                                                    }
                                                });
                                        }
                                    });
                            });
                        }
                    });
                }
            });

            // 3. Web search mode quick selector
            let ws_idx = WEB_SEARCH_MODES
                .iter()
                .position(|(m, _)| *m == self.web_search_mode)
                .unwrap_or(0);
            let ws_labels: [&str; 4] = WEB_SEARCH_MODES.map(|(_, l)| l);
            tonal_section(ui, p).p(16.0).gap(10.0).children(|ui| {
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(12.0)
                    .children(|ui| {
                        ui.column().w_fill().gap(2.0).children(|ui| {
                            label(ui, type_scale::BODY, p.text_primary, "联网搜索方式")
                                .font_weight(weight(600));
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                "自动模式优先使用模型自带联网搜索，不支持时自动切换到已启用的搜索工具。",
                            );
                        });
                        if let Some(idx) = segmented_control(ui, p, &ws_labels, ws_idx)
                            && let Some((mode, _)) = WEB_SEARCH_MODES.get(idx).copied()
                        {
                            self.web_search_mode = mode;
                            let _ = tx.send(Command::SetWebSearchMode(mode));
                        }
                    });
            });
        });

        if let Some(tid) = apply_tool_custom {
            match parse_context_tokens_input(&self.tool_ctx_text) {
                Ok(Some(v)) => {
                    self.draft.per_agent_max_context_tokens.insert(tid, v);
                    self.custom_tool_id = None;
                    self.error = None;
                }
                Ok(None) => {
                    self.draft.per_agent_max_context_tokens.remove(&tid);
                    self.custom_tool_id = None;
                    self.error = None;
                }
                Err(msg) => self.error = Some(msg),
            }
        }
        if reset_clicked {
            self.draft = self.server_policy.clone();
            self.global_ctx_text = format_context_input_value(self.draft.global_max_context_tokens);
            self.custom_tool_id = None;
            self.error = None;
        } else if save_clicked {
            self.save(&tx);
        }
    }
}
