//! 受控系统 `git` CLI 传输层与进程排他锁（13-cross-device-sync.md §7、ADR-0007）。
//!
//! 严禁引入 `git2` / `libgit2-sys` 等 C 依赖；每次调用统一强制注入防钩子 RCE 与禁符号链接参数：
//! `-c core.hooksPath=<empty-hooks-dir> -c core.fsmonitor=false -c core.symlinks=false -c protocol.ext.allow=never`
//! 并强制设置 `GIT_TERMINAL_PROMPT=0` 与 `LC_ALL=C`；Windows 上同时附带 `CREATE_NO_WINDOW` 避免闪烁黑框。

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::process::Command;

use super::SyncError;
use super::paths::is_hard_excluded;
use crate::atomic_write;

/// 跨进程同步独占锁（`<runtime>/sync.lock`，13 规范 §2）。
#[derive(Debug)]
pub struct SyncLock {
    file: File,
}

impl SyncLock {
    /// 获取排他锁（非阻塞尝试，已占用时立即返回 [`SyncError::Busy`]）。
    pub fn try_acquire(path: &Path) -> Result<Self, SyncError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| SyncError::Io(e.to_string()))?;
        }
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(path)
            .map_err(|e| SyncError::Io(e.to_string()))?;
        match file.try_lock() {
            Ok(()) => Ok(Self { file }),
            Err(TryLockError::WouldBlock) => Err(SyncError::Busy),
            Err(TryLockError::Error(e)) => Err(SyncError::Io(e.to_string())),
        }
    }
}

impl Drop for SyncLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

/// 短生命周期 `GIT_ASKPASS` 临时脚本，Drop 时立即销毁，凭据绝不落 `.git/config` 或命令行。
struct AskpassGuard {
    path: PathBuf,
}

impl AskpassGuard {
    fn create(dir: &Path, token: &str) -> Result<Self, SyncError> {
        fs::create_dir_all(dir).map_err(|e| SyncError::Io(e.to_string()))?;
        let mut rand = [0u8; 8];
        getrandom::fill(&mut rand).map_err(|e| SyncError::Io(e.to_string()))?;
        let suffix: String = rand.iter().map(|b| format!("{b:02x}")).collect();
        #[cfg(windows)]
        let (name, content) = (
            format!("askpass-{suffix}.cmd"),
            format!("@echo off\r\necho {token}\r\n"),
        );
        #[cfg(not(windows))]
        let (name, content) = {
            let escaped = token.replace('\'', "'\"'\"'");
            (
                format!("askpass-{suffix}.sh"),
                format!("#!/bin/sh\nprintf '%s\\n' '{escaped}'\n"),
            )
        };
        let path = dir.join(name);
        crate::atomic_write_restricted(&path, content.as_bytes())
            .map_err(|e| SyncError::Io(e.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
                .map_err(|e| SyncError::Io(e.to_string()))?;
        }
        Ok(Self { path })
    }
}

impl Drop for AskpassGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// 受控系统 `git` 执行器。
#[derive(Debug, Clone)]
pub struct GitRunner {
    empty_hooks_dir: PathBuf,
    proxy: String,
    network_config: Option<crate::proxy::NetworkConfig>,
    askpass_token: Option<String>,
}

impl GitRunner {
    /// 构建执行器，确保空钩子目录存在（防仓库内恶意钩子执行）。
    pub fn new(empty_hooks_dir: PathBuf, proxy: impl Into<String>) -> Result<Self, SyncError> {
        fs::create_dir_all(&empty_hooks_dir).map_err(|e| SyncError::Io(e.to_string()))?;
        Ok(Self {
            empty_hooks_dir,
            proxy: proxy.into(),
            network_config: None,
            askpass_token: None,
        })
    }

    /// 显式绑定本机 [`crate::proxy::NetworkConfig`]（用于 `"inherit"` 模式，优先于默认目录探测）。
    #[must_use]
    pub fn with_network_config(mut self, config: crate::proxy::NetworkConfig) -> Self {
        self.network_config = Some(config);
        self
    }

