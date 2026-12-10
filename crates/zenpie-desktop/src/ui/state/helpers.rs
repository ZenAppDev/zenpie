//! `ShellView` 与运行态公用对比、命令面板过滤、侧栏/网关状态辅助与字节/时间格式化函数。

use std::time::Duration;

use gpui_kit::{ClipboardItem, Context};
use zenpie_api::{MiddlewareBinding, ObserverBinding, PipelineConfig, PipelineStatus};

use crate::matrix::MatrixRow;
use crate::pages::Status;
use crate::session::WorkspaceTarget;
use crate::shell::{NavGroupId, PageId, PluginCategory, PluginSection};
use crate::tokens::ThemePreset;
use crate::ui::ShellView;
use crate::win_install::InstallInfo;

/// 逐行 Diff 的行类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::ui) enum DiffKind {
    Context,
    Removed,
    Added,
}

/// 逐行 Diff 的一行结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) struct DiffLine {
    pub(in crate::ui) kind: DiffKind,
    pub(in crate::ui) text: String,
}

/// 基于 LCS 计算 `before` 与 `after` 的真实逐行增删对比（超出行数保护上限时回退为整块替换）。
pub(in crate::ui) fn unified_diff_lines(
    before: Option<&str>,
    after: Option<&str>,
) -> Vec<DiffLine> {
    let old: Vec<&str> = before.map(|s| s.lines().collect()).unwrap_or_default();
    let new: Vec<&str> = after.map(|s| s.lines().collect()).unwrap_or_default();
    if old == new {
        return Vec::new();
    }
    const MAX_LCS_LINES: usize = 400;
    if old.len() > MAX_LCS_LINES || new.len() > MAX_LCS_LINES {
        let mut out = Vec::with_capacity(old.len() + new.len());
        for l in old {
            out.push(DiffLine {
                kind: DiffKind::Removed,
                text: l.to_string(),
            });
        }
        for l in new {
            out.push(DiffLine {
                kind: DiffKind::Added,
                text: l.to_string(),
            });
        }
        return out;
    }
    let m = old.len();
    let n = new.len();
    let mut dp = vec![vec![0usize; n + 1]; m + 1];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i][j] = if old[i] == new[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < m && j < n {
        if old[i] == new[j] {
            out.push(DiffLine {
                kind: DiffKind::Context,
                text: old[i].to_string(),
            });
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            out.push(DiffLine {
                kind: DiffKind::Removed,
                text: old[i].to_string(),
            });
            i += 1;
        } else {
            out.push(DiffLine {
                kind: DiffKind::Added,
                text: new[j].to_string(),
            });
            j += 1;
        }
    }
    while i < m {
        out.push(DiffLine {
            kind: DiffKind::Removed,
            text: old[i].to_string(),
        });
        i += 1;
    }
    while j < n {
        out.push(DiffLine {
            kind: DiffKind::Added,
            text: new[j].to_string(),
        });
        j += 1;
    }
    out
}

/// 命令面板动作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) enum PaletteAction {
    Goto(PageId),
    OpenPlugins(PluginSection, PluginCategory),
    OpenRemotePairing(Option<String>),
    SelectWorkspace(WorkspaceTarget),
    ToggleTheme,
    SetThemePreset(ThemePreset),
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ToggleHideAccounts,
    ToggleSidebar,
    RefreshPlugins,
    CheckUpdates,
}

/// 命令面板候选项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) struct PaletteItem {
    pub(in crate::ui) title: String,
    pub(in crate::ui) subtitle: String,
    pub(in crate::ui) keywords: String,
    pub(in crate::ui) action: PaletteAction,
}

/// 按关键词（不区分大小写、多词 AND 匹配）过滤命令面板条目。
pub(in crate::ui) fn filter_palette_items(query: &str, items: &[PaletteItem]) -> Vec<PaletteItem> {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|s| !s.is_empty())
        .collect();
    if terms.is_empty() {
        return items.to_vec();
    }
    items
        .iter()
        .filter(|item| {
            let hay = format!(
                "{} {} {}",
                item.title.to_lowercase(),
                item.subtitle.to_lowercase(),
                item.keywords.to_lowercase()
            );
            terms.iter().all(|t| hay.contains(t))
        })
        .cloned()
        .collect()
}

pub(in crate::ui) type RowKey = (String, String);

pub(in crate::ui) fn row_key(row: &MatrixRow) -> RowKey {
    (row.plugin_id.clone(), row.assignment.id.clone())
}

