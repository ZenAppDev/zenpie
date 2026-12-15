//! 本地服务与密钥页（`PageId::Gateway`）：
//! 精简页头 + 3 分段工作区（密钥与访问规则 / 快速接入代码 / 请求处理与统计）
//! 与右侧密钥/访问规则表单抽屉。

use std::collections::BTreeSet;

use cpui::{Key, Ui};
use cpui_icons::IconName;

use super::gateway_quickstart::GatewayQuickStartState;
use super::sheets_keys::{KeysZonesRenderCtx, KeysZonesSheetsState, render_keys_zones_sheets};
use super::{network_zone_text, normalize_http_url};
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, c_alpha, drawer_header_bar, floating_page_drawer_sized, hairline_h, label, mask_account,
    mono_text, padded_page, page_header_bar, page_header_bar_with_title_slot, pointer_on_hover,
    scroll_column, state_layer_hover, status_pill, subtle_pill, tonal_section, weight,
};
use crate::ui::protocol::{
    ProtocolAction, ProtocolMatrixModel, format_capability_summary, installed_protocol_plugins,
    render_protocol_engine_drawer_body, resolve_engine_state,
};

const GATEWAY_LOCAL_STATE_KEY: &str = "settings-gateway-page-state";

#[cfg(test)]
#[derive(Debug, Clone, Default)]
pub(super) struct GatewayLayoutProbe {
    pub(super) active_tab: GatewayTab,
    pub(super) tab_rects: [Option<cpui::Rect>; 3],
    pub(super) endpoint_strip_rect: Option<cpui::Rect>,
    pub(super) endpoint_identity_rect: Option<cpui::Rect>,
    pub(super) endpoint_addrs_rect: Option<cpui::Rect>,
    pub(super) zone_rules_card_rect: Option<cpui::Rect>,
    pub(super) admin_keys_card_rect: Option<cpui::Rect>,
    pub(super) admin_row_left_rect: Option<cpui::Rect>,
    pub(super) admin_row_right_rect: Option<cpui::Rect>,
    pub(super) quickstart_card_rect: Option<cpui::Rect>,
    pub(super) matrix_card_rect: Option<cpui::Rect>,
    pub(super) policy_card_rect: Option<cpui::Rect>,
}

#[cfg(test)]
std::thread_local! {
    pub(super) static LAST_GATEWAY_PROBE: std::cell::RefCell<GatewayLayoutProbe> =
        std::cell::RefCell::new(GatewayLayoutProbe::default());
}

/// 三个页面级任务导向工作区 Tab。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(in crate::ui) enum GatewayTab {
    /// Tab 1：独立接口地址条 + 一次性新密钥横幅 + AI 调用密钥表 + 访问范围规则 & 管理密钥。
    #[default]
    KeysAndRules,
    /// Tab 2：协议引擎状态条 + 统一端点与调用示例主从工作区 + 4×4 协议兼容矩阵与兼容策略。
    QuickStart,
    /// Tab 3：请求链路拓扑条 + 请求处理插件排序/策略/开关 + 用量统计插件状态与立即保存。
    Pipeline,
}

#[derive(Debug, Default)]
struct GatewayPageState {
    sheets: KeysZonesSheetsState,
    quickstart: GatewayQuickStartState,
    expanded_middlewares: BTreeSet<String>,
}

struct GatewayInstanceMeta {
    instance_id: String,
    version: String,
    zone_label: &'static str,
    uptime_secs: u64,
    inference_url: String,
    admin_url: String,
}

pub(super) fn resolve_gateway_zone_label(
    is_remote: bool,
    overview_zone: Option<zenpie_api::NetworkZone>,
) -> &'static str {
    if is_remote {
        "远程"
    } else {
        overview_zone.map_or("本机", network_zone_text)
    }
}

fn format_version_tag(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "—".into()
    } else if trimmed.starts_with(['v', 'V']) {
        trimmed.to_string()
    } else {
        format!("v{trimmed}")
    }
}

fn format_uptime_compact(secs: u64) -> Option<String> {
    if secs == 0 {
        return None;
    }
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    if days > 0 {
        Some(format!("已运行 {days}d {hours}h"))
    } else if hours > 0 {
        Some(format!("已运行 {hours}h {mins:02}m"))
    } else if mins > 0 {
        Some(format!("已运行 {mins}m"))
    } else {
        Some(format!("已运行 {secs}s"))
    }
}

