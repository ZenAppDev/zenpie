//! 三平台统一标准目录 `~/.zenpie/` 与历史目录平滑迁移（11-persistence-and-caching.md §2、§6.3）。
//!
//! | 平台 | 默认根目录 |
//! | --- | --- |
//! | macOS / Linux | `~/.zenpie/` |
//! | Windows | `%USERPROFILE%\.zenpie\`（落盘前剥离 `\\?\`） |
//!
//! 统一划分为 6 个职责分明的子目录：`config/`、`data/`、`state/`、`cache/`、`logs/`、`run/`。
//! 设置 `ZENPIE_HOME=<dir>` 时全部目录收拢到该目录下（测试、便携模式与容器用），
//! 这是 e2e 隔离真实用户目录的唯一入口（06-e2e-testing.md Layer B / C）。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// 一个实例的全部标准目录（11-persistence-and-caching.md §2.1）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dirs {
    /// 用户偏好与外部源清单（`config/`，纯明文配置，可备份迁移）。
    pub config: PathBuf,
    /// 持久数据真源（`data/`，核心业务配置、加密凭据、信任账本、插件目录）。
    pub data: PathBuf,
    /// 可恢复运行态（`state/`，崩溃探针、已读基线、同步快照索引、KeyPool 冷却态、暂存元数据）。
    pub state: PathBuf,
    /// 可丢弃加速缓存（`cache/`，索引快照、扫描快检索引、内容寻址归档缓存）。
    pub cache: PathBuf,
    /// 可轮转脱敏结构化日志（`logs/`，按日滚动 JSONL）。
    pub logs: PathBuf,
    /// 临时运行期（`run/`，IPC 套接字、单实例锁、PID）。
    pub runtime: PathBuf,
}

/// 历史目录迁移记录（`state/migrated-from.json`，11-persistence-and-caching.md §6.3）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationReport {
    /// 格式版本。
    pub schema_version: u32,
    /// 历史源数据目录。
    pub legacy_data_dir: String,
    /// 迁移完成时间（Unix 秒）。
    pub migrated_at: u64,
    /// 复制到新布局的顶层条目清单。
    pub copied_entries: Vec<String>,
}

impl Dirs {
    /// 全部 6 个子目录收拢到 `root` 下（`~/.zenpie`、`ZENPIE_HOME` 与测试用）。
    pub fn under(root: &Path) -> Self {
        let root = dunce::simplified(root);
        Self {
            config: root.join("config"),
            data: root.join("data"),
            state: root.join("state"),
            cache: root.join("cache"),
            logs: root.join("logs"),
            runtime: root.join("run"),
        }
    }

