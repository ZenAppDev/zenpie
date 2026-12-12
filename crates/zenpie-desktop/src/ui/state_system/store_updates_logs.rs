//! 系统抽屉应用更新（OTA / 缓存 / 快捷方式）与运行日志的 `DesktopStore` 命令闭环。

use gpui_kit::Context;
use zenpie_x::ota::{PreparedUpdate, ReleaseOffer, UpdateState};

use crate::session::{Command, OtaSnapshot};
use crate::ui::components::{StatusTone, format_storage_bytes};
use crate::ui::state::DesktopStore;
use crate::updater::UpdatePreferences;

impl DesktopStore {
    // ========================================================================
    // 5. 应用更新（SystemSection::Updates）完整读写闭环
    // ========================================================================

    /// 更新 OTA 自动检查 / 自动下载偏好（Live 发送 `Command::SetUpdatePrefs`，Demo 立即更新快照）。
    pub fn set_update_prefs_flow(&mut self, prefs: UpdatePreferences, cx: &mut Context<Self>) {
        if let Some(ota) = self.model.ota.as_mut() {
            ota.prefs = prefs.clone();
        } else {
            self.model.ota = Some(OtaSnapshot {
                prefs: prefs.clone(),
                state: UpdateState::Idle,
                topbar_hint: None,
                auto_disabled: false,
            });
        }
        if !self.model.is_demo() {
            self.send_command(Command::SetUpdatePrefs(prefs));
        }
        self.emit_toast("已保存更新偏好设置", StatusTone::Neutral, cx);
        cx.notify();
    }

    /// 仅切换发布通道（Live 发送 `Command::SetUpdateChannel`，避免在首帧 `Update::Ota` 到达前覆盖既有偏好）。
    pub fn set_update_channel_flow(
        &mut self,
        channel: zenpie_x::ota::UpdateChannel,
        cx: &mut Context<Self>,
    ) {
        if let Some(ota) = self.model.ota.as_mut() {
            let changed = ota.prefs.channel != channel;
            ota.prefs.channel = channel;
            if changed {
                ota.state = UpdateState::Idle;
                ota.topbar_hint = None;
            }
        } else {
            let mut prefs = self.model.effective_update_prefs();
            prefs.channel = channel;
            self.model.ota = Some(OtaSnapshot {
                prefs,
                state: UpdateState::Idle,
                topbar_hint: None,
                auto_disabled: false,
            });
        }
        if self.model.is_demo() {
            self.emit_toast("已切换发布通道", StatusTone::Neutral, cx);
        } else {
            self.send_command(Command::SetUpdateChannel(channel));
        }
        cx.notify();
    }

