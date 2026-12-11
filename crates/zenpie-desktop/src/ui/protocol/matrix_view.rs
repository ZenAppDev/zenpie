//! Inline `4×4` interface format compatibility workspace (`接口格式兼容 (4×4)` tab on `PageId::Routing`).
//!
//! Renders the live `4×4` format compatibility matrix, copyable AI endpoint URLs, compatibility
//! mode switch, non-chat direct-forwarding endpoints, `curl`/SDK snippets, and core engine switcher
//! directly inline — zero nested detail modals.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Icon, IconName};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use zenpie_api::{ProtocolConfig, ProtocolLossyMode, protocol_headers};

use super::snippets::render_inline_4x4_matrix;
use super::{
    GATEWAY_PROTOCOLS, PASSTHROUGH_GATEWAY_PROTOCOLS, ProtocolEngineState, ProtocolMatrixModel,
    ProtocolSnippetsView, build_gateway_endpoint_url, format_capability_summary,
    format_protocol_row_badge, format_runtime_stats, installed_protocol_plugins,
    normalize_gateway_base_url, protocol_spec, resolve_engine_state,
    summarize_configured_provider_protocols,
};
use crate::pages::Status;
use crate::plugins::{InstalledPluginRow, PluginHost};
use crate::session::Command;
use crate::shell::{PageId, PluginCategory, PluginSection};
use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, dot, metric_text, mono_chip, section_heading, status_pill, subtle_pill, text, tonal_section,
    weight,
};
use crate::ui::models::{RoutingSection, select_routing_section};
use crate::ui::motion::themed_segmented_tab_bar;
use crate::ui::state::LiveMatrix;

fn endpoint_list_protocols(matrix: &ProtocolMatrixModel) -> Vec<String> {
    if !matrix.protocols.is_empty() {
        matrix.protocols.clone()
    } else {
        GATEWAY_PROTOCOLS.iter().map(|s| (*s).to_string()).collect()
    }
}

impl ShellView {
    /// Jump directly to the inline `接口格式兼容 (4×4)` tab on `PageId::Routing` (called by
    /// `ui/settings/gateway.rs` without spawning a modal sheet).
    pub(in crate::ui) fn open_protocol_details(
        &self,
        _live: &LiveMatrix,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        select_routing_section(RoutingSection::Protocol, cx);
        cx.spawn(async move |this, cx| {
            let _ = this.update(cx, |shell, cx| {
                shell.goto(PageId::Routing);
                cx.notify();
            });
        })
        .detach();
    }

    fn protocol_snippets_view(
        &self,
        base_url: &str,
        cx: &mut Context<Self>,
    ) -> Entity<ProtocolSnippetsView> {
        let palette = *self.palette();
        if let Some(existing) = self.models_ui.borrow().protocol_snippets_view.clone() {
            existing.update(cx, |view, cx| {
                if view.sync(palette, base_url) {
                    cx.notify();
                }
            });
            return existing;
        }
        let shell = cx.entity().downgrade();
        let base = base_url.to_string();
        let created = cx.new(|_| ProtocolSnippetsView::new(shell, palette, base));
        self.models_ui.borrow_mut().protocol_snippets_view = Some(created.clone());
        created
    }

