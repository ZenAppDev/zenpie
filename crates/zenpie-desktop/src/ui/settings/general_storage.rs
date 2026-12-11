//! Phase 0 CPUI compile stub for `ui/settings/general_storage.rs`.
//!
//! Phase 1 (`cpui-settings-remote`) will restore full General & Storage/OTA controls from
//! `git show main:crates/zenpie-desktop/src/ui/settings/general_storage.rs`.

use cpui::Ui;

use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{label, tonal_section};
use crate::ui::state::format_bytes;

impl ShellView {
    pub(super) fn render_settings_general_stub(&self, ui: &mut Ui<'_>) {
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let p = self.palette;
        tonal_section(ui, &p).children(|ui| {
            label(ui, type_scale::GROUP, p.text_primary, "常规与系统托盘");
            label(
                ui,
                type_scale::SUB,
                p.text_secondary,
                format!(
                    "开机自启：{} · 关闭按钮最小化到托盘：{} · 自安装状态：{}",
                    if live.autostart { "已开启" } else { "未开启" },
                    if self.close_to_tray { "是" } else { "否" },
                    if live.install_info.installed_exe_exists {
                        "已安装"
                    } else {
                        "便携运行"
                    }
                ),
            );
        });
    }

    pub(super) fn render_settings_storage_stub(&self, ui: &mut Ui<'_>) {
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let p = self.palette;
        tonal_section(ui, &p).children(|ui| {
            label(ui, type_scale::GROUP, p.text_primary, "存储空间与客户端更新");
            if let Some(st) = &live.storage {
                let total = st.source_bytes + st.cache_bytes + st.logs_bytes + st.state_bytes;
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    format!("数据目录总计占用：{}", format_bytes(total)),
                );
            }
            if let Some(ota) = &live.ota {
                let _ = &ota.prefs;
                label(
                    ui,
                    type_scale::CAPTION,
                    p.text_secondary,
                    format!("自动更新禁用：{} · 状态：{:?}", ota.auto_disabled, ota.state),
                );
            }
        });
    }
}