    /// 检查更新（Demo 支持切换到 `UpToDate`，Live 发送 `Command::OtaCheck`）。
    pub fn ota_check_flow(&mut self, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            let prefs = self.model.effective_update_prefs();
            self.model.ota = Some(OtaSnapshot {
                prefs,
                state: UpdateState::UpToDate,
                topbar_hint: None,
                auto_disabled: false,
            });
            self.emit_toast("当前已是最新演示版本", StatusTone::Neutral, cx);
        } else {
            if let Some(ota) = self.model.ota.as_mut() {
                ota.state = UpdateState::Checking;
            }
            self.send_command(Command::OtaCheck);
        }
        cx.notify();
    }

    /// 下载 OTA 更新包（Demo 模拟直接就绪，Live 发送 `Command::OtaDownload`）。
    pub fn ota_download_flow(&mut self, offer: ReleaseOffer, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            let prefs = self.model.effective_update_prefs();
            let ver = offer.version.clone();
            self.model.ota = Some(OtaSnapshot {
                prefs,
                state: UpdateState::Ready(PreparedUpdate {
                    version: ver.clone(),
                    manifest_path: std::path::PathBuf::from("~/.zenpie/data/update/manifest.json"),
                    manifest: zenpie_x::ota::PendingManifest {
                        version: ver.clone(),
                        family: zenpie_x::ota::AssetFamily::Zenpie,
                        entries: Vec::new(),
                        relaunch_target: None,
                        relaunch_args: Vec::new(),
                    },
                }),
                topbar_hint: Some("重启以更新".into()),
                auto_disabled: false,
            });
            self.emit_toast(format!("已下载 v{ver}，重启后生效"), StatusTone::Live, cx);
        } else {
            self.send_command(Command::OtaDownload(offer));
        }
        cx.notify();
    }

    /// 重启并应用已下载的 OTA 更新。
    pub fn ota_restart_and_apply_flow(&mut self, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            self.emit_toast("演示模式下已模拟重启应用更新", StatusTone::Neutral, cx);
        } else {
            self.send_command(Command::OtaRestartAndApply);
        }
        cx.notify();
    }

    /// 清理可重建缓存（Demo 清零 `storage.cache_bytes` 并展示释放大小，Live 发送 `Command::ClearCache`）。
    pub fn clear_cache_flow(&mut self, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            let freed = self
                .model
                .storage
                .as_mut()
                .map(|s| std::mem::replace(&mut s.cache_bytes, 0))
                .unwrap_or(0);
            let msg = if freed > 0 {
                format!("已清理本地缓存（释放 {}）", format_storage_bytes(freed))
            } else {
                "本地缓存已为空".to_string()
            };
            self.emit_toast(msg, StatusTone::Neutral, cx);
        } else {
            self.send_command(Command::ClearCache);
            self.emit_toast("正在清理本地缓存…", StatusTone::Neutral, cx);
        }
        cx.notify();
    }

    /// 修复 Windows 桌面与开始菜单快捷方式（仅当 `install_info` 存在时调用）。
    pub fn recreate_windows_shortcuts_flow(&mut self, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            if let Some(info) = self.model.install_info.as_mut() {
                info.desktop_shortcut_exists = true;
                info.start_menu_shortcut_exists = true;
            }
            self.emit_toast("已重新创建桌面与开始菜单快捷方式", StatusTone::Live, cx);
        } else {
            self.send_command(Command::RecreateWindowsShortcuts);
            self.emit_toast("正在修复桌面与开始菜单快捷方式…", StatusTone::Neutral, cx);
        }
        cx.notify();
    }

    // ========================================================================
    // 6. 运行日志（SystemSection::Logs）完整读写闭环
    // ========================================================================

    /// 切换并读取持久化日志文件尾部（Live 发送 `Command::LoadLogTail`，Demo 生成确定性多级样本）。
    pub fn load_log_tail_flow(&mut self, file: String, lines: usize, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            let content = self.model.demo_log_tail_for(&file);
            self.model.log_tail = Some((file, content));
            self.model.log_tail_loading = false;
        } else {
            self.model.log_tail_loading = true;
            self.send_command(Command::LoadLogTail { file, lines });
        }
        cx.notify();
    }

    /// 刷新持久化日志文件列表与当前选中日志尾部。
    pub fn refresh_logs_flow(&mut self, current_file: Option<String>, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            if let Some(file) = current_file {
                let content = self.model.demo_log_tail_for(&file);
                self.model.log_tail = Some((file, content));
            }
            self.emit_toast("已刷新运行日志", StatusTone::Neutral, cx);
        } else {
            self.send_command(Command::LoadLogFiles);
            if let Some(file) = current_file {
                self.model.log_tail_loading = true;
                self.send_command(Command::LoadLogTail { file, lines: 200 });
            }
        }
        cx.notify();
    }

    /// 打开本机日志目录（Live 发送 `Command::OpenLogsDir`，Demo 给出提示）。
    pub fn open_logs_dir_flow(&mut self, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            self.emit_toast("演示日志目录：~/.zenpie/logs/", StatusTone::Neutral, cx);
        } else {
            self.send_command(Command::OpenLogsDir);
        }
        cx.notify();
    }

    /// 更新日志级别筛选（`None` 表示全部）。
    pub fn set_log_level_filter(&mut self, level: Option<String>, cx: &mut Context<Self>) {
        self.model.set_log_level_filter(level);
        cx.notify();
    }

    /// 更新日志关键词搜索。
    pub fn set_log_search_query(&mut self, query: String, cx: &mut Context<Self>) {
        if self.model.log_search_query != query {
            self.model.set_log_search_query(query);
            cx.notify();
        }
    }

    /// 发出中性/成功提示条（供视图层剪贴板复制等本地动作复用）。
    pub fn notify_system_toast(
        &mut self,
        message: impl Into<String>,
        tone: StatusTone,
        cx: &mut Context<Self>,
    ) {
        self.emit_toast(message, tone, cx);
        cx.notify();
    }
}