    /// Full inline `接口格式兼容 (4×4)` workspace rendered inside `PageId::Routing`.
    pub(in crate::ui) fn protocol_translation_section(
        &self,
        live: &LiveMatrix,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let cfg = live.protocol.config.clone();
        let connected = live.overview.is_some();
        let base_url = live
            .overview
            .as_ref()
            .map(|ov| normalize_gateway_base_url(&ov.status.inference_addr))
            .unwrap_or_else(|| normalize_gateway_base_url(&live.local_inference_url));
        let installed = live
            .local_plugins
            .as_ref()
            .map(|lp| lp.installed.as_slice())
            .unwrap_or(&[]);
        let ext_plugins: Vec<InstalledPluginRow> = installed_protocol_plugins(installed)
            .into_iter()
            .cloned()
            .collect();

        let state = resolve_engine_state(&live.protocol, installed, connected);
        let matrix = ProtocolMatrixModel::from_capabilities(live.protocol.capabilities.as_ref());
        let cap_summary = format_capability_summary(&state, &matrix);
        let stats_note = format_runtime_stats(&live.protocol, state.is_active());
        let provider_context = summarize_configured_provider_protocols(
            &live.provider_capabilities,
            &live.keypools,
            &matrix.protocols,
        );

        let max_instances = if live.protocol.max_instances > 0 {
            live.protocol.max_instances
        } else {
            cfg.max_instances
        };

        let stat_cell = |idx: usize, label: &str, value: String, note: String| {
            div()
                .flex_1()
                .min_w_0()
                .px(px(14.))
                .when(idx > 0, |d| d.border_l_1().border_color(c(p.hairline)))
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(text(type_scale::SUB, p.text_secondary, label.to_string()))
                .child(metric_text(p.text_primary, value))
                .child(text(type_scale::SUB, p.text_tertiary, note))
        };

        // 1. Engine overview & telemetry strip
        let mut overview_card = tonal_section(p)
            .p(px(16.))
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(dot(p, state.status()))
                            .child(
                                text(type_scale::BODY, p.text_primary, state.engine_title())
                                    .font_weight(weight(600)),
                            )
                            .child(status_pill(p, state.status(), state.pill_label()))
                            .child(text(type_scale::SUB, p.text_secondary, cap_summary)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(text(type_scale::SUB, p.text_secondary, stats_note))
                            .when_some(live.protocol.generation, |d, generation| {
                                d.child(subtle_pill(p, format!("配置版本 #{generation}")))
                            }),
                    ),
            )
            .child(
                div()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .items_stretch()
                    .child(stat_cell(
                        0,
                        "累计转换请求",
                        live.protocol.translations_ok.to_string(),
                        if live.protocol.translations_failed > 0 {
                            format!("失败 {} 次", live.protocol.translations_failed)
                        } else {
                            "不同格式自动互转次数".into()
                        },
                    ))
                    .child(stat_cell(
                        1,
                        "当前活跃流",
                        live.protocol.active_streams.to_string(),
                        format!("并发上限 {max_instances}"),
                    ))
                    .child(stat_cell(
                        2,
                        "不兼容参数处理",
                        if cfg.lossy_mode == ProtocolLossyMode::Strict {
                            "严格校验".into()
                        } else {
                            "尽量兼容".into()
                        },
                        if matrix.supports_strict {
                            "支持双档切换".into()
                        } else {
                            "仅支持尽量兼容".into()
                        },
                    )),
            );

