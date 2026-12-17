use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dirs {
    pub config: PathBuf,
    pub data: PathBuf,
    pub state: PathBuf,
    pub cache: PathBuf,
    pub logs: PathBuf,
    pub runtime: PathBuf,
}

impl Dirs {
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

    pub fn root_dir(&self) -> PathBuf {
        self.data
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.data.clone())
    }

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

    pub fn plugins(&self) -> PathBuf {
        self.data.join("plugins")
    }

    pub fn plugin_sources_path(&self) -> PathBuf {
        self.config.join("plugin-sources.toml")
    }

    pub fn desktop_config_path(&self) -> PathBuf {
        self.config.join("desktop.json")
    }

    pub fn global_agents_md_path(&self) -> PathBuf {
        self.config.join("AGENTS.md")
    }

    pub fn agents_md_dir(&self) -> PathBuf {
        self.config.join("agents-md")
    }

    pub fn update_prefs_path(&self) -> PathBuf {
        self.config.join("update-prefs.json")
    }

    pub fn sync_config_path(&self) -> PathBuf {
        self.config.join("sync.toml")
    }

    pub fn network_config_path(&self) -> PathBuf {
        self.config.join("network.toml")
    }

    pub fn profiles_dir(&self) -> PathBuf {
        self.config.join("profiles")
    }

    pub fn sync_key_path(&self) -> PathBuf {
        self.data.join("sync.key")
    }

    pub fn sync_git_token_path(&self) -> PathBuf {
        self.data.join("sync-git.token")
    }

    pub fn sync_state_path(&self) -> PathBuf {
        self.state.join("sync-state.json")
    }

    pub fn sync_lock_path(&self) -> PathBuf {
        self.runtime.join("sync.lock")
    }

    pub fn discovery_seen_path(&self) -> PathBuf {
        self.state.join("discovery-seen.json")
    }

    pub fn agent_sync_state_path(&self) -> PathBuf {
        self.state.join("agent-sync-state.json")
    }

    pub fn agent_launchers_path(&self) -> PathBuf {
        self.data.join("agent-launchers.json")
    }

    pub fn keypool_health_path(&self) -> PathBuf {
        self.state.join("keypool-health.json")
    }

    pub fn scan_index_path(&self) -> PathBuf {
        self.cache.join("scan-index.json")
    }

    pub fn packages_cache_dir(&self) -> PathBuf {
        self.cache.join("packages")
    }

    pub fn ota_cache_path(&self) -> PathBuf {
        self.cache.join("ota-latest.json")
    }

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

pub fn home_dir() -> Option<PathBuf> {
    let raw = if cfg!(windows) {
        std::env::var_os("USERPROFILE")
    } else {
        std::env::var_os("HOME")
    };
    raw.filter(|v| !v.is_empty())
        .map(|p| dunce::simplified(Path::new(&p)).to_path_buf())
}

pub fn restrict_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    let _ = path;
    Ok(())
}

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
