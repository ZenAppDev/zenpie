//! 受控浏览器扩展薄中继服务（[`BrowserRelayService`] 生产实现）。
//!
//! 职责边界严格保持“薄传输原语 + 安全守门”：
//! - 推理面 `/v1/browser/extension` WebSocket：校验活跃 `browser_relay` 插件、`Origin` 仅允许
//!   `chrome-extension://` / `moz-extension://`、首帧专用 Browser Key（`zpb_...`）常量时间认证；
//! - 连接表与请求/响应关联：维护 `conn_id -> WS`、oneshot 请求关联、超时与断连立即清理、
//!   RFC 6455 Ping/Pong + JSON `ping`/`pong` 保活；
//! - 插件生命周期联动：`refresh_plugins` / `reload_plugin` / `remove_plugin` 停用、重载或卸载
//!   `browser_relay` 插件时立即断开连接、失败在途调用并清空 `mem.*` 易失状态；
//! - 受控扩展释放与打包：读取已激活插件 `assets/ext/`，注入 `zenpie-config.js` 后原子释放或打包 Zip。

pub(crate) mod ext;
pub(crate) mod keys;
pub(crate) mod routes;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_ws;
pub(crate) mod ws;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};
use zenpie_api::paths;
use zenpie_core::crypto::MasterKey;
use zenpie_host::bus::{BoxFuture, ErrorCode, PluginError};
use zenpie_host::wasm::{BrowserRelayService, DirStorage, PluginStorage};
use zenpie_x::dirs::Dirs;

use self::ext::{
    EXTENSION_SUBDIR, ZIP_FILENAME, atomic_install_extension, build_extension_zip,
    is_extension_installed, normalize_ws_url, read_extension_version, read_plugin_extension_assets,
    render_config_js, resolve_confined_install_dir,
};
use self::keys::{BrowserKeyStore, DEFAULT_BROWSER_PLUGIN_ID};
pub(crate) use self::routes::{admin_routes, inference_routes};
pub(crate) use self::ws::validate_extension_origin;
use super::GatewayError;

/// 同时允许连接的浏览器扩展上限。
pub(crate) const MAX_CONNECTIONS: usize = 32;
/// 单个 WS 消息上限（32 MiB，覆盖全页截图等大载荷）。
pub(crate) const MAX_WS_MESSAGE_BYTES: usize = 32 * 1024 * 1024;
/// 首帧认证等待超时。
const DEFAULT_AUTH_TIMEOUT: Duration = Duration::from_secs(10);
/// 服务端主动 Ping 保活周期。
const DEFAULT_PING_INTERVAL: Duration = Duration::from_secs(20);
/// 超过此时长无任何客户端帧/Pong 即视为死连接并断开。
const DEFAULT_PONG_TIMEOUT: Duration = Duration::from_secs(60);
/// `browser-call` 超时下限 / 上限（与 `zenpie-host` 保持一致）。
const MIN_CALL_TIMEOUT: Duration = Duration::from_millis(100);
const MAX_CALL_TIMEOUT: Duration = Duration::from_secs(120);

/// 已激活且获批 `browser_relay` 权限的插件元数据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActiveBrowserPlugin {
    pub(crate) id: String,
    pub(crate) dir: PathBuf,
    pub(crate) version: String,
    pub(crate) sha256: String,
    pub(crate) generation: u64,
}

/// 在线浏览器连接摘要（严格对齐 `browser_list` 冻结契约，绝不含凭据）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ConnectionInfo {
    pub(crate) conn_id: String,
    pub(crate) agent: String,
    pub(crate) version: String,
    pub(crate) own: bool,
    pub(crate) since_ms: u64,
}

/// 打包生成的扩展 Zip 及其非敏感元信息。
#[derive(Debug, Clone)]
pub(crate) struct BuiltExtensionZip {
    pub(crate) plugin_id: String,
    pub(crate) version: Option<String>,
    pub(crate) ws_url: String,
    pub(crate) key_id: String,
    pub(crate) rotated: bool,
    pub(crate) filename: String,
    pub(crate) sha256: String,
    pub(crate) bytes: Vec<u8>,
}