impl ShellView {
    /// 计算「网关服务与密钥」页当前真实可用内容区宽度（扣除侧栏与页面内边距）及字体缩放系数。
    pub(super) fn gateway_content_metrics(&self, ui: &Ui<'_>) -> (f32, f32) {
        let window_w = ui.window_size().0;
        let scale = self
            .live
            .as_ref()
            .map_or(1.0, |l| crate::tokens::clamp_text_scale(l.prefs.text_scale));
        if window_w <= 0.0 {
            return (1120.0, scale);
        }
        let sb = if self.sidebar_collapsed || crate::tokens::sidebar_collapsed(window_w) {
            size::SIDEBAR_COLLAPSED_W
        } else {
            size::SIDEBAR_W
        };
        let content_w =
            (window_w - sb - 10.0 - 2.0 * size::CONTENT_PAD.1).clamp(320.0, size::CONTENT_MAX_W);
        (content_w, scale)
    }

    /// Dedicated local service & keys page (`PageId::Gateway`).
    pub(in crate::ui) fn live_gateway_bridge(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        if self.live.is_none() {
            padded_page(ui).gap(16.0).children(|ui| {
                page_header_bar(
                    ui,
                    &p,
                    "网关服务与密钥",
                    Some("管理网关接口地址、AI 调用密钥、快速接入代码与请求处理"),
                    |_| {},
                );
                scroll_column(ui).gap(16.0).children(|ui| {
                    tonal_section(ui, &p).p(20.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "正在连接本地服务…");
                    });
                });
            });
            return;
        }

        let mut state: GatewayPageState = ui.local_mut(
            GATEWAY_LOCAL_STATE_KEY,
            GatewayPageState::default,
            std::mem::take,
        );

        let (
            tx,
            is_remote,
            zone_profiles,
            agents,
            instance_meta,
            safe_mode,
            active_conn,
            keys_rules_count,
            pipeline_count,
        ) = {
            let live = self.live.as_ref().expect("live checked above");
            let is_remote = !live.active_workspace.is_local();
            let (meta, sm) = match &live.overview {
                Some(ov) => (
                    GatewayInstanceMeta {
                        instance_id: ov.status.instance_id.clone(),
                        version: ov.status.version.clone(),
                        zone_label: resolve_gateway_zone_label(is_remote, Some(ov.status.zone)),
                        uptime_secs: ov.status.uptime_secs,
                        inference_url: normalize_http_url(&ov.status.inference_addr),
                        admin_url: normalize_http_url(&ov.status.admin_addr),
                    },
                    ov.status.safe_mode,
                ),
                None => (
                    GatewayInstanceMeta {
                        instance_id: String::new(),
                        version: String::new(),
                        zone_label: resolve_gateway_zone_label(is_remote, None),
                        uptime_secs: 0,
                        inference_url: normalize_http_url(&live.local_inference_url),
                        admin_url: "http://127.0.0.1:3626".to_string(),
                    },
                    false,
                ),
            };
            live.ensure_protocol_meta_loaded(&meta.inference_url);
            (
                Some(live.tx.clone()),
                is_remote,
                live.zone_profiles.clone(),
                live.agents.clone(),
                meta,
                sm,
                live.active_connection(),
                live.api_keys.len() + live.zone_profiles.len(),
                live.pipeline.middlewares.len() + live.pipeline.observers.len(),
            )
        };

        let status = active_conn.status();
        let status_label = active_conn.label();

        let mut restart_clicked = false;
        let mut stop_clicked = false;
        let mut copy_notice: Option<String> = None;
        let mut protocol_actions: Vec<ProtocolAction> = Vec::new();
        let reduce_motion = self.reduce_motion();
        let allow_escape = !self.palette_open
            && !self.remote_sheet_open
            && !self.models_ui.key_sheets.has_open_sheet();
        let protocol_drawer_open = self.gateway_tab == GatewayTab::QuickStart
            && self.models_ui.protocol_ui.matrix_drawer_open;

        ui.column().fill().overflow_hidden().children(|ui| {
            padded_page(ui).gap(14.0).children(|ui| {
                // 1. 精简页头：标题 + 内联状态胶囊 + 重启服务 / 停止服务两个 icon 按钮
                page_header_bar_with_title_slot(
                    ui,
                    &p,
                    "网关服务与密钥",
                    Some("支持多套 AI 协议自动互转，统一管理网关接口地址、调用密钥与请求处理"),
                    |ui| {
                        status_pill(ui, &p, status, status_label);
                    },
                    |ui| {
                        if !is_remote {
                            if ui
                                .button("重启服务")
                                .icon(IconName::Refresh)
                                .outline()
                                .icon_only()
                                .tooltip("重启本地服务")
                                .clicked()
                            {
                                restart_clicked = true;
                            }
                            if ui
                                .button("停止服务")
                                .icon(IconName::Power)
                                .danger()
                                .outline()
                                .icon_only()
                                .tooltip("停止本地服务（将断开网关监听）")
                                .clicked()
                            {
                                stop_clicked = true;
                            }
                        }
                    },
                );

                // 2. 页面级 3 分段下划线导航栏（紧跟页头）
                let (content_w, scale) = self.gateway_content_metrics(ui);
                let prev_tab = self.gateway_tab;
                render_gateway_tabs_bar(
                    ui,
                    &p,
                    &mut self.gateway_tab,
                    keys_rules_count,
                    pipeline_count,
                    content_w < 820.0 * scale,
                );
                if prev_tab == GatewayTab::QuickStart && self.gateway_tab != GatewayTab::QuickStart
                {
                    self.models_ui.protocol_ui.matrix_drawer_open = false;
                }

                // 3. 当前激活工作区滚动内容
                scroll_column(ui).gap(16.0).children(|ui| {
                    if safe_mode {
                        self.settings_safe_mode_banner(ui);
                    }

                    match self.gateway_tab {
                        GatewayTab::KeysAndRules => {
                            if let Some(msg) = self.gateway_endpoints_strip(ui, &instance_meta) {
                                copy_notice = Some(msg.into());
                            }
                            self.settings_keys_and_rules_workspace(ui, &mut state.sheets);
                        }
                        GatewayTab::QuickStart => {
                            self.gateway_quickstart_tab(
                                ui,
                                &instance_meta.inference_url,
                                &mut state.quickstart,
                                &mut protocol_actions,
                            );
                        }
                        GatewayTab::Pipeline => {
                            self.gateway_pipeline_tab(ui, &mut state.expanded_middlewares);
                        }
                    }
                });
            });

            render_keys_zones_sheets(
                ui,
                &p,
                &mut state.sheets,
                KeysZonesRenderCtx {
                    tx: tx.as_ref(),
                    zone_profiles: &zone_profiles,
                    agents: &agents,
                    reduce_motion,
                    allow_escape: allow_escape && !protocol_drawer_open,
                },
            );

            if protocol_drawer_open {
                if allow_escape && !state.sheets.has_open_sheet() && ui.take_key(Key::Escape) {
                    protocol_actions.push(ProtocolAction::CloseMatrixDrawer);
                } else if let Some(live) = self.live.as_ref() {
                    let installed = live
                        .local_plugins
                        .as_ref()
                        .map(|lp| lp.installed.as_slice())
                        .unwrap_or(&[]);
                    let ext_plugins: Vec<_> = installed_protocol_plugins(installed)
                        .into_iter()
                        .cloned()
                        .collect();
                    let connected = live.overview.is_some() || live.snapshot_loaded;
                    let engine_state = resolve_engine_state(&live.protocol, installed, connected);
                    let matrix = ProtocolMatrixModel::from_capabilities(
                        live.protocol.capabilities.as_ref(),
                        live.protocol_catalog.as_ref(),
                    );
                    let cap_summary = format_capability_summary(&engine_state, &matrix);
                    let out = floating_page_drawer_sized(ui, &p, 580.0, 0.0, 1.0, |ui| {
                        if drawer_header_bar(ui, &p, "协议转换引擎", Some(&cap_summary)).clicked()
                        {
                            protocol_actions.push(ProtocolAction::CloseMatrixDrawer);
                        }
                        scroll_column(ui).children(|ui| {
                            ui.column()
                                .w_fill()
                                .px(20.0)
                                .py(16.0)
                                .gap(16.0)
                                .children(|ui| {
                                    render_protocol_engine_drawer_body(
                                        ui,
                                        &p,
                                        live,
                                        &engine_state,
                                        &ext_plugins,
                                        &mut protocol_actions,
                                    );
                                });
                        });
                    });
                    if out.outside_clicked {
                        protocol_actions.push(ProtocolAction::CloseMatrixDrawer);
                    }
                }
            }
        });

        if !protocol_actions.is_empty() {
            self.apply_protocol_actions(protocol_actions);
        }
        if let Some(notice) = copy_notice {
            if let Some(live) = &mut self.live {
                live.message = Some(notice.clone());
            }
            self.push_toast(notice, false);
        }
        if restart_clicked && let Some(live) = &self.live {
            let _ = live.tx.send(Command::RestartDaemon);
        }
        if stop_clicked && let Some(live) = &self.live {
            let _ = live.tx.send(Command::ShutdownDaemon);
        }

        #[cfg(test)]
        let final_active_tab = self.gateway_tab;

        ui.local_mut(GATEWAY_LOCAL_STATE_KEY, GatewayPageState::default, |slot| {
            *slot = state;
        });

        #[cfg(test)]
        LAST_GATEWAY_PROBE.with(|slot| {
            slot.borrow_mut().active_tab = final_active_tab;
        });
    }

    /// 供 Tab 1 顶部独立展示的双色对比节点条：
    /// 宽屏下左右单行并排（左浅灰节点身份 + 右纯白接口地址），中窄窗口下自动切换为上下等宽满铺双层结构，避免半截背景与截断挤压。
    fn gateway_endpoints_strip(
        &mut self,
        ui: &mut Ui<'_>,
        meta: &GatewayInstanceMeta,
    ) -> Option<&'static str> {
        let p = self.palette;
        let hide = self.hide_accounts();
        let (content_w, scale) = self.gateway_content_metrics(ui);
        let single_row = content_w >= 920.0 * scale;
        let mut copy_action: Option<(String, &'static str)> = None;
        let bg_alpha = if p.is_translucent() { 0.78 } else { 1.0 };
        let version_tag = format_version_tag(&meta.version);
        let uptime_tag = format_uptime_compact(meta.uptime_secs);
        let has_instance_id = !meta.instance_id.trim().is_empty();
        let display_instance_id = if has_instance_id {
            mask_account(&meta.instance_id, hide)
        } else {
            "—".into()
        };

        let render_identity_cells = |ui: &mut Ui<'_>| -> Option<(String, &'static str)> {
            let mut copied = None;
            ui.icon(IconName::Server)
                .size(18.0)
                .text_color(c(p.text_secondary));

            // 网关实例 ID
            ui.column().w_fill().min_w(0.0).gap(4.0).children(|ui| {
                label(ui, type_scale::CAPTION, p.text_tertiary, "网关实例 ID")
                    .font_weight(weight(500));
                ui.row()
                    .w_fill()
                    .min_w(0.0)
                    .items_center()
                    .gap(5.0)
                    .children(|ui| {
                        mono_text(ui, p.text_primary, &display_instance_id)
                            .selectable()
                            .truncate();
                        if has_instance_id && compact_copy_icon_button(ui, &p, "复制网关实例 ID")
                        {
                            copied = Some((meta.instance_id.clone(), "已复制网关实例 ID"));
                        }
                    });
            });

            ui.row().w(1.0).h(32.0).bg(c(p.hairline));

            // 实例版本、安全域与运行时长
            ui.column().w_fill().min_w(0.0).gap(4.0).children(|ui| {
                label(ui, type_scale::CAPTION, p.text_tertiary, "实例版本")
                    .font_weight(weight(500));
                ui.row()
                    .w_fill()
                    .min_w(0.0)
                    .flex_wrap()
                    .items_center()
                    .gap(5.0)
                    .children(|ui| {
                        subtle_pill(ui, &p, &version_tag);
                        subtle_pill(ui, &p, meta.zone_label);
                        if let Some(up) = &uptime_tag {
                            label(ui, type_scale::CAPTION, p.text_secondary, up).tabular_nums(true);
                        }
                    });
            });
            copied
        };

        let render_address_cells = |ui: &mut Ui<'_>| -> Option<(String, &'static str)> {
            let mut copied = None;
            // 网关服务地址
            ui.column().w_fill().min_w(0.0).gap(4.0).children(|ui| {
                label(ui, type_scale::CAPTION, p.text_tertiary, "网关服务地址")
                    .font_weight(weight(500));
                ui.row()
                    .w_fill()
                    .min_w(0.0)
                    .items_center()
                    .gap(6.0)
                    .children(|ui| {
                        mono_text(ui, p.text_primary, &meta.inference_url)
                            .selectable()
                            .truncate();
                        if compact_copy_icon_button(ui, &p, "复制网关服务地址") {
                            copied = Some((meta.inference_url.clone(), "已复制网关服务地址"));
                        }
                    });
            });

            ui.row().w(1.0).h(32.0).bg(c(p.hairline));

            // 管理接口地址
            ui.column().w_fill().min_w(0.0).gap(4.0).children(|ui| {
                label(ui, type_scale::CAPTION, p.text_tertiary, "管理接口地址")
                    .font_weight(weight(500));
                ui.row()
                    .w_fill()
                    .min_w(0.0)
                    .items_center()
                    .gap(6.0)
                    .children(|ui| {
                        mono_text(ui, p.text_primary, &meta.admin_url)
                            .selectable()
                            .truncate();
                        if compact_copy_icon_button(
                            ui,
                            &p,
                            "复制管理接口地址（仅用于桌面应用或受信任脚本）",
                        ) {
                            copied = Some((meta.admin_url.clone(), "已复制管理接口地址"));
                        }
                    });
            });
            copied
        };

        #[cfg(test)]
        let mut identity_rect_probe = None;
        #[cfg(test)]
        let mut addrs_rect_probe = None;

        let card_bg = c_alpha(p.canvas, if p.is_translucent() { 0.84 } else { 1.0 });
        let identity_bg = c_alpha(p.surface_container_low, bg_alpha);

        let strip_resp = if single_row {
            let (_, resp) = ui
                .row()
                .w_fill()
                .p(1.0)
                .rounded(size::CARD_RADIUS)
                .bg(card_bg)
                .border(1.0, c(p.hairline))
                .items_stretch()
                .children_with_response(|ui| {
                    let (c1, id_resp) = ui
                        .row()
                        .w_fill()
                        .min_w(0.0)
                        .max_w(470.0 * scale)
                        .px(16.0)
                        .py(12.0)
                        .rounded(size::CARD_RADIUS - 1.0)
                        .bg(identity_bg)
                        .items_center()
                        .gap(14.0)
                        .children_with_response(render_identity_cells);
                    ui.row().w(1.0).bg(c(p.hairline));
                    let (c2, addr_resp) = ui
                        .row()
                        .w_fill()
                        .min_w(0.0)
                        .px(18.0)
                        .py(12.0)
                        .items_center()
                        .gap(16.0)
                        .children_with_response(render_address_cells);
                    copy_action = c1.or(c2);
                    #[cfg(test)]
                    {
                        identity_rect_probe = Some(id_resp.rect());
                        addrs_rect_probe = Some(addr_resp.rect());
                    }
                    #[cfg(not(test))]
                    let _ = (id_resp, addr_resp);
                });
            resp
        } else {
            let (_, resp) = ui
                .column()
                .w_fill()
                .p(1.0)
                .rounded(size::CARD_RADIUS)
                .bg(card_bg)
                .border(1.0, c(p.hairline))
                .children_with_response(|ui| {
                    let (c1, id_resp) = ui
                        .row()
                        .w_fill()
                        .min_w(0.0)
                        .px(16.0)
                        .py(12.0)
                        .rounded(size::CARD_RADIUS - 1.0)
                        .bg(identity_bg)
                        .items_center()
                        .gap(14.0)
                        .children_with_response(render_identity_cells);
                    hairline_h(ui, &p);
                    let (c2, addr_resp) = ui
                        .row()
                        .w_fill()
                        .min_w(0.0)
                        .px(16.0)
                        .py(12.0)
                        .items_center()
                        .gap(14.0)
                        .children_with_response(render_address_cells);
                    copy_action = c1.or(c2);
                    #[cfg(test)]
                    {
                        identity_rect_probe = Some(id_resp.rect());
                        addrs_rect_probe = Some(addr_resp.rect());
                    }
                    #[cfg(not(test))]
                    let _ = (id_resp, addr_resp);
                });
            resp
        };

        #[cfg(test)]
        LAST_GATEWAY_PROBE.with(|slot| {
            let mut probe = slot.borrow_mut();
            probe.endpoint_strip_rect = Some(strip_resp.rect());
            probe.endpoint_identity_rect = identity_rect_probe;
            probe.endpoint_addrs_rect = addrs_rect_probe;
        });
        #[cfg(not(test))]
        let _ = strip_resp;

        if let Some((text, toast)) = copy_action {
            ui.copy_text(&text);
            Some(toast)
        } else {
            None
        }
    }
}