pub(in crate::ui) fn pipeline_status_to_config(status: &PipelineStatus) -> PipelineConfig {
    PipelineConfig {
        middlewares: status
            .middlewares
            .iter()
            .map(|m| MiddlewareBinding {
                plugin_id: m.plugin_id.clone(),
                enabled: m.enabled,
                surfaces: m.surfaces.clone(),
                on_error: m.on_error,
                timeout_ms: m.timeout_ms,
            })
            .collect(),
        observers: status
            .observers
            .iter()
            .map(|o| ObserverBinding {
                plugin_id: o.plugin_id.clone(),
                enabled: o.enabled,
                events: o.events.clone(),
                queue_capacity: o.queue_capacity,
                flush_interval_secs: o.flush_interval_secs,
                timeout_ms: o.timeout_ms,
            })
            .collect(),
    }
}

pub(in crate::ui) fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * 1024 * 1024;
    if bytes >= GIB {
        format!("{:.2} GiB", bytes as f64 / GIB as f64)
    } else if bytes >= MIB {
        format!("{:.1} MiB", bytes as f64 / MIB as f64)
    } else if bytes >= KIB {
        format!("{:.1} KiB", bytes as f64 / KIB as f64)
    } else {
        format!("{bytes} B")
    }
}

pub(in crate::ui) fn format_synced_ago(ts: Option<u64>) -> String {
    let Some(ts) = ts else {
        return "尚未同步".into();
    };
    let elapsed = zenpie_x::now_unix_secs().saturating_sub(ts);
    if elapsed < 60 {
        "刚刚同步".into()
    } else if elapsed < 3600 {
        format!("上次同步：{} 分钟前", elapsed / 60)
    } else if elapsed < 86_400 {
        format!("上次同步：{} 小时前", elapsed / 3600)
    } else {
        format!("上次同步：{} 天前", elapsed / 86_400)
    }
}

pub(in crate::ui) fn compact_host_port(url: &str) -> String {
    url.trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_string()
}

pub(super) fn initial_install_info() -> InstallInfo {
    if let Ok(dirs) = zenpie_x::dirs::Dirs::resolve(None) {
        return crate::win_install::windows_install_info(&dirs);
    }
    InstallInfo {
        bin_dir: std::path::PathBuf::new(),
        installed_exe: std::path::PathBuf::new(),
        current_exe: std::env::current_exe().ok(),
        running_from_install_dir: false,
        installed_exe_exists: false,
        desktop_shortcut: None,
        desktop_shortcut_exists: false,
        start_menu_shortcut: None,
        start_menu_shortcut_exists: false,
        portable_override: crate::win_install::is_no_install_env_active(),
    }
}

impl ShellView {
    pub(in crate::ui) fn toggle_sidebar_collapsed(&mut self, cx: &mut Context<Self>) {
        self.sidebar_prev_collapsed = self.sidebar_collapsed;
        self.sidebar_collapsed = !self.sidebar_collapsed;
        self.sidebar_anim_epoch = self.sidebar_anim_epoch.wrapping_add(1);
        self.persist_prefs();
        cx.notify();
    }

    pub(in crate::ui) fn toggle_nav_group(&mut self, id: NavGroupId, cx: &mut Context<Self>) {
        if self.expanded_groups.contains(&id) {
            self.expanded_groups.remove(&id);
        } else {
            self.expanded_groups.insert(id);
            let epoch = self.group_anim_epochs.entry(id).or_insert(0);
            *epoch = epoch.wrapping_add(1);
        }
        cx.notify();
    }

    pub(in crate::ui) fn gateway_endpoint_and_status(&self) -> (String, Status) {
        let status = self.live.as_ref().map_or(Status::Ok, |live| live.status);
        if let Some(srv) = self.live.as_ref().and_then(|l| l.active_remote_server()) {
            return (srv.inference_url.clone(), status);
        }
        let raw_addr = self
            .live
            .as_ref()
            .and_then(|l| l.overview.as_ref())
            .map(|ov| ov.status.inference_addr.clone())
            .unwrap_or_else(|| "127.0.0.1:3625".to_string());
        let url = if raw_addr.starts_with("http://") || raw_addr.starts_with("https://") {
            raw_addr
        } else {
            format!("http://{raw_addr}")
        };
        (url, status)
    }

    pub(in crate::ui) fn copy_gateway_endpoint(&mut self, cx: &mut Context<Self>) {
        let (url, _) = self.gateway_endpoint_and_status();
        cx.write_to_clipboard(ClipboardItem::new_string(url));
        self.gateway_copied = true;
        cx.notify();
        self.gateway_copy_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1800))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.gateway_copied = false;
                cx.notify();
            });
        }));
    }

    pub(in crate::ui) fn active_remote_label(&self) -> Option<String> {
        let live = self.live.as_ref()?;
        let id = live.active_workspace.remote_id()?;
        if let Some(srv) = live.active_remote_server() {
            Some(srv.name.clone())
        } else {
            Some(id.to_string())
        }
    }
}
