//! 失败诊断快照与临时工作区保留守卫（`docs/architecture/05-e2e-testing.md` 的「写测试的规则」一节）。
//!
//! 默认成功即随 `TempDir` 自动清理；当测试发生 panic（且配置了 `ZENPIE_E2E_ARTIFACT_DIR`）
//! 或显式开启 `ZENPIE_E2E_KEEP_ARTIFACTS=1` 时，自动将工作区目录树与结构化 `diagnosis.json`
//! 转储至产物目录，供本地排障与 CI `actions/upload-artifact` 归档。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

static ARTIFACT_SEQ: AtomicU64 = AtomicU64::new(1);

/// 诊断产物保留策略（从环境变量读取，也可由测试显式覆盖）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactPolicy {
    /// 即使场景通过也强制保留产物（`ZENPIE_E2E_KEEP_ARTIFACTS=1|true`）。
    pub keep_always: bool,
    /// 产物输出根目录（`ZENPIE_E2E_ARTIFACT_DIR`，未设置时回退到系统临时目录下的 `zenpie-e2e-artifacts`）。
    pub output_root: Option<PathBuf>,
}

impl ArtifactPolicy {
    /// 从当前进程环境变量解析策略。
    pub fn from_env() -> Self {
        let keep_always = std::env::var("ZENPIE_E2E_KEEP_ARTIFACTS")
            .ok()
            .is_some_and(|v| {
                matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes")
            });
        let output_root = std::env::var_os("ZENPIE_E2E_ARTIFACT_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        Self {
            keep_always,
            output_root,
        }
    }

    /// 判断本次析构是否需要写出诊断产物，并返回保留原因与输出根目录。
    pub fn should_preserve(&self, panicking: bool) -> Option<(&'static str, PathBuf)> {
        if self.keep_always {
            let root = self
                .output_root
                .clone()
                .unwrap_or_else(|| std::env::temp_dir().join("zenpie-e2e-artifacts"));
            return Some(("keep_artifacts_env", root));
        }
        if panicking {
            let root = self
                .output_root
                .clone()
                .unwrap_or_else(|| std::env::temp_dir().join("zenpie-e2e-artifacts"));
            return Some(("scenario_panic", root));
        }
        None
    }
}

/// 写入 `diagnosis.json` 的结构化场景快照。
#[derive(Debug, Clone, Serialize)]
pub struct DiagnosticSnapshot {
    /// 规范场景 ID（如 `E2E-LOADER-001`）。
    pub scenario_id: String,
    /// 触发保留的原因（`scenario_panic` 或 `keep_artifacts_env`）。
    pub preserve_reason: String,
    /// 当前模拟宿主版本。
    pub host_version: String,
    /// 宿主是否允许 `rust-dylib` 插件。
    pub allow_dylib_plugins: bool,
    /// 当前启用集合。
    pub active_plugins: Vec<String>,
    /// 场景内记录的 Given / When 动作轨迹。
    pub timeline: Vec<String>,
    /// 最近一次 Stage 0/1 扫描到的合法插件 ID 与目录。
    pub last_scanned_plugins: Vec<String>,
    /// 最近一次 Stage 0/1 扫描失败摘要。
    pub last_scan_failures: Vec<String>,
    /// 最近一次 Stage 2 各插件判定摘要。
    pub last_gate_outcomes: BTreeMap<String, String>,
    /// 析构时刻能力总线上各独占槽位的激活快照。
    pub active_bus_routes: BTreeMap<String, String>,
}

/// 将整个工作区目录树与 `diagnosis.json` 复制到唯一产物子目录。
///
/// 在 `Drop` 中调用，任何 I/O 错误只记录到 `stderr`，绝不二次 panic。
pub fn persist_workspace_artifact(
    output_root: &Path,
    workspace_root: &Path,
    snapshot: &DiagnosticSnapshot,
) -> std::io::Result<PathBuf> {
    let sanitized = sanitize_id(&snapshot.scenario_id);
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let pid = std::process::id();
    let seq = ARTIFACT_SEQ.fetch_add(1, Ordering::Relaxed);
    let target_dir = output_root.join(format!("{sanitized}-{ts_ms}-{pid}-{seq}"));

    fs::create_dir_all(&target_dir)?;
    let json = serde_json::to_vec_pretty(snapshot).map_err(std::io::Error::other)?;
    fs::write(target_dir.join("diagnosis.json"), json)?;

    let ws_copy = target_dir.join("workspace");
    copy_dir_recursive(workspace_root, &ws_copy)?;
    Ok(target_dir)
}

fn sanitize_id(raw: &str) -> String {
    let out: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if out.is_empty() {
        "unnamed-scenario".to_string()
    } else {
        out
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    if !src.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if file_type.is_symlink() {
            // 插件安全测试可能注入过符号链接：诊断里只落文本标记，绝不跟随外链复制宿主机文件。
            let target = fs::read_link(&from)
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| "<unreadable>".to_string());
            let marker = dst.join(format!(
                "{}.symlink.txt",
                entry.file_name().to_string_lossy()
            ));
            fs::write(marker, format!("symlink -> {target}\n"))?;
        } else if file_type.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else if file_type.is_file() {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}