        if let ProtocolEngineState::ExternalDisabled { ref installed_ids } = state {
            let first_id = installed_ids.first().cloned();
            let mut warn_actions = div().flex_none().flex().items_center().gap(px(6.));
            if let Some(pid) = first_id {
                warn_actions = warn_actions.child(
                    Button::new("proto-enable-ext")
                        .label("启用组件")
                        .primary()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &this.live {
                                let _ = live.tx.send(Command::SwitchExclusive {
                                    id: pid.clone(),
                                    slot: "protocol".into(),
                                    host: PluginHost::Gateway,
                                });
                            }
                            cx.notify();
                        })),
                );
            }
            warn_actions = warn_actions.child(
                Button::new("proto-manage-ext")
                    .label("核心组件管理")
                    .outline()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_plugins(PluginSection::Installed, PluginCategory::Core, cx);
                    })),
            );
            overview_card = overview_card.child(
                div()
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(size::CARD_RADIUS))
                    .bg(c(p.warn_soft))
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Icon::new(IconName::TriangleAlert)
                                    .size(px(15.))
                                    .text_color(c(p.warn)),
                            )
                            .child(text(
                                type_scale::SUB,
                                p.text_primary,
                                format!(
                                    "已安装外部格式转换组件（{}）但当前未启用；启用该组件或卸载后自动恢复内置 4 格式引擎。",
                                    installed_ids.join("、")
                                ),
                            )),
                    )
                    .child(warn_actions),
            );
        }

        // 2. Inline 4×4 matrix
        let matrix_block = render_inline_4x4_matrix(p, &state, &matrix);

        // 3. Copyable local AI endpoint URLs
        let endpoints_block =
            self.render_protocol_endpoints_block(&base_url, &state, &matrix, provider_context, cx);

        // 4. Inline curl / SDK snippet tabs
        let snippets_view = self.protocol_snippets_view(&base_url, cx);

        // 5 & 6. Compatibility mode switch + Non-chat direct-forwarding endpoints
        let compat_block = self.render_protocol_compat_block(&cfg, &state, &matrix, cx);
        let passthrough_block = self.render_protocol_passthrough_block(&base_url, cx);

        // 7. Core format component slot card
        let slot_block = self.render_protocol_slot_block(&state, &ext_plugins, cx);

        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(overview_card)
            .child(matrix_block)
            .child(endpoints_block)
            .child(snippets_view)
            .child(compat_block)
            .child(passthrough_block)
            .child(slot_block)
    }

    #[inline(never)]
    fn render_protocol_endpoints_block(
        &self,
        base_url: &str,
        state: &ProtocolEngineState,
        matrix: &ProtocolMatrixModel,
        provider_context: String,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let display_protos = endpoint_list_protocols(matrix);
        let mut endpoint_rows = tonal_section(p).overflow_hidden();
        for (idx, proto_id) in display_protos.iter().enumerate() {
            let spec = protocol_spec(proto_id);
            let full_url = build_gateway_endpoint_url(base_url, proto_id);
            let copy_notice = format!("已复制 {} 接口地址", spec.label);
            let row_badge = format_protocol_row_badge(matrix, proto_id, state.is_active());
            let mut row = div()
                .px(px(14.))
                .py(px(10.))
                .when(idx > 0, |d| d.border_t_1().border_color(c(p.hairline)))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(
                    div()
                        .debug_selector(move || format!("protocol-ep-left-{idx}"))
                        .w(px(164.))
                        .flex_none()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            text(type_scale::BODY, p.text_primary, spec.label)
                                .font_weight(weight(600)),
                        )
                        .child(text(type_scale::SUB, p.text_tertiary, row_badge)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap(px(6.))
                                .child(mono_chip(p, spec.method_path, cx)),
                        )
                        .child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            format!("{} · {}", spec.typical_clients, spec.usage_note),
                        )),
                );
            if let Some(url) = full_url {
                row = row.child(
                    div()
                        .debug_selector(move || format!("protocol-ep-copy-{idx}"))
                        .w(px(104.))
                        .flex_none()
                        .flex()
                        .justify_end()
                        .child(
                            Button::new(SharedString::from(format!("proto-copy-ep-{proto_id}")))
                                .label("复制地址")
                                .icon(IconName::Copy)
                                .ghost()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
                                    if let Some(live) = &mut this.live {
                                        live.message = Some(copy_notice.clone());
                                    }
                                    cx.notify();
                                })),
                        ),
                );
            }
            endpoint_rows = endpoint_rows.child(row);
        }

        let base_copy = base_url.to_string();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(section_heading(
                p,
                IconName::Globe,
                "AI 接口地址与一键复制",
                Some(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            Button::new("proto-copy-base")
                                .label("复制 AI 接口根地址")
                                .icon(IconName::Copy)
                                .outline()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        base_copy.clone(),
                                    ));
                                    if let Some(live) = &mut this.live {
                                        live.message = Some("已复制 AI 接口根地址".into());
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("proto-goto-agents")
                                .label("AI 工具同步")
                                .ghost()
                                .compact()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.goto(PageId::Agents);
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("proto-goto-gateway")
                                .label("AI 调用密钥")
                                .ghost()
                                .compact()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.goto(PageId::Gateway);
                                    cx.notify();
                                })),
                        )
                        .into_any_element(),
                ),
            ))
            .child(endpoint_rows)
            .child(text(type_scale::SUB, p.text_secondary, provider_context))
    }

    #[inline(never)]
    fn render_protocol_compat_block(
        &self,
        cfg: &ProtocolConfig,
        state: &ProtocolEngineState,
        matrix: &ProtocolMatrixModel,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let is_strict = cfg.lossy_mode == ProtocolLossyMode::Strict;
        let strict_supported = !state.is_active() || matrix.supports_strict;
        let shell_for_mode = cx.entity().downgrade();
        let cfg_for_seg = cfg.clone();
        let mode_ctrl: AnyElement = if strict_supported {
            themed_segmented_tab_bar(
                "proto-compat-mode-seg",
                ["尽量兼容", "严格校验"],
                usize::from(is_strict),
                true,
                p,
                move |&idx, _window, cx| {
                    if let Some(shell) = shell_for_mode.upgrade() {
                        let next_cfg = ProtocolConfig {
                            lossy_mode: if idx == 1 {
                                ProtocolLossyMode::Strict
                            } else {
                                ProtocolLossyMode::BestEffort
                            },
                            ..cfg_for_seg.clone()
                        };
                        shell.update(cx, |this, cx| {
                            if let Some(live) = &this.live {
                                let _ = live.tx.send(Command::SaveProtocol(next_cfg));
                            }
                            cx.notify();
                        });
                    }
                },
            )
            .into_any_element()
        } else {
            subtle_pill(p, "当前组件仅支持尽量兼容").into_any_element()
        };

        let cfg_for_warn = cfg.clone();
        let warn_switch = Switch::new("proto-warn-header-switch")
            .checked(cfg.expose_warning_header)
            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                if let Some(live) = &this.live {
                    let _ = live.tx.send(Command::SaveProtocol(ProtocolConfig {
                        expose_warning_header: *checked,
                        ..cfg_for_warn.clone()
                    }));
                }
                cx.notify();
            }));

        tonal_section(p)
            .p(px(16.))
            .gap(px(12.))
            .child(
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
                                text(type_scale::BODY, p.text_primary, "参数不兼容时的处理")
                                    .font_weight(weight(600)),
                            )
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "尽量兼容会自动忽略目标格式不支持的专属参数（如 cache_control、logprobs、seed）以保证正常回复；严格校验则直接返回 400 错误。",
                            )),
                    )
                    .child(mode_ctrl),
            )
            .child(
                div()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                text(type_scale::BODY, p.text_primary, "在响应头附带转换提示")
                                    .font_weight(weight(500)),
                            )
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                format!(
                                    "发生参数忽略或降级时，在响应头附加 {} 方便排查（同时记录在请求记录中）。",
                                    protocol_headers::TRANSLATION_WARNINGS
                                ),
                            )),
                    )
                    .child(warn_switch),
            )
    }

    #[inline(never)]
    fn render_protocol_passthrough_block(&self, base_url: &str, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        let mut passthrough_rows = tonal_section(p).overflow_hidden();
        for (idx, proto_id) in PASSTHROUGH_GATEWAY_PROTOCOLS.iter().enumerate() {
            let spec = protocol_spec(proto_id);
            let full_url = build_gateway_endpoint_url(base_url, proto_id);
            let copy_notice = format!("已复制 {} 接口地址", spec.label);
            let mut row = div()
                .px(px(14.))
                .py(px(10.))
                .when(idx > 0, |d| d.border_t_1().border_color(c(p.hairline)))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(
                    div()
                        .debug_selector(move || format!("protocol-pass-left-{idx}"))
                        .w(px(164.))
                        .flex_none()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(px(2.))
                        .child(
                            text(type_scale::BODY, p.text_primary, spec.label)
                                .font_weight(weight(600)),
                        )
                        .child(subtle_pill(p, "按原格式直转")),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap(px(6.))
                                .child(mono_chip(p, spec.method_path, cx)),
                        )
                        .child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            format!("{} · {}", spec.typical_clients, spec.usage_note),
                        )),
                );
            if let Some(url) = full_url {
                row = row.child(
                    div()
                        .debug_selector(move || format!("protocol-pass-copy-{idx}"))
                        .w(px(104.))
                        .flex_none()
                        .flex()
                        .justify_end()
                        .child(
                            Button::new(SharedString::from(format!("proto-copy-pass-{proto_id}")))
                                .label("复制地址")
                                .icon(IconName::Copy)
                                .ghost()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
                                    if let Some(live) = &mut this.live {
                                        live.message = Some(copy_notice.clone());
                                    }
                                    cx.notify();
                                })),
                        ),
                );
            }
            passthrough_rows = passthrough_rows.child(row);
        }
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(section_heading(
                p,
                IconName::Network,
                "向量与重排接口 · 按原格式直接转发（不参与对话格式互转）",
                None,
            ))
            .child(passthrough_rows)
            .child(text(
                type_scale::SUB,
                p.text_secondary,
                "共用同一把 AI 调用密钥，支持多密钥轮换、故障自动切换与转发至远程服务器；同步 AI 编程工具时会自动过滤这类非对话模型。",
            ))
    }

    #[inline(never)]
    fn render_protocol_slot_block(
        &self,
        state: &ProtocolEngineState,
        ext_plugins: &[InstalledPluginRow],
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let mut slot_card = tonal_section(p).p(px(16.)).gap(px(10.)).child(text(
            type_scale::SUB,
            p.text_secondary,
            "接口格式转换为核心组件（同时仅启用一个）：安装外部转换插件后将自动接管；卸载后即恢复内置转换引擎。",
        ));
        if ext_plugins.is_empty() {
            slot_card = slot_card.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(10.))
                    .child(
                        text(
                            type_scale::BODY,
                            p.text_primary,
                            "当前使用内置 4 格式转换引擎（开箱即用）",
                        )
                        .font_weight(weight(500)),
                    )
                    .child(
                        Button::new("proto-open-core-marketplace")
                            .label("去插件市场查看核心组件")
                            .outline()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_plugins(
                                    PluginSection::Marketplace,
                                    PluginCategory::Core,
                                    cx,
                                );
                            })),
                    ),
            );
        } else {
            for plugin in ext_plugins {
                let is_active = matches!(
                    state,
                    ProtocolEngineState::PluginActive { plugin_id, .. } if plugin_id == &plugin.id
                );
                let label = if plugin.name.trim().is_empty() {
                    plugin.id.clone()
                } else {
                    plugin.name.clone()
                };
                let pid_act = plugin.id.clone();
                let pid_dis = plugin.id.clone();
                slot_card = slot_card.child(
                    div()
                        .pt(px(8.))
                        .border_t_1()
                        .border_color(c(p.hairline))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(dot(p, if is_active { Status::Ok } else { Status::Idle }))
                                .child(
                                    text(type_scale::BODY, p.text_primary, label)
                                        .font_weight(weight(500)),
                                )
                                .child(mono_chip(p, format!("v{}", plugin.version), cx))
                                .child(status_pill(
                                    p,
                                    if is_active { Status::Ok } else { Status::Idle },
                                    if is_active {
                                        "当前启用"
                                    } else {
                                        "未启用"
                                    },
                                )),
                        )
                        .child(if is_active {
                            Button::new(SharedString::from(format!("proto-slot-off-{}", plugin.id)))
                                .label("停用")
                                .outline()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &this.live {
                                        let _ = live.tx.send(Command::SetPluginEnabled {
                                            id: pid_dis.clone(),
                                            host: PluginHost::Gateway,
                                            enabled: false,
                                        });
                                    }
                                    cx.notify();
                                }))
                        } else {
                            Button::new(SharedString::from(format!("proto-slot-on-{}", plugin.id)))
                                .label("切换启用")
                                .primary()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &this.live {
                                        let _ = live.tx.send(Command::SwitchExclusive {
                                            id: pid_act.clone(),
                                            slot: "protocol".into(),
                                            host: PluginHost::Gateway,
                                        });
                                    }
                                    cx.notify();
                                }))
                        }),
                );
            }
            slot_card = slot_card.child(
                div().flex().justify_end().child(
                    Button::new("proto-open-core-installed")
                        .label("在插件管理中查看核心组件")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_plugins(PluginSection::Installed, PluginCategory::Core, cx);
                        })),
                ),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(section_heading(
                p,
                IconName::GalleryVerticalEnd,
                "当前格式转换组件",
                None,
            ))
            .child(slot_card)
    }
}