pub(super) enum OutboundCommand {
    Text(String),
    Close { code: u16, reason: String },
}

pub(super) struct ConnectionEntry {
    pub(super) info: ConnectionInfo,
    pub(super) key_id: String,
    pub(super) plugin_id: String,
    pub(super) outbound_tx: mpsc::Sender<OutboundCommand>,
    pub(super) kick_tx: Option<oneshot::Sender<String>>,
    pub(super) pending: HashMap<String, oneshot::Sender<Result<Value, PluginError>>>,
}

#[derive(Default)]
pub(super) struct RelayState {
    pub(super) active_plugins: BTreeMap<String, ActiveBrowserPlugin>,
    pub(super) conns: BTreeMap<String, ConnectionEntry>,
    pub(super) last_install_dirs: BTreeMap<String, PathBuf>,
}

pub(super) struct BrowserRelayInner {
    pub(super) dirs: Dirs,
    pub(super) storage: Arc<DirStorage>,
    pub(super) inference_addr: RwLock<String>,
    pub(super) shutdown: watch::Receiver<bool>,
    pub(super) keys: Mutex<BrowserKeyStore>,
    pub(super) state: Mutex<RelayState>,
    pub(super) next_conn_id: AtomicU64,
    pub(super) next_req_id: AtomicU64,
    pub(super) auth_timeout: Duration,
    pub(super) ping_interval: Duration,
    pub(super) pong_timeout: Duration,
}

/// 生产浏览器扩展中继服务（可廉价 `Clone` 共享于 `Shared` 与 `HostServices`）。
#[derive(Clone)]
pub(crate) struct BrowserRelay {
    pub(super) inner: Arc<BrowserRelayInner>,
}

impl fmt::Debug for BrowserRelay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (active_count, conn_count) = {
            let st = lock_relay(&self.inner.state);
            (st.active_plugins.len(), st.conns.len())
        };
        f.debug_struct("BrowserRelay")
            .field("active_plugins", &active_count)
            .field("connections", &conn_count)
            .finish()
    }
}

pub(super) fn lock_relay<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 在途请求清理守卫：确保超时、取消或异常退出时绝不泄漏 `pending` 条目。
struct PendingGuard {
    relay: BrowserRelay,
    conn_id: String,
    req_id: String,
    armed: bool,
}

impl PendingGuard {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        if self.armed {
            let mut st = lock_relay(&self.relay.inner.state);
            if let Some(conn) = st.conns.get_mut(&self.conn_id) {
                conn.pending.remove(&self.req_id);
            }
        }
    }
}

impl BrowserRelay {
    /// 初始化中继服务并加载（或准备）`<data>/browser-keys.json`。
    pub(crate) fn open(
        dirs: Dirs,
        master_key: MasterKey,
        storage: Arc<DirStorage>,
        shutdown: watch::Receiver<bool>,
    ) -> Result<Self, GatewayError> {
        Self::open_with_timeouts(
            dirs,
            master_key,
            storage,
            shutdown,
            DEFAULT_AUTH_TIMEOUT,
            DEFAULT_PING_INTERVAL,
            DEFAULT_PONG_TIMEOUT,
        )
    }

    pub(crate) fn open_with_timeouts(
        dirs: Dirs,
        master_key: MasterKey,
        storage: Arc<DirStorage>,
        shutdown: watch::Receiver<bool>,
        auth_timeout: Duration,
        ping_interval: Duration,
        pong_timeout: Duration,
    ) -> Result<Self, GatewayError> {
        let key_store = BrowserKeyStore::load(&dirs.data, master_key)?;
        Ok(Self {
            inner: Arc::new(BrowserRelayInner {
                dirs,
                storage,
                inference_addr: RwLock::new(String::new()),
                shutdown,
                keys: Mutex::new(key_store),
                state: Mutex::new(RelayState::default()),
                next_conn_id: AtomicU64::new(1),
                next_req_id: AtomicU64::new(1),
                auth_timeout,
                ping_interval,
                pong_timeout,
            }),
        })
    }