    /// 推导实例根目录（`data/` 的父目录）。
    pub fn root_dir(&self) -> PathBuf {
        self.data
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.data.clone())
    }

    /// 解析当前进程应使用的目录：`ZENPIE_HOME` 优先，否则三平台统一 `~/.zenpie/`。
    /// `instance` 为实例名（默认 `None`；dev 实例传 `Some("dev")`），用于隔离多份数据。
    pub fn resolve(instance: Option<&str>) -> io::Result<Self> {
        if let Some(root) = std::env::var_os("ZENPIE_HOME").filter(|v| !v.is_empty()) {
            let root = PathBuf::from(root);
            return Ok(match instance {
                Some(i) => Self::under(&root.join(i)),
                None => Self::under(&root),
            });
        }
        let home = home_dir().ok_or_else(|| io::Error::other("无法确定用户主目录"))?;
        let base = home.join(".zenpie");
        let root = match instance {
            Some(i) => base.join(i),
            None => base,
        };
        Ok(Self::under(&root))
    }

    /// 插件安装目录：`<data>/plugins`。
    pub fn plugins(&self) -> PathBuf {
        self.data.join("plugins")
    }

    /// 插件订阅源配置文件：`<config>/plugin-sources.toml`。
    pub fn plugin_sources_path(&self) -> PathBuf {
        self.config.join("plugin-sources.toml")
    }

    /// 读取订阅源配置时的兼容路径：优先 `<config>/plugin-sources.toml`，不存在时回退旧 `<data>/plugin-sources.toml`。
    pub fn plugin_sources_read_path(&self) -> PathBuf {
        let primary = self.plugin_sources_path();
        if primary.is_file() {
            primary
        } else {
            let legacy = self.data.join("plugin-sources.toml");
            if legacy.is_file() { legacy } else { primary }
        }
    }

    /// 桌面端 UI 持久化配置：`<config>/desktop.json`。
    pub fn desktop_config_path(&self) -> PathBuf {
        self.config.join("desktop.json")
    }

    /// 全局受管指令规则正文：`<config>/AGENTS.md`（11 规范 §2.1）。
    pub fn global_agents_md_path(&self) -> PathBuf {
        self.config.join("AGENTS.md")
    }

    /// 可选额外 `AGENTS.md` 规则模板目录：`<config>/agents-md`（13 规范 §3.1）。
    pub fn agents_md_dir(&self) -> PathBuf {
        self.config.join("agents-md")
    }

    /// OTA 更新偏好：`<config>/update-prefs.json`。
    pub fn update_prefs_path(&self) -> PathBuf {
        self.config.join("update-prefs.json")
    }

    /// 对等节点订阅配置：`<config>/peers.toml`。
    pub fn peers_config_path(&self) -> PathBuf {
        self.config.join("peers.toml")
    }

    /// 跨设备同步配置：`<config>/sync.toml`（13-cross-device-sync.md §8.1）。
    pub fn sync_config_path(&self) -> PathBuf {
        self.config.join("sync.toml")
    }

    /// 本机网络与代理配置（仅本机有效，严禁跨设备同步）：`<config>/network.toml`。
    pub fn network_config_path(&self) -> PathBuf {
        self.config.join("network.toml")
    }

    /// 本机四维 Profile 存储目录：`<config>/profiles`（`global.json` 与 `projects/<slug>.json`）。
    pub fn profiles_dir(&self) -> PathBuf {
        self.config.join("profiles")
    }

    /// 跨设备同步 Git 工作副本目录：`<data>/sync-repo`（13 规范 §2）。
    pub fn sync_repo_dir(&self) -> PathBuf {
        self.data.join("sync-repo")
    }

    /// 无头模式下 `SyncKey` 降级文件（`0600`）：`<data>/sync.key`（13 规范 §4.1）。
    pub fn sync_key_path(&self) -> PathBuf {
        self.data.join("sync.key")
    }

    /// 跨设备同步基线与冲突状态账本：`<state>/sync-state.json`（13 规范 §6.1）。
    pub fn sync_state_path(&self) -> PathBuf {
        self.state.join("sync-state.json")
    }

    /// 跨设备同步进程独占锁：`<runtime>/sync.lock`（13 规范 §2）。
    pub fn sync_lock_path(&self) -> PathBuf {
        self.runtime.join("sync.lock")
    }

    /// 受控 `git` 注入的空钩子目录（防 RCE）：`<runtime>/empty-hooks`（13 规范 §7）。
    pub fn sync_empty_hooks_dir(&self) -> PathBuf {
        self.runtime.join("empty-hooks")
    }

    /// 订阅源已读基线：`<state>/discovery-seen.json`（与 `cache/` 物理分离）。
    pub fn discovery_seen_path(&self) -> PathBuf {
        self.state.join("discovery-seen.json")
    }

    /// Agent 最近同步快照索引：`<state>/agent-sync-state.json`。
    pub fn agent_sync_state_path(&self) -> PathBuf {
        self.state.join("agent-sync-state.json")
    }

    /// KeyPool 冷却与失效状态：`<state>/keypool-health.json`。
    pub fn keypool_health_path(&self) -> PathBuf {
        self.state.join("keypool-health.json")
    }

    /// 待用户确认的暂存包元数据目录：`<state>/staged`。
    pub fn staged_dir(&self) -> PathBuf {
        self.state.join("staged")
    }

    /// 本地插件扫描快检索引：`<cache>/scan-index.json`。
    pub fn scan_index_path(&self) -> PathBuf {
        self.cache.join("scan-index.json")
    }

    /// 内容寻址插件归档缓存目录：`<cache>/packages`。
    pub fn packages_cache_dir(&self) -> PathBuf {
        self.cache.join("packages")
    }

    /// OTA 最新版本 ETag/TTL 缓存：`<cache>/ota-latest.json`。
    pub fn ota_cache_path(&self) -> PathBuf {
        self.cache.join("ota-latest.json")
    }

    /// 创建全部目录（Unix 上根目录、`data/`、`logs/`、`run/` 权限收紧为 `0700`）。
    pub fn ensure(&self) -> io::Result<()> {
        for d in [
            &self.config,
            &self.data,
            &self.state,
            &self.cache,
            &self.logs,
            &self.runtime,
        ] {
            fs::create_dir_all(d)?;
        }
        fs::create_dir_all(self.plugins())?;
        let root = self.root_dir();
        if root.file_name().and_then(|n| n.to_str()) == Some(".zenpie") {
            let _ = restrict_dir(&root);
        }
        restrict_dir(&self.runtime)?;
        restrict_dir(&self.logs)?;
        restrict_dir(&self.data)
    }

    /// 若尚未设置 `ZENPIE_HOME` 且目标 `~/.zenpie/data/` 尚无真源，检测并无损复制旧平台分散目录（§6.3）。
    ///
    /// 绝不删除旧目录，迁移完成后写入 `state/migrated-from.json` 防止重复执行。
    pub fn migrate_legacy_if_needed(
        &self,
        instance: Option<&str>,
    ) -> io::Result<Option<MigrationReport>> {
        if std::env::var_os("ZENPIE_HOME").is_some_and(|v| !v.is_empty()) {
            return Ok(None);
        }
        let Some(legacy) = legacy_data_dir(instance) else {
            return Ok(None);
        };
        migrate_legacy_from(&legacy, self)
    }
}