/// 轻巧紧凑的小尺寸复制图标按钮（用于接口地址与密钥编号旁）。
pub(super) fn compact_copy_icon_button(ui: &mut Ui<'_>, p: &Palette, tooltip: &str) -> bool {
    let hover_bg = state_layer_hover(p, false);
    let (_, resp) = ui
        .row()
        .size(22.0, 22.0)
        .rounded(size::COMPACT_CONTROL_RADIUS)
        .hover(|s| s.bg(hover_bg))
        .center()
        .children_with_response(|ui| {
            ui.icon(IconName::Copy)
                .size(12.5)
                .text_color(c(p.text_secondary));
        });
    ui.tooltip(&resp, tooltip);
    pointer_on_hover(ui, &resp);
    resp.clicked()
}

fn render_gateway_tabs_bar(
    ui: &mut Ui<'_>,
    p: &Palette,
    active_tab: &mut GatewayTab,
    keys_rules_count: usize,
    pipeline_count: usize,
    compact: bool,
) {
    let tabs = [
        (
            GatewayTab::KeysAndRules,
            "密钥与访问规则",
            keys_rules_count.to_string(),
        ),
        (
            GatewayTab::QuickStart,
            "快速接入代码",
            "curl / SDK".to_string(),
        ),
        (
            GatewayTab::Pipeline,
            "请求处理与统计",
            pipeline_count.to_string(),
        ),
    ];

    #[cfg(test)]
    LAST_GATEWAY_PROBE.with(|slot| {
        let mut probe = slot.borrow_mut();
        probe.endpoint_strip_rect = None;
        probe.endpoint_identity_rect = None;
        probe.endpoint_addrs_rect = None;
        probe.zone_rules_card_rect = None;
        probe.admin_keys_card_rect = None;
        probe.admin_row_left_rect = None;
        probe.admin_row_right_rect = None;
        probe.quickstart_card_rect = None;
        probe.matrix_card_rect = None;
        probe.policy_card_rect = None;
    });

    ui.column().w_fill().children(|ui| {
        ui.row()
            .w_fill()
            .flex_wrap()
            .items_end()
            .gap(if compact { 16.0 } else { 26.0 })
            .children(|ui| {
                for (idx, (tab, title, badge)) in tabs.iter().enumerate() {
                    let selected = *tab == *active_tab;
                    let fg = if selected {
                        p.text_primary
                    } else {
                        p.text_secondary
                    };
                    let (_, resp) =
                        ui.column()
                            .gap(9.0)
                            .items_center()
                            .children_with_response(|ui| {
                                ui.row().px(4.0).items_center().gap(7.0).children(|ui| {
                                    label(ui, type_scale::BODY, fg, *title)
                                        .font_weight(weight(if selected { 600 } else { 500 }));
                                    subtle_pill(ui, p, badge);
                                });
                                ui.row()
                                    .w_fill()
                                    .h(2.5)
                                    .rounded_full()
                                    .when(selected, |r| r.bg(c(p.accent)));
                            });
                    #[cfg(test)]
                    LAST_GATEWAY_PROBE.with(|slot| {
                        slot.borrow_mut().tab_rects[idx] = Some(resp.rect());
                    });
                    #[cfg(not(test))]
                    let _ = idx;
                    pointer_on_hover(ui, &resp);
                    if resp.clicked() {
                        *active_tab = *tab;
                    }
                }
            });
        hairline_h(ui, p);
    });
}