    /// 绑定推理面监听地址后回填（用于生成默认 `wsUrl`）。
    pub(crate) fn set_inference_addr(&self, addr: String) {
        *self
            .inner
            .inference_addr
            .write()
            .unwrap_or_else(PoisonError::into_inner) = addr;
    }

    /// 默认网关推理面基地址（如 `http://127.0.0.1:3625`）。
    pub(crate) fn default_gateway_url(&self) -> String {
        let addr = self
            .inner
            .inference_addr
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let host_port = if addr.trim().is_empty() {
            format!("127.0.0.1:{}", zenpie_api::DEFAULT_INFERENCE_PORT)
        } else {
            addr
        };
        format!("http://{host_port}")
    }

    /// 受控扩展默认落盘根目录（`<data>/browser-extension`）。
    pub(crate) fn ext_install_root(&self) -> PathBuf {
        self.inner.dirs.data.join(EXTENSION_SUBDIR)
    }

    /// 指定插件专属的受控扩展落盘根目录（`<data>/browser-extension/<plugin_id>`），防止多插件路径串扰。
    pub(crate) fn plugin_ext_install_root(&self, plugin_id: &str) -> Result<PathBuf, PluginError> {
        let root = self.ext_install_root();
        if let Ok(meta) = std::fs::symlink_metadata(&root) {
            if meta.file_type().is_symlink() {
                return Err(PluginError::invalid_input("受控扩展根目录禁止为符号链接"));
            }
            if !meta.is_dir() {
                return Err(PluginError::invalid_input("受控扩展根路径已存在且不是目录"));
            }
        }
        let rel = zenpie_x::archive::validate_relative_path(plugin_id)
            .map_err(|e| PluginError::invalid_input(format!("插件目录标识不安全：{e}")))?;
        if rel.components().count() != 1 {
            return Err(PluginError::invalid_input(
                "插件目录标识必须是单级安全目录名",
            ));
        }
        Ok(root.join(rel))
    }

    /// 同步最新活跃 `browser_relay` 插件集合；停用、重载或卸载的插件连接立即断开并清空其 `mem.*`。
    pub(crate) fn sync_active_plugins(
        &self,
        next_active: BTreeMap<String, ActiveBrowserPlugin>,
        reloaded_ids: &BTreeSet<String>,
    ) {
        let mut affected: BTreeSet<String> = BTreeSet::new();
        let mut to_kick: Vec<(ConnectionEntry, String)> = Vec::new();
        {
            let mut st = lock_relay(&self.inner.state);
            for (old_id, old_meta) in &st.active_plugins {
                let changed = match next_active.get(old_id) {
                    None => true,
                    Some(new_meta) => {
                        reloaded_ids.contains(old_id)
                            || new_meta.sha256 != old_meta.sha256
                            || new_meta.generation != old_meta.generation
                            || new_meta.dir != old_meta.dir
                    }
                };
                if changed {
                    affected.insert(old_id.clone());
                }
            }
            st.active_plugins = next_active;

            let empty_now = st.active_plugins.is_empty();
            if empty_now || !affected.is_empty() {
                let drop_ids: Vec<String> = st
                    .conns
                    .iter()
                    .filter(|(_, entry)| empty_now || affected.contains(&entry.plugin_id))
                    .map(|(cid, _)| cid.clone())
                    .collect();
                let reason = if empty_now {
                    "browser_relay 插件已停用，断开浏览器扩展连接".to_string()
                } else {
                    "browser_relay 插件已重载或停用，断开浏览器扩展连接".to_string()
                };
                for cid in drop_ids {
                    if let Some(entry) = st.conns.remove(&cid) {
                        to_kick.push((entry, reason.clone()));
                    }
                }
            }
        }
        for plugin_id in &affected {
            self.inner.storage.clear_volatile(plugin_id);
        }
        kick_entries(to_kick);
    }

