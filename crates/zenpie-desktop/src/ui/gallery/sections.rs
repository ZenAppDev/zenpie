//! 画廊各展示分区渲染辅助（颜色 Token、排版、控件、列表行、网格与溢出提示）。

use gpui_kit::component::switch::Switch;
use gpui_kit::component::{IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Context, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled, div, px,
};

use super::GalleryView;
use crate::icons;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    AgentChip, AgentChipState, AgentStrip, CheckboxGridCell, FilterInput, KeySegmentState, ListRow,
    MeterSegments, OverflowTooltipText, PageHead, PageHeadKv, ScrollEdgeFade, SegmentItem,
    SegmentedUnderline, StatusTone, Toast, VernierScaleView, VernierTone, ZpButton, ZpCheckbox,
    ZpInput, compact_latency_ms, smart_truncate_path, strip_model_display_noise,
};

impl GalleryView {
    pub(super) fn render_section_title(title: &'static str, cx: &App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        div()
            .w_full()
            .pb(tokens.spacing.sm)
            .border_b_1()
            .border_color(c.line)
            .text_color(c.ink_3)
            .zp_text(tokens.typography.label, &fonts)
            .child(title)
    }

    pub(super) fn render_swatch(
        name: &'static str,
        color: Hsla,
        border: Option<Hsla>,
        cx: &App,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        h_flex()
            .items_center()
            .gap(tokens.spacing.sm)
            .w(px_to_rems(152.0))
            .child(
                div()
                    .size(px_to_rems(20.0))
                    .rounded(tokens.radius.sm)
                    .bg(color)
                    .border_1()
                    .border_color(border.unwrap_or(c.line_strong)),
            )
            .child(
                div()
                    .text_color(c.ink_2)
                    .zp_text(tokens.typography.mono, &fonts)
                    .child(name),
            )
    }