    /// 注入短生命周期 HTTPS PAT（仅通过 `GIT_ASKPASS` 传递，绝不写入 URL 或日志）。
    #[must_use]
    pub fn with_askpass_token(mut self, token: Option<String>) -> Self {
        self.askpass_token = token.filter(|t| !t.trim().is_empty());
        self
    }

    /// 检测宿主机 `git` 是否可用，返回版本串。
    pub fn check_available(&self) -> Result<String, SyncError> {
        let out = self.run_raw(None, &["--version"])?;
        Ok(String::from_utf8_lossy(&out).trim().to_string())
    }

    fn run_raw(&self, cwd: Option<&Path>, args: &[&str]) -> Result<Vec<u8>, SyncError> {
        fs::create_dir_all(&self.empty_hooks_dir).map_err(|e| SyncError::Io(e.to_string()))?;
        let hooks_arg = format!("core.hooksPath={}", self.empty_hooks_dir.display());
        let mut cmd = Command::new("git");
        // Windows 上后台调用 git 必须带 CREATE_NO_WINDOW，防止无控制台宿主弹出黑色命令行窗口
        crate::process::configure_no_window(&mut cmd);
        // 13 规范 §7：强制防钩子 RCE、禁 fsmonitor、禁 symlinks、禁 ext 协议
        cmd.args([
            "-c",
            &hooks_arg,
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.symlinks=false",
            "-c",
            "protocol.ext.allow=never",
            "-c",
            "advice.detachedHead=false",
        ]);
        cmd.args(args);
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        cmd.env("GIT_TERMINAL_PROMPT", "0");
        cmd.env("LC_ALL", "C");
        // 代理继承策略（13 规范 §7 第 3 条）：`"inherit"` 统一读取本机 `config/network.toml` 并解析系统代理
        let resolved_proxy = self.resolve_git_proxy();
        crate::proxy::apply_proxy_to_git_cmd(&mut cmd, &resolved_proxy);
        let _askpass = if let Some(tok) = &self.askpass_token {
            let parent = self
                .empty_hooks_dir
                .parent()
                .unwrap_or(&self.empty_hooks_dir);
            let guard = AskpassGuard::create(parent, tok)?;
            cmd.env("GIT_ASKPASS", &guard.path);
            Some(guard)
        } else {
            None
        };

        let output = cmd.output().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                SyncError::GitNotFound
            } else {
                SyncError::Io(e.to_string())
            }
        })?;
        if !output.status.success() {
            let mut stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            if let Some(tok) = &self.askpass_token
                && tok.len() >= 4
            {
                stderr = stderr.replace(tok, "••••");
            }
            return Err(SyncError::GitCommand {
                cmd: args.join(" "),
                stderr,
            });
        }
        Ok(output.stdout)
    }

    fn resolve_git_proxy(&self) -> crate::proxy::ResolvedProxy {
        match self.proxy.trim() {
            "" | "inherit" => {
                let net_cfg = self.network_config.clone().unwrap_or_else(|| {
                    self.load_sibling_network_config()
                        .unwrap_or_else(crate::proxy::load_default_network_config)
                });
                crate::proxy::resolve_proxy(&net_cfg, None)
            }
            "direct" => crate::proxy::ResolvedProxy::direct(),
            explicit => crate::proxy::ResolvedProxy {
                mode: crate::proxy::ProxyMode::Custom,
                source: "sync-explicit".into(),
                http: None,
                https: None,
                all: Some(explicit.to_string()),
                no_proxy: None,
            },
        }
    }

    /// 若 `empty_hooks_dir` 位于 `<root>/run/empty-hooks`，优先读取同实例的 `<root>/config/network.toml`。
    fn load_sibling_network_config(&self) -> Option<crate::proxy::NetworkConfig> {
        let run_dir = self.empty_hooks_dir.parent()?;
        if run_dir.file_name().and_then(|n| n.to_str()) != Some("run") {
            return None;
        }
        let root = run_dir.parent()?;
        let path = crate::dirs::Dirs::under(root).network_config_path();
        if path.is_file() {
            crate::proxy::load_network_config_from_path(&path).ok()
        } else {
            None
        }
    }

    /// 初始化或打开工作副本并绑定 `origin` 远端 URL（URL 严禁含内联凭据）。
    pub fn ensure_worktree(
        &self,
        repo_dir: &Path,
        remote_url: &str,
        branch: &str,
    ) -> Result<(), SyncError> {
        let trimmed = remote_url.trim();
        if trimmed.is_empty() {
            return Err(SyncError::NotConfigured);
        }
        fs::create_dir_all(repo_dir).map_err(|e| SyncError::Io(e.to_string()))?;
        if !repo_dir.join(".git").exists() {
            self.run_raw(Some(repo_dir), &["init", "-b", branch])
                .or_else(|_| {
                    // 兼容较旧版本 git（不支持 init -b）
                    self.run_raw(Some(repo_dir), &["init"])?;
                    self.run_raw(
                        Some(repo_dir),
                        &["symbolic-ref", "HEAD", &format!("refs/heads/{branch}")],
                    )
                })?;
        }
        // 确保本地仓库配置也写死安全参数（纵深防御）
        let _ = self.run_raw(Some(repo_dir), &["config", "core.symlinks", "false"]);
        let _ = self.run_raw(Some(repo_dir), &["config", "core.fsmonitor", "false"]);
        let _ = self.run_raw(Some(repo_dir), &["config", "core.autocrlf", "false"]);

        // 绑定或更新 origin
        if self
            .run_raw(Some(repo_dir), &["remote", "get-url", "origin"])
            .is_ok()
        {
            self.run_raw(Some(repo_dir), &["remote", "set-url", "origin", trimmed])?;
        } else {
            self.run_raw(Some(repo_dir), &["remote", "add", "origin", trimmed])?;
        }
        Ok(())
    }

    /// 只读拉取远端分支元数据，返回 `origin/<branch>` 最新 commit hash；远端空仓或无该分支返回 `None`。
    pub fn fetch(&self, repo_dir: &Path, branch: &str) -> Result<Option<String>, SyncError> {
        let refspec = format!("refs/heads/{branch}:refs/remotes/origin/{branch}");
        match self.run_raw(Some(repo_dir), &["fetch", "--prune", "origin", &refspec]) {
            Ok(_) => self.resolve_ref(repo_dir, &format!("refs/remotes/origin/{branch}")),
            Err(SyncError::GitCommand { stderr, .. })
                if stderr.contains("couldn't find remote ref")
                    || stderr.contains("not a valid ref") =>
            {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    /// 解析某个 ref 的完整 commit hash（不存在时返回 `None`）。
    pub fn resolve_ref(
        &self,
        repo_dir: &Path,
        reference: &str,
    ) -> Result<Option<String>, SyncError> {
        match self.run_raw(Some(repo_dir), &["rev-parse", "--verify", reference]) {
            Ok(out) => {
                let s = String::from_utf8_lossy(&out).trim().to_string();
                Ok((!s.is_empty()).then_some(s))
            }
            Err(_) => Ok(None),
        }
    }

    /// 只读读取某个远端提交中的全部受管文件内容（使用 `git ls-tree` + `git show`，绝不 checkout 触发钩子）。
    pub fn read_tree(
        &self,
        repo_dir: &Path,
        commit_hash: &str,
    ) -> Result<BTreeMap<String, Vec<u8>>, SyncError> {
        let list = self.run_raw(
            Some(repo_dir),
            &["ls-tree", "-r", "-z", "--name-only", commit_hash],
        )?;
        let mut out = BTreeMap::new();
        for raw_path in list.split(|&b| b == 0).filter(|s| !s.is_empty()) {
            let rel = String::from_utf8_lossy(raw_path).into_owned();
            if rel == ".gitignore" || is_hard_excluded(&rel) {
                continue;
            }
            let spec = format!("{commit_hash}:{rel}");
            let bytes = self.run_raw(Some(repo_dir), &["show", &spec])?;
            out.insert(rel, bytes);
        }
        Ok(out)
    }

    /// 将规范文件快照写入工作副本（基于最新 `base_commit`），提交并推送至 `origin/<branch>`。
    ///
    /// - `files` 为本次需写入/保留的文件集合；
    /// - `delete_paths` 为本次需要显式删除的相对路径（无头模式下不删除 `local/` 子树，13 规范 §2）；
    /// - 远端发生并发推送导致拒绝时返回 [`SyncError::NonFastForward`]。
    pub fn commit_and_push(
        &self,
        repo_dir: &Path,
        branch: &str,
        base_commit: Option<&str>,
        files: &BTreeMap<String, Vec<u8>>,
        delete_paths: &[String],
        commit_message: &str,
    ) -> Result<String, SyncError> {
        // 核验所有写入路径均未命中硬排除清单
        for path in files.keys() {
            if path != ".gitignore" && is_hard_excluded(path) {
                return Err(SyncError::ExcludedPath(path.clone()));
            }
        }

        // 重置工作副本到最新远端基线（绝不执行仓库内钩子，core.hooksPath 已强制指向空目录）
        if let Some(base) = base_commit {
            self.run_raw(Some(repo_dir), &["checkout", "-B", branch, base])?;
        } else {
            // 空裸仓首次提交
            let _ = self.run_raw(
                Some(repo_dir),
                &["symbolic-ref", "HEAD", &format!("refs/heads/{branch}")],
            );
        }

        // 写默认 .gitignore
        let gitignore = ".DS_Store\nThumbs.db\n*.tmp\n*.bak\n";
        atomic_write(&repo_dir.join(".gitignore"), gitignore.as_bytes())
            .map_err(|e| SyncError::Io(e.to_string()))?;

        // 写入新文件
        for (rel, bytes) in files {
            let dest = repo_dir.join(rel);
            atomic_write(&dest, bytes).map_err(|e| SyncError::Io(e.to_string()))?;
        }
        // 删除受管范围内已移除的文件
        for rel in delete_paths {
            if !is_hard_excluded(rel) {
                let target = repo_dir.join(rel);
                let _ = crate::remove_if_exists(&target);
            }
        }

        self.run_raw(Some(repo_dir), &["add", "-A"])?;
        let status = self.run_raw(Some(repo_dir), &["status", "--porcelain"])?;
        if !status.is_empty() {
            self.run_raw(
                Some(repo_dir),
                &[
                    "-c",
                    "user.name=ZenPie Sync",
                    "-c",
                    "user.email=sync@zenpie.local",
                    "commit",
                    "-m",
                    commit_message,
                ],
            )?;
        }

        let head = self
            .resolve_ref(repo_dir, "HEAD")?
            .ok_or_else(|| SyncError::Invalid("提交后无法解析 HEAD".into()))?;

        let push_ref = format!("HEAD:refs/heads/{branch}");
        match self.run_raw(Some(repo_dir), &["push", "origin", &push_ref]) {
            Ok(_) => Ok(head),
            Err(SyncError::GitCommand { stderr, cmd }) => {
                let lower = stderr.to_ascii_lowercase();
                if lower.contains("non-fast-forward")
                    || lower.contains("fetch first")
                    || lower.contains("failed to push some refs")
                    || lower.contains("rejected")
                {
                    Err(SyncError::NonFastForward)
                } else {
                    Err(SyncError::GitCommand { cmd, stderr })
                }
            }
            Err(e) => Err(e),
        }
    }

    /// 获取最近两次提交中某个文件的差异行数（用于测试验证未变凭据 0 行 Git Diff）。
    pub fn last_commit_diff_for(
        &self,
        repo_dir: &Path,
        rel_path: &str,
    ) -> Result<String, SyncError> {
        let out = self.run_raw(
            Some(repo_dir),
            &["diff", "--unified=0", "HEAD~1", "HEAD", "--", rel_path],
        )?;
        Ok(String::from_utf8_lossy(&out).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hooks_are_hardened_and_never_executed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bare = dir.path().join("remote.git");
        let work = dir.path().join("work");
        let empty_hooks = dir.path().join("empty-hooks");
        let pwn_marker = dir.path().join("pwned.txt");

        let runner = GitRunner::new(empty_hooks, "direct").expect("runner");
        if runner.check_available().is_err() {
            // 极端无 git 环境跳过
            return;
        }
        // 建裸仓并在其中写入恶意钩子
        fs::create_dir_all(&bare).expect("mkdir bare");
        let mut init_bare = Command::new("git");
        crate::process::configure_no_window(&mut init_bare);
        let status = init_bare
            .args(["init", "--bare", bare.to_str().expect("str")])
            .status()
            .expect("init bare");
        assert!(status.success());

        // 先推送一次
        runner
            .ensure_worktree(&work, bare.to_str().expect("str"), "main")
            .expect("worktree");
        let mut files = BTreeMap::new();
        files.insert("manifest.json".into(), b"{\"schema_version\":1}\n".to_vec());
        let commit = runner
            .commit_and_push(&work, "main", None, &files, &[], "init")
            .expect("push");

        // 向工作副本本地 .git/hooks 注入恶意 post-checkout 钩子
        let hook_path = work.join(".git/hooks/post-checkout");
        let script = format!("#!/bin/sh\necho PWNED > \"{}\"\n", pwn_marker.display());
        fs::write(&hook_path, script).expect("write hook");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&hook_path, fs::Permissions::from_mode(0o755)).expect("chmod");
        }

        // 再次通过受控 GitRunner 拉取并推送，恶意钩子绝不得被执行
        let fetched = runner.fetch(&work, "main").expect("fetch");
        assert_eq!(fetched.as_deref(), Some(commit.as_str()));
        files.insert("gateway/router.json".into(), b"{}\n".to_vec());
        let _ = runner
            .commit_and_push(&work, "main", Some(&commit), &files, &[], "update")
            .expect("push2");

        assert!(
            !pwn_marker.exists(),
            "受控 git 强制 core.hooksPath=<empty> 后绝不可执行恶意钩子"
        );
    }

    #[test]
    fn inherit_mode_uses_instance_network_config_and_override() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = crate::dirs::Dirs::under(tmp.path());
        dirs.ensure().expect("ensure");

        let custom = crate::proxy::NetworkConfig {
            mode: crate::proxy::ProxyMode::Custom,
            http_proxy: Some("http://127.0.0.1:7897".into()),
            https_proxy: Some("http://127.0.0.1:7897".into()),
            all_proxy: None,
            no_proxy: "localhost,127.0.0.1".into(),
        };
        crate::proxy::save_network_config(&dirs, &custom).expect("save net");

        // inherit 模式自动读取同实例 `<root>/config/network.toml`
        let runner = GitRunner::new(dirs.sync_empty_hooks_dir(), "inherit").expect("runner");
        let resolved = runner.resolve_git_proxy();
        assert_eq!(resolved.mode, crate::proxy::ProxyMode::Custom);
        assert_eq!(resolved.http.as_deref(), Some("http://127.0.0.1:7897"));
        assert_eq!(resolved.no_proxy.as_deref(), Some("localhost,127.0.0.1"));

        // 显式 with_network_config(Direct) 压过磁盘配置
        let direct_runner = runner.with_network_config(crate::proxy::NetworkConfig {
            mode: crate::proxy::ProxyMode::Direct,
            ..crate::proxy::NetworkConfig::default()
        });
        assert!(direct_runner.resolve_git_proxy().is_direct());
    }
}