    /// 显式热重载 `browser_relay` 插件：更新代数、立即断开该插件连接并清空 `mem.*`。
    pub(crate) fn on_plugin_reloaded(
        &self,
        plugin_id: &str,
        dir: &Path,
        version: &str,
        sha256: &str,
        generation: u64,
    ) {
        let to_kick = {
            let mut st = lock_relay(&self.inner.state);
            st.active_plugins.insert(
                plugin_id.to_string(),
                ActiveBrowserPlugin {
                    id: plugin_id.to_string(),
                    dir: dir.to_path_buf(),
                    version: version.to_string(),
                    sha256: sha256.to_string(),
                    generation,
                },
            );
            take_matching_connections(
                &mut st,
                |entry| entry.plugin_id == plugin_id,
                "browser_relay 插件已热重载，断开浏览器扩展连接",
            )
        };
        self.inner.storage.clear_volatile(plugin_id);
        kick_entries(to_kick);
    }

    /// 停用或卸载 `browser_relay` 插件：立即撤出活跃集、断开连接并清空 `mem.*`。
    pub(crate) fn on_plugin_deactivated(&self, plugin_id: &str) {
        let to_kick = {
            let mut st = lock_relay(&self.inner.state);
            st.active_plugins.remove(plugin_id);
            let empty_now = st.active_plugins.is_empty();
            take_matching_connections(
                &mut st,
                |entry| empty_now || entry.plugin_id == plugin_id,
                "browser_relay 插件已停用或卸载，断开浏览器扩展连接",
            )
        };
        self.inner.storage.clear_volatile(plugin_id);
        kick_entries(to_kick);
    }

    /// 断开全部浏览器扩展连接（用于网关优雅停机）。
    pub(crate) fn disconnect_all(&self, reason: &str) {
        let to_kick = {
            let mut st = lock_relay(&self.inner.state);
            take_matching_connections(&mut st, |_| true, reason)
        };
        kick_entries(to_kick);
    }

    fn disconnect_by_key_ids(&self, revoked_ids: &[String], reason: &str) {
        if revoked_ids.is_empty() {
            return;
        }
        let to_kick = {
            let mut st = lock_relay(&self.inner.state);
            take_matching_connections(
                &mut st,
                |entry| revoked_ids.iter().any(|id| id == &entry.key_id),
                reason,
            )
        };
        kick_entries(to_kick);
    }

    pub(super) fn unregister_connection(&self, conn_id: &str, reason: &str) {
        let removed = {
            let mut st = lock_relay(&self.inner.state);
            st.conns.remove(conn_id)
        };
        if let Some(entry) = removed {
            fail_pending(entry.pending, reason);
        }
    }