/// 早期开发版本使用的平台分散数据目录（§6.3）。
pub fn legacy_data_dir(instance: Option<&str>) -> Option<PathBuf> {
    let home = home_dir()?;
    let suffix = |base: PathBuf| match instance {
        Some(i) => base.join(i),
        None => base,
    };
    if cfg!(target_os = "macos") {
        Some(suffix(home.join("Library/Application Support/ZenPie")))
    } else if cfg!(windows) {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData/Local"))
            .join("ZenPie");
        Some(suffix(base).join("data"))
    } else {
        let base = std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/share"))
            .join("zenpie");
        Some(suffix(base))
    }
}

/// 无损一次性迁移：将 `legacy_data` 中的核心真源按新布局复制到 `target`（不删除 `legacy_data`）。
pub fn migrate_legacy_from(
    legacy_data: &Path,
    target: &Dirs,
) -> io::Result<Option<MigrationReport>> {
    let marker = target.state.join("migrated-from.json");
    if marker.is_file() {
        return Ok(None);
    }
    // 目标已有有效数据则跳过迁移
    if target.data.join("gateway.json").is_file() || target.plugins().is_dir() {
        return Ok(None);
    }
    // 源目录必须存在有效 gateway.json 或 plugins/
    let has_legacy =
        legacy_data.join("gateway.json").is_file() || legacy_data.join("plugins").is_dir();
    if !has_legacy || legacy_data == target.data {
        return Ok(None);
    }

    target.ensure()?;
    let mut copied = Vec::new();

    // 迁入 config/ 的明文配置
    for name in ["plugin-sources.toml", "update-prefs.json"] {
        let src = legacy_data.join(name);
        if src.is_file() {
            let dst = target.config.join(name);
            if !dst.exists() {
                let bytes = fs::read(&src)?;
                crate::atomic_write(&dst, &bytes)?;
                copied.push(format!("config/{name}"));
            }
        }
    }

    // 迁入 data/ 的业务真源与敏感文件
    const RESTRICTED_FILES: &[&str] = &[
        "gateway.json",
        "master.key",
        "trust-ledger.toml",
        "agent-trust-ledger.toml",
    ];
    const DATA_FILES: &[&str] = &[
        "gateway.json",
        "master.key",
        "trust-ledger.toml",
        "agent-trust-ledger.toml",
        "agent-active.json",
        "agent-settings.json",
        "desktop-nodes.json",
        "admin.key",
    ];
    for name in DATA_FILES {
        let src = legacy_data.join(name);
        if src.is_file() {
            let dst = target.data.join(name);
            if !dst.exists() {
                let bytes = fs::read(&src)?;
                if RESTRICTED_FILES.contains(name) {
                    crate::atomic_write_restricted(&dst, &bytes)?;
                } else {
                    crate::atomic_write(&dst, &bytes)?;
                }
                copied.push(format!("data/{name}"));
            }
        }
    }

    for dir_name in ["plugin-state", "plugins", "agent-snapshots", "update"] {
        let src = legacy_data.join(dir_name);
        if src.is_dir() {
            let dst = target.data.join(dir_name);
            copy_dir_recursive(&src, &dst)?;
            copied.push(format!("data/{dir_name}/"));
        }
    }

    // 校验关键文件存在
    if legacy_data.join("gateway.json").is_file() && !target.data.join("gateway.json").is_file() {
        return Err(io::Error::other("迁移校验失败：目标缺少 gateway.json"));
    }

    let report = MigrationReport {
        schema_version: 1,
        legacy_data_dir: legacy_data.display().to_string(),
        migrated_at: crate::now_unix_secs(),
        copied_entries: copied,
    };
    let bytes = serde_json::to_vec_pretty(&report)
        .map_err(|e| io::Error::other(format!("序列化迁移报告失败：{e}")))?;
    crate::atomic_write(&marker, &bytes)?;
    Ok(Some(report))
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ft = entry.file_type()?;
        if ft.is_symlink() {
            // 安全原则：绝不跟随或盲目复制符号链接，防止目录逃逸
            continue;
        }
        let target_path = dst.join(entry.file_name());
        if ft.is_dir() {
            copy_dir_recursive(&entry.path(), &target_path)?;
        } else if ft.is_file() && !target_path.exists() {
            fs::copy(entry.path(), target_path)?;
        }
    }
    Ok(())
}

