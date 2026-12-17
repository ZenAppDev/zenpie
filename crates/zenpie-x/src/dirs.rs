//! 三平台统一标准目录 `~/.zenpie/`（docs/architecture/09-persistence-and-caching.md 的「目录分工」一节）。
//!
//! | 平台 | 默认根目录 |
//! | --- | --- |
//! | macOS / Linux | `~/.zenpie/` |
//! | Windows | `%USERPROFILE%\.zenpie\`（落盘前剥离 `\\?\`） |
//!
//! 统一划分为 6 个职责分明的子目录：`config/`、`data/`、`state/`、`cache/`、`logs/`、`run/`。
//! 设置 `ZENPIE_HOME=<dir>` 时全部目录收拢到该目录下（测试、便携模式与容器用），
//! 这是 e2e 隔离真实用户目录的唯一入口（docs/architecture/05-e2e-testing.md 的「五层测试」一节）。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// 一个实例的全部标准目录（docs/architecture/09-persistence-and-caching.md 的「目录分工」一节）。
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

    /// 从 `data/` 目录路径反推完整标准目录（当末段非 `data` 时兼容自定义数据根目录）。
    pub fn from_data_dir(data_dir: &Path) -> Self {
        let data_dir = dunce::simplified(data_dir);
        if data_dir.file_name().and_then(|n| n.to_str()) == Some("data")
            && let Some(parent) = data_dir.parent()
            && !parent.as_os_str().is_empty()
        {
            return Self::under(parent);
        }
        Self {
            config: data_dir.to_path_buf(),
            state: data_dir.to_path_buf(),
            cache: data_dir.join("cache"),
            logs: data_dir.join("logs"),
            runtime: data_dir.join("run"),
            data: data_dir.to_path_buf(),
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

    /// 桌面端 UI 持久化配置：`<config>/desktop.json`。
    pub fn desktop_config_path(&self) -> PathBuf {
        self.config.join("desktop.json")
    }

    /// 全局受管指令规则正文：`<config>/AGENTS.md`（docs/architecture/11-cross-device-sync.md）。
    pub fn global_agents_md_path(&self) -> PathBuf {
        self.config.join("AGENTS.md")
    }

    /// 可选额外 `AGENTS.md` 规则模板目录：`<config>/agents-md`（docs/architecture/11-cross-device-sync.md）。
    pub fn agents_md_dir(&self) -> PathBuf {
        self.config.join("agents-md")
    }

    /// OTA 更新偏好：`<config>/update-prefs.json`。
    pub fn update_prefs_path(&self) -> PathBuf {
        self.config.join("update-prefs.json")
    }

    /// 跨设备同步配置：`<config>/sync.toml`（docs/architecture/11-cross-device-sync.md 的「规则」一节）。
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

    /// 跨设备同步加密密钥文件（`0600`）：`<data>/sync.key`（docs/architecture/11-cross-device-sync.md 的「规则」一节）。
    pub fn sync_key_path(&self) -> PathBuf {
        self.data.join("sync.key")
    }

    /// 可选 HTTPS Git 同步令牌文件（`0600`，仅本机读取，严禁入仓）：`<data>/sync-git.token`。
    pub fn sync_git_token_path(&self) -> PathBuf {
        self.data.join("sync-git.token")
    }

    /// 跨设备同步基线与冲突状态账本：`<state>/sync-state.json`（docs/architecture/11-cross-device-sync.md 的「冲突怎么处理」一节）。
    pub fn sync_state_path(&self) -> PathBuf {
        self.state.join("sync-state.json")
    }

    /// 跨设备同步进程独占锁：`<runtime>/sync.lock`（docs/architecture/11-cross-device-sync.md 的「规则」一节）。
    pub fn sync_lock_path(&self) -> PathBuf {
        self.runtime.join("sync.lock")
    }

    /// 订阅源已读基线：`<state>/discovery-seen.json`（与 `cache/` 物理分离）。
    pub fn discovery_seen_path(&self) -> PathBuf {
        self.state.join("discovery-seen.json")
    }

    /// Agent 最近同步快照索引：`<state>/agent-sync-state.json`。
    pub fn agent_sync_state_path(&self) -> PathBuf {
        self.state.join("agent-sync-state.json")
    }

    /// 本机 Agent 启动包装索引（`0600` 普通文件，不含明文密钥）：`<data>/agent-launchers.json`。
    pub fn agent_launchers_path(&self) -> PathBuf {
        self.data.join("agent-launchers.json")
    }

    /// KeyPool 冷却与失效状态：`<state>/keypool-health.json`。
    pub fn keypool_health_path(&self) -> PathBuf {
        self.state.join("keypool-health.json")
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
}