    /// 供推理面 WS 路由校验升级前置条件。
    pub(crate) fn precheck_ws_upgrade(&self) -> Result<(), &'static str> {
        let st = lock_relay(&self.inner.state);
        if st.active_plugins.is_empty() {
            return Err("未启用 browser_relay 插件，拒绝浏览器扩展连接");
        }
        if st.conns.len() >= MAX_CONNECTIONS {
            return Err("浏览器扩展连接数已达上限");
        }
        Ok(())
    }

    fn ensure_active_plugin(&self, plugin_id: &str) -> Result<ActiveBrowserPlugin, PluginError> {
        let st = lock_relay(&self.inner.state);
        st.active_plugins.get(plugin_id).cloned().ok_or_else(|| {
            PluginError::capability_denied(format!(
                "插件 `{plugin_id}` 未激活或未获批 browser_relay 权限"
            ))
        })
    }

    fn select_active_plugin(
        &self,
        preferred: Option<&str>,
    ) -> Result<ActiveBrowserPlugin, PluginError> {
        let st = lock_relay(&self.inner.state);
        if let Some(id) = preferred.map(str::trim).filter(|s| !s.is_empty()) {
            return st.active_plugins.get(id).cloned().ok_or_else(|| {
                PluginError::new(
                    ErrorCode::DeviceUnavailable,
                    format!("browser_relay 插件 `{id}` 未启用"),
                )
            });
        }
        if let Some(p) = st.active_plugins.get(DEFAULT_BROWSER_PLUGIN_ID) {
            return Ok(p.clone());
        }
        st.active_plugins.values().next().cloned().ok_or_else(|| {
            PluginError::new(
                ErrorCode::DeviceUnavailable,
                "当前没有已启用的 browser_relay 插件",
            )
        })
    }

    /// 生成供管理面 `GET /api/v1/browser` 与插件 `ext_control("status")` 共用的状态视图（绝不泄漏密钥）。
    pub(crate) fn status(&self, scoped_plugin_id: Option<&str>) -> Value {
        let scoped = scoped_plugin_id.map(str::trim).filter(|s| !s.is_empty());
        let (active_plugins, selected, connections, last_install_dir) = {
            let st = lock_relay(&self.inner.state);
            match scoped {
                Some(pid) => {
                    let chosen = st.active_plugins.get(pid).cloned();
                    let ids = chosen
                        .as_ref()
                        .map(|p| vec![p.id.clone()])
                        .unwrap_or_default();
                    let conns: Vec<ConnectionInfo> = st
                        .conns
                        .values()
                        .filter(|e| e.plugin_id == pid)
                        .map(|e| e.info.clone())
                        .collect();
                    let install = st.last_install_dirs.get(pid).cloned();
                    (ids, chosen, conns, install)
                }
                None => {
                    let ids: Vec<String> = st.active_plugins.keys().cloned().collect();
                    let chosen = st
                        .active_plugins
                        .get(DEFAULT_BROWSER_PLUGIN_ID)
                        .or_else(|| st.active_plugins.values().next())
                        .cloned();
                    let conns: Vec<ConnectionInfo> =
                        st.conns.values().map(|e| e.info.clone()).collect();
                    let install = chosen
                        .as_ref()
                        .and_then(|p| st.last_install_dirs.get(&p.id).cloned());
                    (ids, chosen, conns, install)
                }
            }
        };
        let key_plugin_scope = scoped.or_else(|| selected.as_ref().map(|p| p.id.as_str()));
        let key_summary = lock_relay(&self.inner.keys).summary(key_plugin_scope);
        let gateway_url = self.default_gateway_url();
        let ws_url = normalize_ws_url(&gateway_url).unwrap_or_else(|_| {
            format!(
                "ws://127.0.0.1:{}{}",
                zenpie_api::DEFAULT_INFERENCE_PORT,
                paths::BROWSER_EXTENSION_WS
            )
        });
        let install_dir = last_install_dir
            .or_else(|| key_plugin_scope.and_then(|pid| self.plugin_ext_install_root(pid).ok()))
            .unwrap_or_else(|| self.ext_install_root());
        let installed = is_extension_installed(&install_dir);

        let plugins_root = self.inner.dirs.plugins();
        let ext_version = selected.as_ref().and_then(|p| {
            read_extension_version(&plugins_root, &p.dir).or_else(|| Some(p.version.clone()))
        });
        let assets_available = selected
            .as_ref()
            .is_some_and(|p| read_plugin_extension_assets(&plugins_root, &p.dir).is_ok());

        json!({
            "enabled": !active_plugins.is_empty(),
            "plugin_id": selected.as_ref().map(|p| p.id.as_str()),
            "active_plugins": active_plugins,
            "installed": installed,
            "install_dir": install_dir.display().to_string(),
            "version": ext_version,
            "assets_available": assets_available,
            "gateway_url": gateway_url,
            "ws_url": ws_url,
            "ws_path": paths::BROWSER_EXTENSION_WS,
            "zip_path": paths::BROWSER_EXTENSION_ZIP,
            "has_key": key_summary.has_key,
            "key_id": key_summary.key_id,
            "key_created_at": key_summary.created_at,
            "connected_count": connections.len(),
            "connections": connections,
        })
    }

    /// 原子释放已激活插件的 `assets/ext/` 并注入 `zenpie-config.js`。
    pub(crate) fn install_extension_sync(
        &self,
        preferred_plugin_id: Option<&str>,
        gateway_url: Option<&str>,
        target_dir: Option<&str>,
        rotate_key: bool,
    ) -> Result<Value, PluginError> {
        let plugin = self.select_active_plugin(preferred_plugin_id)?;
        let effective_gw = gateway_url
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| self.default_gateway_url());
        let ws_url = normalize_ws_url(&effective_gw)?;

        let plugin_ext_root = self.plugin_ext_install_root(&plugin.id)?;
        let resolved_dir = resolve_confined_install_dir(&plugin_ext_root, target_dir)?;
        let assets = read_plugin_extension_assets(&self.inner.dirs.plugins(), &plugin.dir)?;

        let (key_mat, revoked) = lock_relay(&self.inner.keys)
            .ensure_own_key(&plugin.id, rotate_key)
            .map_err(|e| PluginError::internal(e.to_string()))?;
        self.disconnect_by_key_ids(&revoked, "浏览器密钥已轮换，请重新加载扩展");

        let config_js = render_config_js(&ws_url, &key_mat.key_id, &key_mat.secret)?;
        let files_written =
            atomic_install_extension(&plugin_ext_root, &resolved_dir, &assets, &config_js)?;
        lock_relay(&self.inner.state)
            .last_install_dirs
            .insert(plugin.id.clone(), resolved_dir.clone());
        Ok(json!({
            "ok": true,
            "plugin_id": plugin.id,
            "install_dir": resolved_dir.display().to_string(),
            "version": assets.version,
            "ws_url": ws_url,
            "key_id": key_mat.key_id,
            "files_written": files_written,
            "rotated": key_mat.rotated,
            "message": format!("浏览器扩展已释放至 {}", resolved_dir.display()),
        }))
    }

    /// 将已激活插件的 `assets/ext/` 与注入的 `zenpie-config.js` 打包为纯 Rust Zip。
    pub(crate) fn build_extension_zip_sync(
        &self,
        preferred_plugin_id: Option<&str>,
        gateway_url: Option<&str>,
        rotate_key: bool,
    ) -> Result<BuiltExtensionZip, PluginError> {
        let plugin = self.select_active_plugin(preferred_plugin_id)?;
        let effective_gw = gateway_url
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| self.default_gateway_url());
        let ws_url = normalize_ws_url(&effective_gw)?;

        let assets = read_plugin_extension_assets(&self.inner.dirs.plugins(), &plugin.dir)?;
        let (key_mat, revoked) = lock_relay(&self.inner.keys)
            .ensure_own_key(&plugin.id, rotate_key)
            .map_err(|e| PluginError::internal(e.to_string()))?;
        self.disconnect_by_key_ids(&revoked, "浏览器密钥已轮换，请重新下载并加载扩展");

        let config_js = render_config_js(&ws_url, &key_mat.key_id, &key_mat.secret)?;
        let bytes = build_extension_zip(&assets, &config_js)?;
        let sha256 = zenpie_x::crypto::sha256_hex(&bytes);
        Ok(BuiltExtensionZip {
            plugin_id: plugin.id,
            version: assets.version,
            ws_url,
            key_id: key_mat.key_id,
            rotated: key_mat.rotated,
            filename: ZIP_FILENAME.to_string(),
            sha256,
            bytes,
        })
    }

    async fn call_async(
        self,
        plugin_id: String,
        conn_id: String,
        payload: Value,
        timeout: Duration,
    ) -> Result<Value, PluginError> {
        let clamped_timeout = timeout.clamp(MIN_CALL_TIMEOUT, MAX_CALL_TIMEOUT);
        let req_id = format!(
            "r{}",
            self.inner.next_req_id.fetch_add(1, Ordering::Relaxed)
        );
        let (resp_tx, resp_rx) = oneshot::channel::<Result<Value, PluginError>>();

        let outbound_tx = {
            let mut st = lock_relay(&self.inner.state);
            if !st.active_plugins.contains_key(&plugin_id) {
                return Err(PluginError::capability_denied(format!(
                    "插件 `{plugin_id}` 未激活或未获批 browser_relay 权限"
                )));
            }
            let conn = st
                .conns
                .get_mut(&conn_id)
                .filter(|c| c.plugin_id == plugin_id)
                .ok_or_else(|| {
                    PluginError::capability_denied(format!(
                        "浏览器扩展连接 `{conn_id}` 不可用或无权访问"
                    ))
                })?;
            conn.pending.insert(req_id.clone(), resp_tx);
            conn.outbound_tx.clone()
        };

        let mut guard = PendingGuard {
            relay: self.clone(),
            conn_id: conn_id.clone(),
            req_id: req_id.clone(),
            armed: true,
        };

        let wire = json!({
            "id": req_id,
            "payload": payload,
        })
        .to_string();

        if outbound_tx.send(OutboundCommand::Text(wire)).await.is_err() {
            return Err(PluginError::new(
                ErrorCode::DeviceUnavailable,
                format!("浏览器扩展连接 `{conn_id}` 已断开"),
            ));
        }

        match tokio::time::timeout(clamped_timeout, resp_rx).await {
            Ok(Ok(res)) => {
                guard.disarm();
                res
            }
            Ok(Err(_closed)) => {
                guard.disarm();
                Err(PluginError::new(
                    ErrorCode::DeviceUnavailable,
                    format!("浏览器扩展连接 `{conn_id}` 已断开"),
                ))
            }
            Err(_elapsed) => Err(PluginError::new(
                ErrorCode::Timeout,
                format!(
                    "调用浏览器扩展 `{conn_id}` 超时（{}ms）",
                    clamped_timeout.as_millis()
                ),
            )),
        }
    }

    async fn ext_control_async(self, plugin_id: String, cmd: Value) -> Result<Value, PluginError> {
        let _ = self.ensure_active_plugin(&plugin_id)?;
        let action = cmd
            .get("action")
            .or_else(|| cmd.get("op"))
            .or_else(|| cmd.get("command"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| PluginError::invalid_input("browser-ext-control 缺少字段 `action`"))?
            .to_string();
        let gateway_url = cmd
            .get("gateway_url")
            .and_then(Value::as_str)
            .map(str::to_string);
        let target_dir = cmd
            .get("target_dir")
            .or_else(|| cmd.get("dir"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let rotate_key = cmd
            .get("rotate_key")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        match action.as_str() {
            "status" => {
                let relay = self.clone();
                tokio::task::spawn_blocking(move || relay.status(Some(&plugin_id)))
                    .await
                    .map_err(|e| PluginError::internal(format!("读取扩展状态失败：{e}")))
            }
            "install" | "setup" => {
                let relay = self.clone();
                tokio::task::spawn_blocking(move || {
                    relay.install_extension_sync(
                        Some(&plugin_id),
                        gateway_url.as_deref(),
                        target_dir.as_deref(),
                        rotate_key,
                    )
                })
                .await
                .map_err(|e| PluginError::internal(format!("释放扩展任务异常：{e}")))?
            }
            "zip" | "download_zip" => {
                let relay = self.clone();
                let built = tokio::task::spawn_blocking(move || {
                    relay.build_extension_zip_sync(
                        Some(&plugin_id),
                        gateway_url.as_deref(),
                        rotate_key,
                    )
                })
                .await
                .map_err(|e| PluginError::internal(format!("打包扩展任务异常：{e}")))??;
                let download_path = if built.plugin_id == DEFAULT_BROWSER_PLUGIN_ID {
                    paths::BROWSER_EXTENSION_ZIP.to_string()
                } else {
                    format!(
                        "{}?plugin_id={}",
                        paths::BROWSER_EXTENSION_ZIP,
                        zenpie_x::percent_encode(&built.plugin_id)
                    )
                };
                Ok(json!({
                    "ok": true,
                    "plugin_id": built.plugin_id,
                    "download_path": download_path,
                    "filename": built.filename,
                    "version": built.version,
                    "size_bytes": built.bytes.len() as u64,
                    "sha256": built.sha256,
                    "ws_url": built.ws_url,
                    "key_id": built.key_id,
                    "rotated": built.rotated,
                    "message": format!("浏览器扩展压缩包已就绪，可通过 {download_path} 下载"),
                }))
            }
            other => Err(PluginError::invalid_input(format!(
                "不支持的 browser-ext-control 动作：`{other}`（支持 status / install / zip）"
            ))),
        }
    }

    #[cfg(test)]
    pub(super) fn pending_count(&self, conn_id: &str) -> usize {
        lock_relay(&self.inner.state)
            .conns
            .get(conn_id)
            .map_or(0, |c| c.pending.len())
    }

    #[cfg(test)]
    pub(super) fn storage(&self) -> &Arc<DirStorage> {
        &self.inner.storage
    }
}

impl BrowserRelayService for BrowserRelay {
    fn list(&self, plugin_id: &str, scope: Value) -> Result<Value, PluginError> {
        let st = lock_relay(&self.inner.state);
        if !st.active_plugins.contains_key(plugin_id) {
            return Err(PluginError::capability_denied(format!(
                "插件 `{plugin_id}` 未激活或未获批 browser_relay 权限"
            )));
        }
        let own_only = scope
            .get("own_only")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let filter_key_id = scope
            .get("browser_key_id")
            .or_else(|| {
                scope
                    .get("key_id")
                    .filter(|v| v.as_str().is_some_and(|s| s.starts_with("bkey_")))
            })
            .and_then(Value::as_str);

        let list: Vec<ConnectionInfo> = st
            .conns
            .values()
            .filter(|entry| entry.plugin_id == plugin_id)
            .filter(|entry| !own_only || entry.info.own)
            .filter(|entry| filter_key_id.is_none_or(|kid| entry.key_id == kid))
            .map(|entry| entry.info.clone())
            .collect();
        serde_json::to_value(list)
            .map_err(|e| PluginError::internal(format!("序列化浏览器连接列表失败：{e}")))
    }

    fn call(
        &self,
        plugin_id: &str,
        conn_id: String,
        payload: Value,
        timeout: Duration,
    ) -> BoxFuture<'static, Result<Value, PluginError>> {
        let relay = self.clone();
        let pid = plugin_id.to_string();
        Box::pin(async move { relay.call_async(pid, conn_id, payload, timeout).await })
    }

    fn ext_control(
        &self,
        plugin_id: &str,
        cmd: Value,
    ) -> BoxFuture<'static, Result<Value, PluginError>> {
        let relay = self.clone();
        let pid = plugin_id.to_string();
        Box::pin(async move { relay.ext_control_async(pid, cmd).await })
    }
}

