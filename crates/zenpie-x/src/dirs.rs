//! 三平台标准目录（01-architecture.md §2.2「标准目录划分」）。
//!
//! | 平台 | data | cache | state / logs |
//! | --- | --- | --- | --- |
//! | macOS | `~/Library/Application Support/ZenPie` | `~/Library/Caches/ZenPie` | `~/Library/Logs/ZenPie` |
//! | Windows | `%LOCALAPPDATA%\ZenPie\data` | `%LOCALAPPDATA%\ZenPie\cache` | `%LOCALAPPDATA%\ZenPie\logs` |
//! | Linux | `$XDG_DATA_HOME/zenpie` | `$XDG_CACHE_HOME/zenpie` | `$XDG_STATE_HOME/zenpie` |
//!
//! 设置 `ZENPIE_HOME=<dir>` 时全部目录收拢到该目录下（测试、便携模式与容器用），
//! 这是 e2e 隔离真实用户目录的唯一入口（06-e2e-testing.md Layer B / C）。

use std::path::{Path, PathBuf};

/// 一个实例的全部标准目录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dirs {
    /// 持久数据：配置、加密凭据、信任账本、插件目录。
    pub data: PathBuf,
    /// 可丢弃缓存：索引快照、下载暂存。
    pub cache: PathBuf,
    /// 运行状态：崩溃探针、安全模式、日志。
    pub state: PathBuf,
    /// 运行期：IPC 套接字、单实例锁。
    pub runtime: PathBuf,
}

impl Dirs {
    /// 全部收拢到 `root` 下（`ZENPIE_HOME` 与测试用）。
    pub fn under(root: &Path) -> Self {
        Self {
            data: root.join("data"),
            cache: root.join("cache"),
            state: root.join("state"),
            runtime: root.join("run"),
        }
    }

    /// 解析当前进程应使用的目录：`ZENPIE_HOME` 优先，否则平台标准目录。
    /// `instance` 为实例名（默认 `None`；dev 实例传 `Some("dev")`），用于隔离多份数据。
    pub fn resolve(instance: Option<&str>) -> std::io::Result<Self> {
        if let Some(root) = std::env::var_os("ZENPIE_HOME").filter(|v| !v.is_empty()) {
            let root = PathBuf::from(root);
            return Ok(match instance {
                Some(i) => Self::under(&root.join(i)),
                None => Self::under(&root),
            });
        }
        let suffix = |base: PathBuf| match instance {
            Some(i) => base.join(i),
            None => base,
        };
        let home = home_dir().ok_or_else(|| std::io::Error::other("无法确定用户主目录"))?;
        let dirs = if cfg!(target_os = "macos") {
            let lib = home.join("Library");
            Self {
                data: suffix(lib.join("Application Support/ZenPie")),
                cache: suffix(lib.join("Caches/ZenPie")),
                state: suffix(lib.join("Logs/ZenPie")),
                runtime: suffix(lib.join("Application Support/ZenPie/run")),
            }
        } else if cfg!(windows) {
            let base = std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join("AppData/Local"))
                .join("ZenPie");
            let base = suffix(base);
            Self {
                data: base.join("data"),
                cache: base.join("cache"),
                state: base.join("logs"),
                runtime: base.join("run"),
            }
        } else {
            let xdg = |var: &str, fallback: &str| {
                std::env::var_os(var)
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
                    .unwrap_or_else(|| home.join(fallback))
            };
            let runtime = std::env::var_os("XDG_RUNTIME_DIR")
                .filter(|v| !v.is_empty())
                .map(|r| PathBuf::from(r).join("zenpie"))
                .unwrap_or_else(|| xdg("XDG_STATE_HOME", ".local/state").join("zenpie/run"));
            Self {
                data: suffix(xdg("XDG_DATA_HOME", ".local/share").join("zenpie")),
                cache: suffix(xdg("XDG_CACHE_HOME", ".cache").join("zenpie")),
                state: suffix(xdg("XDG_STATE_HOME", ".local/state").join("zenpie")),
                runtime: suffix(runtime),
            }
        };
        Ok(dirs)
    }

    /// 插件安装目录：`<data>/plugins`。
    pub fn plugins(&self) -> PathBuf {
        self.data.join("plugins")
    }

    /// 创建全部目录（Unix 上运行期目录权限收紧为 `0700`）。
    pub fn ensure(&self) -> std::io::Result<()> {
        for d in [&self.data, &self.cache, &self.state, &self.runtime] {
            std::fs::create_dir_all(d)?;
        }
        std::fs::create_dir_all(self.plugins())?;
        restrict_dir(&self.runtime)?;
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
pub fn restrict_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    let _ = path;
    Ok(())
}

/// Unix 上把文件权限收紧为 `0600`。
pub fn restrict_file(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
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
        assert_eq!(d.data, Path::new("/tmp/zp/data"));
        assert_eq!(d.plugins(), Path::new("/tmp/zp/data/plugins"));
        assert_eq!(d.runtime, Path::new("/tmp/zp/run"));
    }

    #[test]
    fn ensure_creates_and_restricts() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let d = Dirs::under(tmp.path());
        d.ensure().expect("ensure");
        assert!(d.plugins().is_dir() && d.runtime.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&d.runtime)
                .expect("meta")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o700);
        }
    }
}