    pub(super) fn render_page_head(&self, cx: &mut Context<Self>) -> impl IntoElement {
        PageHead::new(if self.pagehead_rate_limited {
            "13"
        } else {
            "16"
        })
        .readout_denominator("/ 16")
        .readout_unit("可用密钥")
        .readout_tone(if self.pagehead_rate_limited {
            StatusTone::Warn
        } else {
            StatusTone::Neutral
        })
        .kv(PageHeadKv::new("首字延迟", "51ms"))
        .kv(PageHeadKv::new("待写入", "2 处").tone(StatusTone::Warn))
        .control(
            ZpButton::new("gallery-toggle-429")
                .ghost()
                .small()
                .label(if self.pagehead_rate_limited {
                    "切回正常"
                } else {
                    "模拟 429"
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.pagehead_rate_limited = !this.pagehead_rate_limited;
                    cx.notify();
                })),
        )
        .control(div().w(px_to_rems(196.0)).child(FilterInput::filter(
            "gallery-head-filter",
            &self.filter_input,
        )))
        .control(
            ZpButton::new("gallery-head-primary")
                .primary()
                .label("预览 Diff")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.drawer_open = true;
                    cx.notify();
                })),
        )
    }

    pub(super) fn render_color_tokens_section(cx: &App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        v_flex()
            .gap(tokens.spacing.md)
            .child(Self::render_section_title(
                "01 · 表面、墨色与状态色（COLOR TOKENS）",
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(tokens.spacing.md)
                    .child(Self::render_swatch("bench", c.bench, None, cx))
                    .child(Self::render_swatch("slab", c.slab, None, cx))
                    .child(Self::render_swatch("cosmos", c.cosmos, None, cx))
                    .child(Self::render_swatch("line", c.line, None, cx))
                    .child(Self::render_swatch("line-strong", c.line_strong, None, cx))
                    .child(Self::render_swatch("ink", c.ink, None, cx))
                    .child(Self::render_swatch("ink-2", c.ink_2, None, cx))
                    .child(Self::render_swatch("ink-3", c.ink_3, None, cx))
                    .child(Self::render_swatch("ink-4", c.ink_4, None, cx))
                    .child(Self::render_swatch("live", c.live, None, cx))
                    .child(Self::render_swatch("live-fg", c.live_fg, None, cx))
                    .child(Self::render_swatch(
                        "live-soft",
                        c.live_soft,
                        Some(c.live),
                        cx,
                    ))
                    .child(Self::render_swatch("warn", c.warn, None, cx))
                    .child(Self::render_swatch("warn-fg", c.warn_fg, None, cx))
                    .child(Self::render_swatch(
                        "warn-soft",
                        c.warn_soft,
                        Some(c.warn_line),
                        cx,
                    ))
                    .child(Self::render_swatch("err", c.err, None, cx))
                    .child(Self::render_swatch("err-fg", c.err_fg, None, cx))
                    .child(Self::render_swatch(
                        "err-soft",
                        c.err_soft,
                        Some(c.err_line),
                        cx,
                    )),
            )
    }

    pub(super) fn render_typography_section(cx: &App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let rows = [
            (
                "readout-hero 32",
                tokens.typography.readout_hero,
                c.ink,
                "284.6 TPS",
            ),
            ("readout 24", tokens.typography.readout, c.ink, "142 / 6"),
            (
                "title 18/600",
                tokens.typography.title,
                c.ink,
                "Anthropic 主密钥池",
            ),
            (
                "headline 15/500",
                tokens.typography.headline,
                c.ink,
                "供应商路由与备用策略",
            ),
            (
                "name 13/500",
                tokens.typography.name,
                c.ink,
                "Claude Code · github-mcp",
            ),
            (
                "body 13/400",
                tokens.typography.body,
                c.ink_2,
                "ZenMux 返回 429，Claude Code 将改用备用密钥池。",
            ),
            (
                "control 12/500",
                tokens.typography.control,
                c.ink,
                "刷新配额 · 预览 Diff · 停用此密钥",
            ),
            (
                "label 11/400",
                tokens.typography.label,
                c.ink_3,
                "可用密钥 · 延迟 ms · 最小字号 11px",
            ),
            (
                "mono 12/400",
                tokens.typography.mono,
                c.ink_2,
                "claude-sonnet-4-6  ~/.claude/settings.json  sk-ant-…9f2a",
            ),
        ];

        v_flex()
            .gap(tokens.spacing.sm)
            .child(Self::render_section_title(
                "02 · 排版九档角色（TYPOGRAPHY · 11PX FLOOR）",
                cx,
            ))
            .child(
                v_flex()
                    .gap(tokens.spacing.sm)
                    .bg(c.slab)
                    .border_1()
                    .border_color(c.line)
                    .rounded(tokens.radius.md)
                    .p(tokens.spacing.lg)
                    .children(rows.into_iter().map(|(label, role, color, sample)| {
                        h_flex()
                            .items_baseline()
                            .gap(tokens.spacing.lg)
                            .child(
                                div()
                                    .w(px_to_rems(136.0))
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .child(label),
                            )
                            .child(div().text_color(color).zp_text(role, &fonts).child(sample))
                    })),
            )
    }

    pub(super) fn render_controls_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let segments = vec![
            SegmentItem::new("all", "全部").count(12),
            SegmentItem::new("mcp", "MCP").count(6),
            SegmentItem::new("skills", "Skills")
                .count(4)
                .status_dot(StatusTone::Warn),
            SegmentItem::new("cli", "CLI")
                .count(2)
                .status_dot(StatusTone::Err),
        ];
        let effort_segments = vec![
            SegmentItem::new("low", "低"),
            SegmentItem::new("mid", "中"),
            SegmentItem::new("high", "高"),
        ];

        v_flex()
            .gap(tokens.spacing.md)
            .child(Self::render_section_title(
                "03 · 按钮、输入框与分段下划线（BUTTONS / INPUTS / SEGMENTED）",
                cx,
            ))
            .child(
                h_flex()
                    .flex_wrap()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(ZpButton::new("btn-default").label("刷新配额"))
                    .child(ZpButton::new("btn-primary").primary().label("应用配置变更"))
                    .child(ZpButton::new("btn-ghost").ghost().label("清除筛选"))
                    .child(
                        ZpButton::new("btn-danger")
                            .danger()
                            .fixed_width(px(116.0))
                            .confirm_pending(self.danger_confirm_pending)
                            .label(if self.danger_confirm_pending {
                                "确认移除"
                            } else {
                                "移除供应商"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.danger_confirm_pending = !this.danger_confirm_pending;
                                cx.notify();
                            })),
                    )
                    .child(ZpButton::new("btn-small").small().label("测试连通"))
                    .child(
                        ZpButton::new("btn-icon")
                            .icon_only()
                            .icon(IconName::Settings)
                            .tooltip("系统设置"),
                    )
                    .child(
                        ZpButton::new("btn-primary-disabled")
                            .primary()
                            .disabled(true)
                            .label("禁用主按钮"),
                    )
                    .child(
                        ZpButton::new("btn-default-disabled")
                            .disabled(true)
                            .label("禁用默认"),
                    ),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .items_center()
                    .gap(tokens.spacing.lg)
                    .child(
                        div()
                            .w(px_to_rems(260.0))
                            .child(ZpInput::new("gallery-std-input", &self.standard_input)),
                    )
                    .child(
                        SegmentedUnderline::new(
                            "gallery-seg",
                            segments,
                            self.active_segment.clone(),
                        )
                        .on_select(cx.listener(
                            |this, id: &SharedString, _, cx| {
                                this.active_segment = id.clone();
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        SegmentedUnderline::new(
                            "gallery-effort-seg",
                            effort_segments,
                            self.active_effort.clone(),
                        )
                        .on_select(cx.listener(
                            |this, id: &SharedString, _, cx| {
                                this.active_effort = id.clone();
                                cx.notify();
                            },
                        )),
                    ),
            )
    }

    pub(super) fn render_list_and_meter_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let agent_strip_items = vec![
            AgentChip::new("claude-code", "CC", "Claude Code", AgentChipState::Assigned)
                .icon_path(icons::agent_icon_path("claude-code")),
            AgentChip::new("codex", "CX", "Codex", AgentChipState::PendingWrite)
                .icon_path(icons::agent_icon_path("codex")),
            AgentChip::new("cursor", "CR", "Cursor", AgentChipState::Unassigned)
                .icon_path(icons::agent_icon_path("cursor")),
            AgentChip::new(
                "gemini-cli",
                "GC",
                "Gemini CLI",
                AgentChipState::PendingRemove,
            )
            .icon_path(icons::agent_icon_path("gemini-cli")),
            AgentChip::new(
                "zed",
                "ZD",
                "Zed",
                AgentChipState::Unsupported(SharedString::from("Zed 没有 Skills 机制")),
            )
            .icon_path(icons::agent_icon_path("zed")),
        ];
        let readonly_agents = vec![
            AgentChip::new("claude-code", "CC", "Claude Code", AgentChipState::Assigned)
                .icon_path(icons::agent_icon_path("claude-code")),
            AgentChip::new("codex", "CX", "Codex", AgentChipState::Assigned)
                .icon_path(icons::agent_icon_path("codex")),
        ];

        v_flex()
            .gap(tokens.spacing.md)
            .child(Self::render_section_title(
                "04 · 列表行、计量竖条与 AGENT 条（LIST ROW / METER / AGENT STRIP）",
                cx,
            ))
            .child(
                v_flex()
                    .border_t_1()
                    .border_color(c.line)
                    .child(
                        ListRow::new("row-normal", "Anthropic 官方池")
                            .leading_icon_path(icons::provider_icon_path("anthropic"))
                            .subtitle("api.anthropic.com")
                            .selected(self.selected_row.as_deref() == Some("row-normal"))
                            .middle(
                                h_flex()
                                    .items_center()
                                    .gap(tokens.spacing.lg)
                                    .child(
                                        MeterSegments::new(
                                            "meter-large-normal",
                                            vec![
                                                KeySegmentState::Active,
                                                KeySegmentState::Standby,
                                                KeySegmentState::Standby,
                                                KeySegmentState::Disabled,
                                            ],
                                        )
                                        .large()
                                        .summary("3/4"),
                                    )
                                    .child(AgentStrip::new(
                                        "gallery-readonly-agents",
                                        readonly_agents,
                                    )),
                            )
                            .trailing(
                                VernierScaleView::new("vernier-row-normal", 0.78).readout("78%"),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.selected_row = Some(SharedString::from("row-normal"));
                                this.drawer_open = true;
                                cx.notify();
                            })),
                    )
                    .child(
                        ListRow::new("row-selected", "ZenMux 备用池")
                            .leading_icon_path(icons::provider_icon_path("zenmux"))
                            .subtitle("zenmux.ai/api/v1")
                            .selected(self.selected_row.as_deref() == Some("row-selected"))
                            .middle(
                                MeterSegments::new(
                                    "meter-large-warn",
                                    vec![
                                        KeySegmentState::RateLimited,
                                        KeySegmentState::Active,
                                        KeySegmentState::Error,
                                    ],
                                )
                                .large()
                                .summary("429"),
                            )
                            .trailing(
                                VernierScaleView::new("vernier-row-warn", 0.32).readout("32%"),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.selected_row = Some(SharedString::from("row-selected"));
                                this.drawer_open = true;
                                cx.notify();
                            })),
                    )
                    .child(
                        ListRow::new("row-unused", "OpenRouter 归档池")
                            .leading_icon_path(icons::provider_icon_path("openrouter"))
                            .subtitle_sans("未分配任何激活 Agent")
                            .unused(true)
                            .show_unused_tag(true)
                            .selected(self.selected_row.as_deref() == Some("row-unused"))
                            .middle(
                                MeterSegments::new(
                                    "meter-small-unused",
                                    vec![KeySegmentState::Disabled, KeySegmentState::Disabled],
                                )
                                .small()
                                .summary("0/2"),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.selected_row = Some(SharedString::from("row-unused"));
                                this.drawer_open = true;
                                cx.notify();
                            })),
                    )
                    .child(
                        ListRow::new("row-capability", "github-mcp")
                            .leading_icon_path(icons::tool_icon_path("github", false, false))
                            .subtitle("https://api.githubcopilot.com/mcp/")
                            .middle(
                                AgentStrip::new("gallery-agent-strip", agent_strip_items)
                                    .on_toggle(cx.listener(|this, id: &SharedString, _, cx| {
                                        this.toast_message = Some((
                                            SharedString::from(format!("已切换 {id} 分配状态")),
                                            StatusTone::Neutral,
                                        ));
                                        cx.notify();
                                    })),
                            )
                            .trailing(
                                div()
                                    .text_color(c.warn_fg)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child("2 处"),
                            ),
                    ),
            )
    }

    pub(super) fn render_grid_vernier_diff_section(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        v_flex()
            .gap(tokens.spacing.md)
            .child(Self::render_section_title(
                "05 · 勾选框网格、游标刻度尺、DIFF 与提示条",
                cx,
            ))
            .child(
                h_flex()
                    .items_start()
                    .gap(tokens.spacing.xl)
                    .child(
                        v_flex()
                            .flex_1()
                            .border_t_1()
                            .border_color(c.line)
                            .child(
                                CheckboxGridCell::new(
                                    "grid-tool-0",
                                    "filesystem-mcp",
                                    self.checked_tools[0],
                                )
                                .icon(IconName::Folder)
                                .load_mode("常驻")
                                .trailing_meta("14ms")
                                .on_toggle(cx.listener(|this, _, _, cx| {
                                    this.checked_tools[0] = !this.checked_tools[0];
                                    cx.notify();
                                })),
                            )
                            .child(
                                CheckboxGridCell::new(
                                    "grid-tool-1",
                                    "postgres-mcp",
                                    self.checked_tools[1],
                                )
                                .icon_path(icons::tool_icon_path("postgres-mcp", false, false))
                                .load_mode("按需")
                                .trailing_meta("9ms")
                                .pending_sync(true)
                                .on_toggle(cx.listener(|this, _, _, cx| {
                                    this.checked_tools[1] = !this.checked_tools[1];
                                    cx.notify();
                                })),
                            )
                            .child(
                                CheckboxGridCell::new("grid-tool-2", "code-review-skill", false)
                                    .icon_path(icons::tool_icon_path(
                                        "code-review-skill",
                                        true,
                                        false,
                                    ))
                                    .trailing_meta("Skill")
                                    .unsupported_reason("Zed 没有 Skills 机制"),
                            )
                            .child(
                                h_flex()
                                    .h(tokens.height.dense_row)
                                    .px(tokens.spacing.xl)
                                    .items_center()
                                    .gap(tokens.spacing.sm)
                                    .border_b_1()
                                    .border_color(c.line)
                                    .child(
                                        ZpCheckbox::new(
                                            "gallery-standalone-cb",
                                            self.standalone_checked,
                                        )
                                        .on_toggle(cx.listener(|this, _, _, cx| {
                                            this.standalone_checked = !this.standalone_checked;
                                            cx.notify();
                                        })),
                                    )
                                    .child(
                                        div()
                                            .text_color(c.ink_2)
                                            .zp_text(tokens.typography.control, &fonts)
                                            .child(
                                                "独立 ZpCheckbox（支持 Tab + Space/Enter 与 0.84 按压缩放）",
                                            ),
                                    ),
                            ),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .gap(tokens.spacing.md)
                            .child(
                                h_flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_color(c.ink_3)
                                            .zp_text(tokens.typography.label, &fonts)
                                            .child("天体仪 TPS（live）"),
                                    )
                                    .child(
                                        VernierScaleView::new("vernier-live", 0.64)
                                            .tone(VernierTone::Live)
                                            .readout("142 TPS"),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_color(c.ink_3)
                                            .zp_text(tokens.typography.label, &fonts)
                                            .child("配额充足（ink）"),
                                    )
                                    .child(
                                        VernierScaleView::new("vernier-ok", 0.82).readout("82%"),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_color(c.ink_3)
                                            .zp_text(tokens.typography.label, &fonts)
                                            .child("配额偏低（warn < 45%）"),
                                    )
                                    .child(
                                        VernierScaleView::new("vernier-low", 0.28).readout("28%"),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_color(c.ink_3)
                                            .zp_text(tokens.typography.label, &fonts)
                                            .child("未接管 / 0 流量（0 点亮）"),
                                    )
                                    .child(
                                        VernierScaleView::inactive("vernier-idle").readout("—"),
                                    ),
                            )
                            // Diff 行样例
                            .child(
                                v_flex()
                                    .rounded(tokens.radius.sm)
                                    .border_1()
                                    .border_color(c.line)
                                    .overflow_hidden()
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .child(
                                        div()
                                            .px(tokens.spacing.sm)
                                            .py(tokens.spacing.xs)
                                            .bg(c.diff_del_bg)
                                            .text_color(c.diff_del_fg)
                                            .child("- \"baseUrl\": \"https://api.anthropic.com\""),
                                    )
                                    .child(
                                        div()
                                            .px(tokens.spacing.sm)
                                            .py(tokens.spacing.xs)
                                            .bg(c.diff_add_bg)
                                            .text_color(c.diff_add_fg)
                                            .child("+ \"baseUrl\": \"http://127.0.0.1:3625/v1\""),
                                    ),
                            )
                            // Toast 预览
                            .when_some(self.toast_message.clone(), |this, (msg, tone)| {
                                this.child(
                                    h_flex().child(Toast::new("gallery-toast", msg).tone(tone)),
                                )
                            }),
                    ),
            )
    }

    pub(super) fn render_overflow_fade_switch_section(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        v_flex()
            .gap(tokens.spacing.md)
            .child(Self::render_section_title(
                "06 · 溢出感知提示、边缘渐隐与开关（OVERFLOW TOOLTIP / SCROLL EDGE FADE / SWITCH）",
                cx,
            ))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(tokens.spacing.lg)
                    .bg(c.slab)
                    .border_1()
                    .border_color(c.line)
                    .rounded(tokens.radius.md)
                    .px(tokens.spacing.lg)
                    .py(tokens.spacing.md)
                    .child(
                        v_flex()
                            .w(px_to_rems(220.0))
                            .flex_shrink_0()
                            .gap(tokens.spacing.xs)
                            .child(
                                OverflowTooltipText::new(
                                    "gallery-overflow-short",
                                    strip_model_display_noise(
                                        "anthropic/claude-sonnet-4-6-20250929",
                                        Some("anthropic"),
                                    ),
                                )
                                .full_text("anthropic/claude-sonnet-4-6-20250929")
                                .role(tokens.typography.mono)
                                .color(c.ink),
                            )
                            .child(
                                OverflowTooltipText::new(
                                    "gallery-overflow-path",
                                    smart_truncate_path("~/.config/opencode/opencode.json", 24),
                                )
                                .full_text("~/.config/opencode/opencode.json")
                                .role(tokens.typography.mono)
                                .color(c.ink_3),
                            )
                            .child(
                                div()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .zp_tabular_nums()
                                    .child(format!(
                                        "{} / {}",
                                        compact_latency_ms(38),
                                        compact_latency_ms(12_500),
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .h(tokens.height.control)
                            .child(
                                h_flex()
                                    .id("gallery-edge-fade-strip")
                                    .size_full()
                                    .items_center()
                                    .gap(tokens.spacing.sm)
                                    .overflow_x_scroll()
                                    .track_scroll(&self.edge_fade_scroll)
                                    .children(
                                        [
                                            "opencode.json",
                                            "claude/settings.json",
                                            "codex/config.toml",
                                            "zed/settings.json",
                                            "skills/rust-review",
                                            "skills/verify-test",
                                            "skills/docstrata",
                                        ]
                                        .into_iter()
                                        .map(|label| {
                                            div()
                                                .flex_shrink_0()
                                                .px(tokens.spacing.sm)
                                                .py(tokens.spacing.xxs)
                                                .rounded(tokens.radius.sm)
                                                .bg(c.bench)
                                                .border_1()
                                                .border_color(c.line)
                                                .text_color(c.ink_2)
                                                .zp_text(tokens.typography.mono, &fonts)
                                                .child(label)
                                        }),
                                    ),
                            )
                            .child(
                                ScrollEdgeFade::horizontal(c.slab)
                                    .id("gallery-edge-fade-overlay")
                                    .from_scroll_handle(&self.edge_fade_scroll)
                                    .show_end(true),
                            ),
                    )
                    .child(
                        Switch::new("gallery-kit-switch")
                            .small()
                            .checked(self.switch_enabled)
                            .label("自动故障转移")
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.switch_enabled = *checked;
                                cx.notify();
                            })),
                    ),
            )
    }
}