fn take_matching_connections(
    st: &mut RelayState,
    predicate: impl Fn(&ConnectionEntry) -> bool,
    reason: &str,
) -> Vec<(ConnectionEntry, String)> {
    let ids: Vec<String> = st
        .conns
        .iter()
        .filter(|(_, entry)| predicate(entry))
        .map(|(cid, _)| cid.clone())
        .collect();
    let mut removed = Vec::with_capacity(ids.len());
    for cid in ids {
        if let Some(entry) = st.conns.remove(&cid) {
            removed.push((entry, reason.to_string()));
        }
    }
    removed
}

fn fail_pending(
    pending: HashMap<String, oneshot::Sender<Result<Value, PluginError>>>,
    reason: &str,
) {
    for (_, tx) in pending {
        let _ = tx.send(Err(PluginError::new(
            ErrorCode::DeviceUnavailable,
            reason.to_string(),
        )));
    }
}

fn kick_entries(entries: Vec<(ConnectionEntry, String)>) {
    for (mut entry, reason) in entries {
        fail_pending(entry.pending, &reason);
        if let Some(kick) = entry.kick_tx.take() {
            let _ = kick.send(reason.clone());
        }
        let _ = entry
            .outbound_tx
            .try_send(OutboundCommand::Close { code: 1001, reason });
    }
}
