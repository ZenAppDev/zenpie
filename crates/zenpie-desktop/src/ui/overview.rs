//! Phase 0 CPUI compile stub for the Overview dashboard (`总览`).
//!
//! Phase 1 (`cpui-overview-usage`) will restore the full 1:1 dashboard from
//! `git show main:crates/zenpie-desktop/src/ui/overview.rs`.

use cpui::Ui;
use cpui_icons::IconName;

use crate::pages::Status;
use crate::session::Command;
use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{
    label, metric_text, mono_text, padded_page, page_header_bar, status_pill, tonal_section,
};

impl ShellView {
    /// Render the Overview page with live gateway health, key metrics, and quick actions.
    pub(super) fn live_overview(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let snapshot = self.live.as_ref().map(|live| {
            (
                live.status,
                live.sse_connected,
                live.local_inference_url.clone(),
                live.message.clone(),
                live.agent_rows.len(),
                live.keypools.len(),
                live.traces.len(),
                live.overview.clone(),
            )
        });
        let copied = self.gateway_copied;
        let mut copy_url: Option<String> = None;
        let mut trigger_refresh = false;

        padded_page(ui).children(|ui| {
            let (status, sse_ok, local_url, msg, agent_n, pool_n, trace_n, ov) = match snapshot {
                Some(s) => s,
                None => (
                    Status::Idle,
                    false,
                    "http://127.0.0.1:3625".to_string(),
                    None,
                    0,
                    0,
                    0,
                    None,
                ),
            };
            let status_label = if sse_ok {
                "实时已连接"
            } else {
                match status {
                    Status::Ok => "正常运行",
                    Status::Warn => "运行受限",
                    Status::Error => "未连接",
                    Status::Idle => "连接中",
                }
            };

            page_header_bar(
                ui,
                &p,
                "总览",
                Some("本地网关运行态、核心指标与快捷操作入口"),
                |ui| {
                    status_pill(ui, &p, status, status_label);
                    if ui.button("刷新").icon(IconName::Refresh).clicked() {
                        trigger_refresh = true;
                    }
                },
            );

            tonal_section(ui, &p).children(|ui| {
                ui.row().w_fill().gap(16.0).items_center().children(|ui| {
                    ui.column().w_fill().gap(4.0).children(|ui| {
                        label(ui, type_scale::CAPTION, p.text_secondary, "本地推理入口");
                        mono_text(ui, p.text_primary, &local_url);
                    });
                    let copy_label = if copied { "已复制" } else { "复制地址" };
                    if ui.button(copy_label).icon(IconName::Copy).clicked() {
                        copy_url = Some(local_url.clone());
                    }
                });

                if let Some(m) = msg.as_deref().filter(|s| !s.trim().is_empty()) {
                    label(ui, type_scale::SUB, p.text_secondary, m);
                }
            });

            ui.row().w_fill().gap(12.0).children(|ui| {
                let active_pools = ov.as_ref().map_or(pool_n, |o| o.pool_count);
                let active_tools = ov.as_ref().map_or(agent_n, |o| o.agent_count);
                let active_plugins = ov.as_ref().map_or(0, |o| o.active_plugins);
                let total_plugins = ov.as_ref().map_or(0, |o| o.total_plugins);

                tonal_section(ui, &p).children(|ui| {
                    label(ui, type_scale::CAPTION, p.text_secondary, "近期请求");
                    metric_text(ui, p.text_primary, format!("{trace_n}"));
                });
                tonal_section(ui, &p).children(|ui| {
                    label(ui, type_scale::CAPTION, p.text_secondary, "已配置凭证池");
                    metric_text(ui, p.text_primary, format!("{active_pools}"));
                });
                tonal_section(ui, &p).children(|ui| {
                    label(ui, type_scale::CAPTION, p.text_secondary, "已接管 AI 工具");
                    metric_text(ui, p.text_primary, format!("{active_tools}"));
                });
                tonal_section(ui, &p).children(|ui| {
                    label(ui, type_scale::CAPTION, p.text_secondary, "活跃插件");
                    metric_text(
                        ui,
                        p.text_primary,
                        format!("{active_plugins}/{total_plugins}"),
                    );
                });
            });
        });

        if let Some(url) = copy_url {
            ui.copy_text(&url);
            self.gateway_copied = true;
            self.gateway_copied_until =
                Some(std::time::Instant::now() + std::time::Duration::from_secs(2));
            self.push_toast("已复制本地网关地址", false);
        }
        if trigger_refresh && let Some(live) = &self.live {
            let _ = live.tx.send(Command::RefreshWorkspaceServers);
        }
    }
}