/// 当前用户主目录（Windows 去掉 `\\?\` 前缀）。
pub fn home_dir() -> Option<PathBuf> {
    let raw = if cfg!(windows) {
        std::env::var_os("USERPROFILE")
    } else {
        std::env::var_os("HOME")
    };
    raw.filter(|v| !v.is_empty())
        .map(|p| dunce::simplified(Path::new(&p)).to_path_buf())
}

/// Unix 上把目录权限收紧为仅当前用户可访问；Windows 依赖用户目录默认 ACL。
pub fn restrict_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    let _ = path;
    Ok(())
}

/// Unix 上把文件权限收紧为 `0600`。
pub fn restrict_file(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    let _ = path;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn under_root_layout() {
        let d = Dirs::under(Path::new("/tmp/zp"));
        assert_eq!(d.config, Path::new("/tmp/zp/config"));
        assert_eq!(d.data, Path::new("/tmp/zp/data"));
        assert_eq!(d.state, Path::new("/tmp/zp/state"));
        assert_eq!(d.cache, Path::new("/tmp/zp/cache"));
        assert_eq!(d.logs, Path::new("/tmp/zp/logs"));
        assert_eq!(d.plugins(), Path::new("/tmp/zp/data/plugins"));
        assert_eq!(
            d.network_config_path(),
            Path::new("/tmp/zp/config/network.toml")
        );
        assert_eq!(d.runtime, Path::new("/tmp/zp/run"));
        assert_eq!(d.root_dir(), Path::new("/tmp/zp"));
    }

    #[test]
    fn ensure_creates_and_restricts() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let d = Dirs::under(tmp.path());
        d.ensure().expect("ensure");
        assert!(d.config.is_dir());
        assert!(d.plugins().is_dir());
        assert!(d.state.is_dir());
        assert!(d.cache.is_dir());
        assert!(d.logs.is_dir());
        assert!(d.runtime.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for dir in [&d.runtime, &d.data, &d.logs] {
                let mode = fs::metadata(dir).expect("meta").permissions().mode();
                assert_eq!(mode & 0o777, 0o700);
            }
        }
    }

    #[test]
    fn migrates_legacy_non_destructively_and_only_once() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let legacy = tmp.path().join("legacy");
        fs::create_dir_all(legacy.join("plugins/demo")).expect("mkdir");
        fs::write(legacy.join("gateway.json"), b"{\"schema_version\":1}").expect("gw");
        fs::write(legacy.join("plugin-sources.toml"), b"schema_version = 1\n").expect("src");
        fs::write(legacy.join("plugins/demo/plugin.toml"), b"id = \"demo\"").expect("plg");

        let target = Dirs::under(&tmp.path().join("new-home"));
        let report = migrate_legacy_from(&legacy, &target)
            .expect("migrate")
            .expect("performed");
        assert_eq!(report.schema_version, 1);
        assert!(target.data.join("gateway.json").is_file());
        assert!(target.config.join("plugin-sources.toml").is_file());
        assert!(target.plugins().join("demo/plugin.toml").is_file());
        assert!(target.state.join("migrated-from.json").is_file());
        // 绝不删除旧目录
        assert!(legacy.join("gateway.json").is_file());

        // 二次执行幂等跳过
        let second = migrate_legacy_from(&legacy, &target).expect("second");
        assert!(second.is_none());
    }
}
