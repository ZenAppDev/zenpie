//! 系统抽屉纯 `DesktopModel` 日志过滤、排障摘要、中间件有效快照与辅助方法。

use zenpie_api::{
    MiddlewareErrorPolicy, MiddlewareRuntimeStatus, ObserverCircuitState, ObserverRuntimeStatus,
    PipelineStatus, PipelineSurface,
};

use super::{FilteredLogLine, detect_log_level};
use crate::ui::components::format_storage_bytes;
use crate::ui::state::DesktopModel;
use crate::updater::UpdatePreferences;

impl DesktopModel {
    // ---------------------------------------------------------------- 日志过滤与排障摘要

    /// 设置日志级别筛选（`None` 表示全部；支持 `"INFO"` / `"WARN"` / `"ERROR"`）。
    pub fn set_log_level_filter(&mut self, level: Option<String>) {
        self.selected_log_level = level
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty() && s != "ALL");
    }

    /// 设置日志关键词搜索文本。
    pub fn set_log_search_query(&mut self, query: String) {
        self.log_search_query = query;
    }

    /// 返回当前生效日志源（持久化文件尾部或实时网关日志）经级别与关键词过滤后的行列表及总行数。
    pub fn filtered_log_lines(&self) -> (Vec<FilteredLogLine>, usize) {
        let raw_lines: Vec<String> = if let Some((_, content)) = &self.log_tail {
            content.lines().map(ToString::to_string).collect()
        } else {
            self.logs
                .iter()
                .map(|entry| {
                    format!(
                        "[{}] {} {}: {}",
                        entry.level.to_uppercase(),
                        entry.plugin,
                        entry.target,
                        entry.message
                    )
                })
                .collect()
        };

        let total = raw_lines.len();
        let level_filter = self.selected_log_level.as_deref();
        let query = self.log_search_query.trim().to_ascii_lowercase();

        let filtered = raw_lines
            .into_iter()
            .filter_map(|text| {
                let level = detect_log_level(&text);
                if let Some(expected) = level_filter
                    && level != expected
                {
                    return None;
                }
                if !query.is_empty() && !text.to_ascii_lowercase().contains(&query) {
                    return None;
                }
                Some(FilteredLogLine { text, level })
            })
            .collect();

        (filtered, total)
    }

    /// 生成脱敏后的文本排障摘要（供“复制排障摘要”直接写入剪贴板，不含任何明文密钥）。
    pub fn build_diagnostic_summary(&self) -> String {
        let mut lines = Vec::new();
        let version = self
            .gateway_status
            .as_ref()
            .map(|s| s.version.as_str())
            .unwrap_or(env!("CARGO_PKG_VERSION"));
        let addr = self
            .gateway_status
            .as_ref()
            .map(|s| s.inference_addr.as_str())
            .unwrap_or("127.0.0.1:3625");
        let (managed, total_agents) = self.managed_agent_count();

        lines.push(format!("ZenPie 排障摘要（v{version}）"));
        lines.push(format!("网关地址：{addr}"));
        lines.push(format!(
            "运行模式：{}",
            if self.is_demo() { "演示" } else { "实时" }
        ));
        lines.push(format!("接管 Agent：{managed} / {total_agents}"));
        lines.push(format!("密钥池数量：{}", self.keypools.len()));
        lines.push(format!("远程节点数：{}", self.peers.len()));
        lines.push(format!(
            "已装插件数：{}",
            self.local_plugins.installed.len()
        ));
        lines.push(format!("代理模式：{}", self.network_config.mode));
        if let Some(storage) = &self.storage {
            lines.push(format!(
                "存储占用：数据 {} / 缓存 {} / 日志 {}",
                format_storage_bytes(storage.source_bytes),
                format_storage_bytes(storage.cache_bytes),
                format_storage_bytes(storage.logs_bytes)
            ));
        }
        let (filtered, total) = self.filtered_log_lines();
        lines.push(format!(
            "日志样本（展示 {} / {} 行）：",
            filtered.len().min(10),
            total
        ));
        for entry in filtered.iter().rev().take(10).rev() {
            lines.push(format!("  {}", entry.text));
        }
        lines.join("\n")
    }

    // ---------------------------------------------------------------- 中间件与观察者有效快照

    /// 返回当前展示与编辑使用的中间件管线快照（若网关尚未推送，则从已安装中间件插件派生基线）。
    pub fn effective_pipeline_status(&self) -> PipelineStatus {
        if let Some(status) = &self.pipeline_status {
            return status.clone();
        }
        let middlewares = self
            .local_plugins
            .installed
            .iter()
            .filter(|p| p.slots.iter().any(|s| s == "middleware"))
            .map(|p| MiddlewareRuntimeStatus {
                plugin_id: p.id.clone(),
                active: p.active,
                enabled: p.enabled,
                surfaces: vec![PipelineSurface::Inference, PipelineSurface::Mcp],
                on_error: MiddlewareErrorPolicy::FailOpen,
                timeout_ms: 2_000,
                requests_processed: 0,
                short_circuited: 0,
                error_count: 0,
                last_error: None,
            })
            .collect();
        let observers = self
            .local_plugins
            .installed
            .iter()
            .filter(|p| p.slots.iter().any(|s| s == "observer"))
            .map(|p| ObserverRuntimeStatus {
                plugin_id: p.id.clone(),
                active: p.active,
                enabled: p.enabled,
                events: vec!["request.completed".into(), "request.failed".into()],
                queue_capacity: 1_024,
                flush_interval_secs: 30,
                timeout_ms: 3_000,
                queued: 0,
                delivered_events: 0,
                dropped_events: 0,
                error_count: 0,
                circuit_state: ObserverCircuitState::Closed,
                circuit_open_drops: 0,
                last_error: None,
                last_flushed_ms: None,
            })
            .collect();
        PipelineStatus {
            middlewares,
            observers,
            live_body_handles: 0,
        }
    }

    /// 返回当前 OTA 偏好设置（未加载时回退默认值）。
    pub fn effective_update_prefs(&self) -> UpdatePreferences {
        self.ota
            .as_ref()
            .map(|o| o.prefs.clone())
            .unwrap_or_default()
    }

    /// 关闭已展示的一次性签发密钥横幅。
    pub fn dismiss_issued_key_banner(&mut self) {
        self.issued_key_banner = None;
    }

    /// 选中或关闭声明式插件设置面板。
    pub fn set_selected_plugin_ui(&mut self, plugin_id: Option<String>) {
        self.selected_plugin_ui_id = plugin_id;
    }

    /// 在演示模式下按文件名构造持久化日志样本。
    pub(in crate::ui) fn demo_log_tail_for(&self, file: &str) -> String {
        let mut lines = Vec::new();
        if file.contains("desktop") {
            lines.push(
                "2026-12-09T10:12:01Z INFO zenpie_desktop::app 工作台初始化完成（GPUI）"
                    .to_string(),
            );
            lines.push(
                "2026-12-09T10:12:04Z INFO zenpie_desktop::session 已建立本机双宿主实时事件流"
                    .to_string(),
            );
            lines.push(
                "2026-12-09T10:14:22Z WARN zenpie_desktop::updater 开发环境跳过后台自动检查更新"
                    .to_string(),
            );
            lines.push("2026-12-09T10:16:08Z ERROR zenpie_desktop::peer 远程节点 hk-gpu 探测超时（5004ms）".to_string());
        } else {
            lines.push(
                "2026-12-09T10:10:00Z INFO zenpied::gateway 网关监听 127.0.0.1:3625 已就绪"
                    .to_string(),
            );
            for entry in &self.logs {
                lines.push(format!(
                    "2026-12-09T10:15:00Z {} {} {}: {}",
                    entry.level.to_ascii_uppercase(),
                    entry.plugin,
                    entry.target,
                    entry.message
                ));
            }
        }
        lines.join("\n")
    }
}
