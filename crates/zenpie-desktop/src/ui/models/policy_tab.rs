//! Tab 2 (`上下文与思考深度`) inside `PageId::Routing` (`路由与转发`):
//! - Preserves `#60` dirty-checked `sync_from_live` (`cx.notify()`) and window-scoped `InputState`s
//! - Global max context tokens preset pills + custom input (`200K / 524288`)
//! - Per-AI-tool context limit & `默认思考深度` overrides
//! - `联网搜索方式` spring segmented switch (`自动 | 仅使用模型自带搜索 | 使用搜索工具 | 关闭`)

use gpui_kit::base::Disableable;
use gpui_kit::component::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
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
use crate::ui::ShellView;
use crate::ui::components::{c, dot, section_heading, text, tonal_section, weight};
use crate::ui::key_sheet::{format_context_tokens, sheet_error_box};
use crate::ui::motion::{state_layer_hover, themed_segmented_tab_bar};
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

pub(in crate::ui) struct ModelPolicyPanelView {
    tx: UnboundedSender<Command>,
    palette: Palette,
    server_policy: ModelPolicyDto,
    draft: ModelPolicyDto,
    tools: Vec<PolicyToolRow>,
    web_search_mode: WebSearchMode,
    global_ctx_input: Option<Entity<InputState>>,
    _global_ctx_sub: Option<Subscription>,
    sync_global_input_needed: bool,
    custom_tool_id: Option<String>,
    tool_ctx_input: Option<Entity<InputState>>,
    error: Option<String>,
}

impl ModelPolicyPanelView {
    pub(super) fn new(live: &LiveMatrix, palette: Palette) -> Self {
        let normalized = normalize_policy_dto(&live.model_policy);
        Self {
            tx: live.tx.clone(),
            palette,
            server_policy: normalized.clone(),
            draft: normalized,
            tools: collect_policy_tools_from_parts(
                &live.agent_rows,
                &live.agents,
                &live.model_policy,
            ),
            web_search_mode: live.web_search_policy.mode,
            global_ctx_input: None,
            _global_ctx_sub: None,
            sync_global_input_needed: false,
            custom_tool_id: None,
            tool_ctx_input: None,
            error: None,
        }
    }

    pub(super) fn sync_from_live(&mut self, live: &LiveMatrix, palette: Palette) -> bool {
        self.tx = live.tx.clone();
        let mut changed = false;
        if self.palette != palette {
            self.palette = palette;
            changed = true;
        }
        if self.web_search_mode != live.web_search_policy.mode {
            self.web_search_mode = live.web_search_policy.mode;
            changed = true;
        }
        let next_tools =
            collect_policy_tools_from_parts(&live.agent_rows, &live.agents, &live.model_policy);
        if self.tools != next_tools {
            self.tools = next_tools;
            changed = true;
        }
        let normalized_live = normalize_policy_dto(&live.model_policy);
        if normalized_live != self.server_policy {
            self.server_policy = normalized_live.clone();
            self.draft = normalized_live;
            self.sync_global_input_needed = true;
            self.error = None;
            changed = true;
        }
        changed
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if let Some(input) = &self.global_ctx_input {
            let raw = input.read(cx).value().to_string();
            match parse_context_tokens_input(&raw) {
                Ok(parsed) => self.draft.global_max_context_tokens = parsed,
                Err(msg) => {
                    self.error = Some(msg);
                    cx.notify();
                    return;
                }
            }
        }
        if let (Some(tid), Some(input)) =
            (self.custom_tool_id.clone(), self.tool_ctx_input.as_ref())
        {
            let raw = input.read(cx).value().to_string();
            match parse_context_tokens_input(&raw) {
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
                    cx.notify();
                    return;
                }
            }
        }
        let normalized = normalize_policy_dto(&self.draft);
        self.error = None;
        let _ = self.tx.send(Command::SaveModelPolicy(normalized));
        cx.notify();
    }
}

