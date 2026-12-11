//! Phase 0 CPUI compile stub for `ui/settings/network.rs`.
//!
//! Phase 1 (`cpui-settings-remote`) will restore proxy & network test forms from
//! `git show main:crates/zenpie-desktop/src/ui/settings/network.rs`.

use cpui::Ui;

use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{label, tonal_section};

impl ShellView {
    pub(super) fn render_settings_network_stub(&self, ui: &mut Ui<'_>) {
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let p = self.palette;
        let test_hint = match &live.network_test_result {
            Some(Ok(res)) => format!("最近连通性测试：成功（{} ms）", res.latency_ms),
            Some(Err(err)) => format!("最近连通性测试失败：{err}"),
            None => "尚未执行代理连通性测试".to_string(),
        };
        tonal_section(ui, &p).children(|ui| {
            label(ui, type_scale::GROUP, p.text_primary, "网络与代理");
            label(
                ui,
                type_scale::SUB,
                p.text_secondary,
                format!(
                    "代理模式：{:?} · 配置序号：{} · 测试中：{}",
                    live.network_config.mode, live.network_config_seq, live.network_testing
                ),
            );
            label(ui, type_scale::CAPTION, p.text_tertiary, test_hint);
        });
    }
}
