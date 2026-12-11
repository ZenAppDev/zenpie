//! 系统抽屉视图专属状态扩展（`DesktopModel` / `DesktopStore`）。
//!
//! 负责全部 6 个低频系统分区的完整读写闭环（同时支持 Live 实时双宿主与 Demo 离线模式）：
//! - 远程节点：节点增删改与连通探测、本地推理/管理密钥签发、一次性明文横幅关闭、安全域策略增删改；
//! - 网络代理：模式/自定义代理/绕过规则保存、自定义目标 URL 连通性探测；
//! - 跨设备同步：Git 远端配置更新、检查/拉取/推送、逐文件冲突裁决、JSON 快照导出与校验导入；
//! - 插件管理：已装插件启停/锁定版本/重载/回退/信任确认、独占槽位切换、索引搜索刷新、
//!   Stage 0 权限 Diff 审批、`zenpie-decl 1.1` 声明式设置与状态、中间件管线与协议转换控制；
//! - 应用更新：更新偏好开关、OTA 状态流转、开机自启、存储占用统计与清理缓存、Windows 快捷方式修复；
//! - 运行日志：持久化日志切换、级别与关键词过滤、一键生成排障摘要。

mod model;
mod store_network_sync;
mod store_plugins;
mod store_updates_logs;
#[cfg(test)]
mod tests;

/// 过滤后的一条日志展示行（附带识别出的日志级别以便按状态色渲染）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilteredLogLine {
    /// 原始日志文本行。
    pub text: String,
    /// 识别出的规范化级别（`"INFO"` / `"WARN"` / `"ERROR"` / `""`）。
    pub level: &'static str,
}

/// 识别日志行的规范化级别，仅对 `WARN` / `ERROR` 施加语义状态色。
pub fn detect_log_level(line: &str) -> &'static str {
    let upper = line.to_ascii_uppercase();
    if upper.contains(" ERROR ")
        || upper.contains("[ERROR]")
        || upper.starts_with("ERROR ")
        || upper.contains("FATAL")
    {
        "ERROR"
    } else if upper.contains(" WARN ")
        || upper.contains("[WARN]")
        || upper.starts_with("WARN ")
        || upper.contains("WARNING")
    {
        "WARN"
    } else if upper.contains(" INFO ") || upper.contains("[INFO]") || upper.starts_with("INFO ") {
        "INFO"
    } else {
        ""
    }
}

/// 将任意名称规范化为小写 slug（用于新增远程节点或安全域策略缺省 ID）。
pub fn slugify_identifier(raw: &str, fallback_prefix: &str, seq: usize) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            prev_dash = false;
        } else if (lower == '-' || lower == '_' || lower.is_whitespace())
            && !out.is_empty()
            && !prev_dash
        {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        format!("{fallback_prefix}-{seq}")
    } else {
        trimmed
    }
}