impl Render for ModelPolicyPanelView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.global_ctx_input.is_none() {
            let init_val = format_context_input_value(self.draft.global_max_context_tokens);
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("自定义，如 200K / 524288")
                    .default_value(init_val)
            });
            let sub = cx.subscribe_in(&input, window, |this, state, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let raw = state.read(cx).value().to_string();
                    match parse_context_tokens_input(&raw) {
                        Ok(parsed) => {
                            this.draft.global_max_context_tokens = parsed;
                            this.error = None;
                        }
                        Err(msg) => this.error = Some(msg),
                    }
                    cx.notify();
                }
            });
            self.global_ctx_input = Some(input);
            self._global_ctx_sub = Some(sub);
            self.sync_global_input_needed = false;
        } else if self.sync_global_input_needed
            && let Some(input) = &self.global_ctx_input
        {
            let val = format_context_input_value(self.draft.global_max_context_tokens);
            input.update(cx, |s, cx| s.set_value(val, window, cx));
            self.sync_global_input_needed = false;
        }

        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let dirty = normalize_policy_dto(&self.draft) != self.server_policy;

        // 1. Global max context block
        let mut global_presets = div()
            .flex()
            .items_center()
            .flex_wrap()
            .p(px(3.))
            .gap(px(2.))
            .rounded(px(size::COMPACT_TRACK_RADIUS))
            .bg(c(p.surface_container_high));
        for (idx, (label, val)) in GLOBAL_CTX_PRESETS.iter().enumerate() {
            let active = matches_context_preset(self.draft.global_max_context_tokens, *val);
            let chosen = *val;
            global_presets = global_presets.child(
                div()
                    .id(SharedString::from(format!("pol-global-ctx-{idx}")))
                    .h(px(28.))
                    .px(px(12.))
                    .rounded(px(size::COMPACT_CONTROL_RADIUS))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .when(active, |d| d.bg(c(p.primary_container)))
                    .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
                    .child(
                        text(
                            type_scale::SUB,
                            if active {
                                p.on_primary_container
                            } else {
                                p.text_secondary
                            },
                            *label,
                        )
                        .font_weight(weight(if active { 600 } else { 500 }))
                        .whitespace_nowrap(),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.draft.global_max_context_tokens = chosen;
                        this.error = None;
                        if let Some(input) = &this.global_ctx_input {
                            input.update(cx, |s, cx| {
                                s.set_value(format_context_input_value(chosen), window, cx);
                            });
                        }
                        cx.notify();
                    })),
            );
        }

        let global_block = tonal_section(&p)
            .p(px(16.))
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        text(type_scale::BODY, p.text_primary, "全局最大上下文长度上限")
                            .font_weight(weight(600)),
                    )
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "自动将超过上限的超大上下文模型限制到该值，避免长对话占满费用或触发截断错误；不会放大原本更小的模型。",
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(px(10.))
                    .child(global_presets)
                    .when_some(self.global_ctx_input.as_ref(), |d, input| {
                        d.child(div().w(px(196.)).child(Input::new(input)))
                    }),
            );

        // 2. Per-AI-Tool overrides
        let mut tools_box = tonal_section(&p).overflow_hidden();
        if self.tools.is_empty() {
            tools_box = tools_box.p(px(16.)).child(text(
                type_scale::SUB,
                p.text_secondary,
                "暂未检测到已安装的 AI 工具。安装 Claude Code、Codex、OpenCode 或 Zed 后，可在此单独设置每个工具的上下文上限与默认思考深度。",
            ));
        }
        for (idx, tool) in self.tools.iter().enumerate() {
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
            let is_custom_open = self.custom_tool_id.as_deref() == Some(tool.id.as_str());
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

            let mut cap_track = div()
                .flex()
                .items_center()
                .flex_wrap()
                .p(px(2.))
                .gap(px(2.))
                .rounded(px(size::COMPACT_TRACK_RADIUS))
                .bg(c(p.surface_container_high));
            for (p_idx, (lbl, preset_val)) in TOOL_CTX_PRESETS.iter().enumerate() {
                let active = !is_custom_open && matches_context_preset(tool_cap, *preset_val);
                let tid = tool.id.clone();
                let val = *preset_val;
                cap_track = cap_track.child(
                    div()
                        .id(SharedString::from(format!("pol-tctx-{idx}-{p_idx}")))
                        .h(px(26.))
                        .px(px(10.))
                        .rounded(px(size::COMPACT_CONTROL_RADIUS))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .when(active, |d| d.bg(c(p.primary_container)))
                        .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
                        .child(
                            text(
                                type_scale::SUB,
                                if active {
                                    p.on_primary_container
                                } else {
                                    p.text_secondary
                                },
                                *lbl,
                            )
                            .font_weight(weight(if active { 600 } else { 500 }))
                            .whitespace_nowrap(),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            match val {
                                Some(v) => {
                                    this.draft
                                        .per_agent_max_context_tokens
                                        .insert(tid.clone(), v);
                                }
                                None => {
                                    this.draft.per_agent_max_context_tokens.remove(&tid);
                                }
                            }
                            if this.custom_tool_id.as_deref() == Some(tid.as_str()) {
                                this.custom_tool_id = None;
                            }
                            this.error = None;
                            cx.notify();
                        })),
                );
            }
            let custom_active = is_custom_open || is_custom_val;
            let custom_btn_label = if is_custom_val && let Some(v) = tool_cap {
                format!("自定义 ({})", format_context_tokens(v))
            } else {
                "自定义".to_string()
            };
            let tid_custom = tool.id.clone();
            cap_track = cap_track.child(
                div()
                    .id(SharedString::from(format!("pol-tctx-custom-{idx}")))
                    .h(px(26.))
                    .px(px(10.))
                    .rounded(px(size::COMPACT_CONTROL_RADIUS))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .when(custom_active, |d| d.bg(c(p.primary_container)))
                    .when(!custom_active, move |d| d.hover(move |h| h.bg(hover_bg)))
                    .child(
                        text(
                            type_scale::SUB,
                            if custom_active {
                                p.on_primary_container
                            } else {
                                p.text_secondary
                            },
                            custom_btn_label,
                        )
                        .font_weight(weight(if custom_active { 600 } else { 500 }))
                        .whitespace_nowrap(),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        if this.custom_tool_id.as_deref() == Some(tid_custom.as_str()) {
                            this.custom_tool_id = None;
                        } else {
                            let cur = this
                                .draft
                                .per_agent_max_context_tokens
                                .get(&tid_custom)
                                .copied();
                            let input = cx.new(|cx| {
                                InputState::new(window, cx)
                                    .placeholder("如 200K / 300000")
                                    .default_value(format_context_input_value(cur))
                            });
                            input.focus_handle(cx).focus(window, cx);
                            this.tool_ctx_input = Some(input);
                            this.custom_tool_id = Some(tid_custom.clone());
                        }
                        cx.notify();
                    })),
            );

            let cur_effort_idx = effort_option_index(tool_effort);
            let mut effort_track = div()
                .flex()
                .items_center()
                .flex_wrap()
                .p(px(2.))
                .gap(px(2.))
                .rounded(px(size::COMPACT_TRACK_RADIUS))
                .bg(c(p.surface_container_high));
            for (e_idx, (lbl, eff_val)) in REASONING_EFFORT_OPTIONS.iter().enumerate() {
                let active = e_idx == cur_effort_idx;
                let tid = tool.id.clone();
                let val = *eff_val;
                effort_track = effort_track.child(
                    div()
                        .id(SharedString::from(format!("pol-teff-{idx}-{e_idx}")))
                        .h(px(26.))
                        .px(px(10.))
                        .rounded(px(size::COMPACT_CONTROL_RADIUS))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .when(active, |d| d.bg(c(p.primary_container)))
                        .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
                        .child(
                            text(
                                type_scale::SUB,
                                if active {
                                    p.on_primary_container
                                } else {
                                    p.text_secondary
                                },
                                *lbl,
                            )
                            .font_weight(weight(if active { 600 } else { 500 }))
                            .whitespace_nowrap(),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            match val {
                                Some(v) => {
                                    this.draft
                                        .per_agent_reasoning_effort
                                        .insert(tid.clone(), v.to_string());
                                }
                                None => {
                                    this.draft.per_agent_reasoning_effort.remove(&tid);
                                }
                            }
                            cx.notify();
                        })),
                );
            }

            let tid_apply = tool.id.clone();
            let mut row = div()
                .flex_shrink_0()
                .px(px(16.))
                .py(px(12.))
                .when(idx > 0, |d| d.border_t_1().border_color(c(p.hairline)))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .when(tool.detected, |d| d.child(dot(&p, Status::Ok)))
                                .child(
                                    text(type_scale::BODY, p.text_primary, tool.label.clone())
                                        .font_weight(weight(600)),
                                )
                                .child(text(
                                    type_scale::SUB,
                                    p.text_tertiary,
                                    if tool.detected {
                                        "已安装"
                                    } else {
                                        "已保存覆盖"
                                    },
                                )),
                        )
                        .child(text(type_scale::SUB, p.text_secondary, effective_cap_label)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(text(type_scale::SUB, p.text_secondary, "上下文上限"))
                        .child(cap_track),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(text(type_scale::SUB, p.text_secondary, "默认思考深度"))
                        .child(effort_track),
                );

            if is_custom_open && let Some(input) = &self.tool_ctx_input {
                row = row.child(
                    div()
                        .pt(px(4.))
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(px(8.))
                        .child(div().w(px(196.)).child(Input::new(input)))
                        .child(
                            Button::new(SharedString::from(format!("pol-tctx-ok-{idx}")))
                                .label("确定")
                                .outline()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(inp) = &this.tool_ctx_input {
                                        let raw = inp.read(cx).value().to_string();
                                        match parse_context_tokens_input(&raw) {
                                            Ok(Some(v)) => {
                                                this.draft
                                                    .per_agent_max_context_tokens
                                                    .insert(tid_apply.clone(), v);
                                                this.custom_tool_id = None;
                                                this.error = None;
                                            }
                                            Ok(None) => {
                                                this.draft
                                                    .per_agent_max_context_tokens
                                                    .remove(&tid_apply);
                                                this.custom_tool_id = None;
                                                this.error = None;
                                            }
                                            Err(msg) => this.error = Some(msg),
                                        }
                                    }
                                    cx.notify();
                                })),
                        ),
                );
            }
            tools_box = tools_box.child(row);
        }

        // 3. Web search mode quick selector
        let ws_idx = WEB_SEARCH_MODES
            .iter()
            .position(|(m, _)| *m == self.web_search_mode)
            .unwrap_or(0);
        let entity_ws = cx.entity().downgrade();
        let ws_bar = themed_segmented_tab_bar(
            "policy-web-search-mode",
            WEB_SEARCH_MODES.map(|(_, l)| l),
            ws_idx,
            true,
            &p,
            move |&idx, _window, cx| {
                if let Some(view) = entity_ws.upgrade()
                    && let Some((mode, _)) = WEB_SEARCH_MODES.get(idx).copied()
                {
                    view.update(cx, |this, cx| {
                        this.web_search_mode = mode;
                        let _ = this.tx.send(Command::SetWebSearchMode(mode));
                        cx.notify();
                    });
                }
            },
        );
        let ws_block = tonal_section(&p).p(px(16.)).gap(px(10.)).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap(px(12.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            text(type_scale::BODY, p.text_primary, "联网搜索方式")
                                .font_weight(weight(600)),
                        )
                        .child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            "自动模式优先使用模型自带联网搜索，不支持时自动切换到已启用的搜索工具。",
                        )),
                )
                .child(ws_bar),
        );

        let save_actions = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .when(dirty, |d| {
                d.child(
                    Button::new("policy-reset-btn")
                        .label("还原修改")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.draft = this.server_policy.clone();
                            this.custom_tool_id = None;
                            this.error = None;
                            if let Some(inp) = &this.global_ctx_input {
                                inp.update(cx, |s, cx| {
                                    s.set_value(
                                        format_context_input_value(
                                            this.draft.global_max_context_tokens,
                                        ),
                                        window,
                                        cx,
                                    );
                                });
                            }
                            cx.notify();
                        })),
                )
            })
            .child(
                Button::new("policy-save-btn")
                    .label(if dirty { "保存设置" } else { "已保存" })
                    .primary()
                    .compact()
                    .disabled(!dirty)
                    .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
            );

        let mut root = div()
            .debug_selector(|| "routing-policy-panel".to_string())
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(section_heading(
                &p,
                IconName::Settings2,
                "上下文长度与默认思考深度",
                Some(save_actions.into_any_element()),
            ))
            .child(text(
                type_scale::SUB,
                p.text_secondary,
                "保存后会自动同步已接入的本机 AI 工具配置；已打开的会话需执行 /reload、重选 /model 或重启工具后生效。",
            ));
        if let Some(err) = &self.error {
            root = root.child(sheet_error_box(err, cx));
        }
        root.child(global_block)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(section_heading(
                        &p,
                        IconName::Bot,
                        "各 AI 工具单独覆盖",
                        None,
                    ))
                    .child(tools_box),
            )
            .child(ws_block)
    }
}

impl ShellView {
    pub(super) fn model_policy_panel(
        &self,
        live: &LiveMatrix,
        cx: &mut Context<Self>,
    ) -> Entity<ModelPolicyPanelView> {
        let palette = *self.palette();
        if let Some(existing) = self.models_ui.borrow().policy_panel_view.clone() {
            existing.update(cx, |view, cx| {
                if view.sync_from_live(live, palette) {
                    cx.notify();
                }
            });
            return existing;
        }
        let created = cx.new(|_| ModelPolicyPanelView::new(live, palette));
        self.models_ui.borrow_mut().policy_panel_view = Some(created.clone());
        created
    }
}
