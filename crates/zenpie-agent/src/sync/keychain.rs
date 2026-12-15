//! `SyncOp::Keychain`：把 Agent 的网关 API Key 写进系统钥匙串。
//!
//! 插件只声明期望状态（service = 网关地址、account、value、可信 App），宿主负责：
//! - 校验：service 必须是 http(s) URL；写入只接受本次传给插件的网关地址（`gateway.base_url`）之下的
//!   service，不符的条目直接丢弃（文件照常同步），插件不能借此覆盖用户其他站点的凭据；
//! - 去重：`state/agent-sync-state.json` 记录写入过的条目指纹，未变化的条目不进预览，
//!   计划里不再出现（或解绑）的已写条目生成删除；
//! - 落盘：macOS 用 `security add-internet-password`（GPUI / Zed 按 server = API URL 查找），
//!   其他平台没有后端，预览里不出现钥匙串条目。

use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use zenpie_x::crypto::sha256_hex;

use super::SyncError;

/// 预览里的一条钥匙串变更。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeychainChange {
    /// 条目服务名（网关 API URL，Internet Password 的 server）。
    pub service: String,
    /// 条目账号（如 `"Bearer"`）。
    pub account: String,
    /// 可选环境变量名提示。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_key: Option<String>,
    /// 新凭据；`None` 表示删除该条目。
    #[serde(default)]
    pub value: Option<String>,
    /// 免授权读取该条目的 App bundle id（macOS ACL）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trusted_apps: Vec<String>,
}

impl fmt::Debug for KeychainChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeychainChange")
            .field("service", &self.service)
            .field("account", &self.account)
            .field("env_key", &self.env_key)
            .field("value", &self.value.as_ref().map(|_| "[REDACTED]"))
            .field("trusted_apps", &self.trusted_apps)
            .finish()
    }
}

impl KeychainChange {
    fn same_entry(&self, service: &str, account: &str) -> bool {
        self.service == service && self.account == account
    }

    fn fingerprint(&self) -> String {
        let mut raw = String::new();
        raw.push_str(self.value.as_deref().unwrap_or_default());
        for app in &self.trusted_apps {
            raw.push('\0');
            raw.push_str(app);
        }
        sha256_hex(raw.as_bytes())
    }
}

/// 已写入系统钥匙串的条目（只存指纹，不存凭据）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeychainRecord {
    /// 条目服务名。
    pub service: String,
    /// 条目账号。
    pub account: String,
    /// 凭据与可信 App 列表的 SHA-256。
    pub sha256: String,
}

impl KeychainRecord {
    /// 由一条已落盘的写入变更生成记录；删除变更返回 `None`。
    pub fn written(change: &KeychainChange) -> Option<Self> {
        change.value.as_ref()?;
        Some(Self {
            service: change.service.clone(),
            account: change.account.clone(),
            sha256: change.fingerprint(),
        })
    }
}

/// 系统钥匙串后端。
pub trait KeychainStore: Send + Sync + fmt::Debug {
    /// 写入（`value` 为 `Some`，已存在则更新）或删除（`None`，不存在视为成功）一条凭据。
    fn apply(&self, change: &KeychainChange) -> Result<(), String>;
}

/// 当前平台的系统钥匙串后端；不支持的平台返回 `None`。
pub fn os_keychain() -> Option<Arc<dyn KeychainStore>> {
    #[cfg(target_os = "macos")]
    {
        Some(Arc::new(MacKeychain))
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

fn denied(msg: impl Into<String>) -> SyncError {
    SyncError::Denied(msg.into())
}

fn http_url(service: &str) -> bool {
    service
        .strip_prefix("http://")
        .or_else(|| service.strip_prefix("https://"))
        .is_some_and(|rest| !rest.is_empty() && !rest.starts_with('/'))
}

/// service 是否落在网关地址之下（等于 base，或以 `base/` 开头）。
fn under_gateway(service: &str, gateway: Option<&str>) -> bool {
    let Some(base) = gateway.map(|g| g.trim_end_matches('/')) else {
        return false;
    };
    http_url(base)
        && service
            .strip_prefix(base)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn bundle_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 255
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
}

/// 校验插件声明的一条钥匙串操作。
pub(super) fn validate(change: &KeychainChange) -> Result<(), SyncError> {
    let KeychainChange {
        service,
        account,
        value,
        trusted_apps,
        ..
    } = change;
    if service.chars().any(|c| c.is_control() || c.is_whitespace()) || !http_url(service) {
        return Err(denied(format!(
            "钥匙串条目 {service:?} 必须是 http(s) 地址"
        )));
    }
    if account.trim().is_empty() || account.len() > 128 || account.chars().any(char::is_control) {
        return Err(denied(format!("钥匙串账号 {account:?} 不合法")));
    }
    if value
        .as_deref()
        .is_some_and(|v| v.is_empty() || v.chars().any(char::is_control))
    {
        return Err(denied("钥匙串凭据为空或含控制字符"));
    }
    if let Some(app) = trusted_apps.iter().find(|a| !bundle_id(a)) {
        return Err(denied(format!("可信 App 标识 {app:?} 不合法")));
    }
    Ok(())
}

/// 按已写记录收敛计划里的钥匙串条目：
/// - 写入：只保留网关地址 `gateway` 之下的条目，指纹与记录一致的跳过；
/// - 删除：只删记录里有的（ZenPie 没写过的条目不动）；
/// - 记录里有、计划里没有的条目（解绑计划里是全部记录）生成删除。
pub(super) fn reconcile(
    planned: Vec<KeychainChange>,
    recorded: &[KeychainRecord],
    gateway: Option<&str>,
    unsync: bool,
) -> Vec<KeychainChange> {
    let mut seen: Vec<(String, String)> = Vec::new();
    let mut out: Vec<KeychainChange> = Vec::new();
    for change in planned {
        if change.value.is_some() && (unsync || !under_gateway(&change.service, gateway)) {
            continue;
        }
        let rec = recorded
            .iter()
            .find(|r| change.same_entry(&r.service, &r.account));
        let pending = match (&change.value, rec) {
            (Some(_), Some(r)) => r.sha256 != change.fingerprint(),
            (Some(_), None) => true,
            (None, rec) => rec.is_some(),
        };
        seen.push((change.service.clone(), change.account.clone()));
        if pending {
            out.push(change);
        }
    }
    for rec in recorded {
        if seen
            .iter()
            .any(|(s, a)| *s == rec.service && *a == rec.account)
        {
            continue;
        }
        out.push(KeychainChange {
            service: rec.service.clone(),
            account: rec.account.clone(),
            env_key: None,
            value: None,
            trusted_apps: Vec::new(),
        });
    }
    out
}

/// macOS：Internet Password，server = service、account = account（GPUI 的 `write_credentials` 格式）。
#[cfg(target_os = "macos")]
#[derive(Debug)]
struct MacKeychain;

#[cfg(target_os = "macos")]
const SECURITY: &str = "/usr/bin/security";

/// 条目不信任 `security`（如 Zed 自己创建的）时 macOS 会弹授权框；用户一直不点就放弃，不让同步线程永久挂起。
#[cfg(target_os = "macos")]
const SECURITY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

#[cfg(target_os = "macos")]
impl KeychainStore for MacKeychain {
    fn apply(&self, change: &KeychainChange) -> Result<(), String> {
        let mut cmd = std::process::Command::new(SECURITY);
        match &change.value {
            Some(value) => {
                // 信任 security 自身，后续更新条目不再弹授权框；信任目标 App，读取时不弹框
                cmd.args(["add-internet-password", "-U", "-T", SECURITY]);
                for app in installed_apps(&change.trusted_apps) {
                    cmd.arg("-T").arg(app);
                }
                cmd.args(["-s", &change.service, "-a", &change.account, "-w", value]);
            }
            None => {
                cmd.args([
                    "delete-internet-password",
                    "-s",
                    &change.service,
                    "-a",
                    &change.account,
                ]);
            }
        }
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| format!("{SECURITY}: {e}"))?;
        let action = if change.value.is_some() {
            "写入"
        } else {
            "删除"
        };
        let started = std::time::Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().map_err(|e| format!("{SECURITY}: {e}"))? {
                break status;
            }
            if started.elapsed() >= SECURITY_TIMEOUT {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "{action}系统钥匙串超时（{} 秒内没有完成，可能在等待钥匙串授权）",
                    SECURITY_TIMEOUT.as_secs()
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        // 44 = errSecItemNotFound：要删的条目已经不在
        if status.success() || (change.value.is_none() && status.code() == Some(44)) {
            return Ok(());
        }
        let mut stderr = String::new();
        if let Some(mut pipe) = child.stderr.take() {
            let _ = std::io::Read::read_to_string(&mut pipe, &mut stderr);
        }
        Err(format!(
            "{action}系统钥匙串失败（{SECURITY} 退出码 {:?}）：{}",
            status.code(),
            stderr.trim()
        ))
    }
}

/// 用 Spotlight 按 bundle id 找已安装的 App；找不到时不加 ACL，App 首次读取会弹一次授权框。
#[cfg(target_os = "macos")]
fn installed_apps(bundle_ids: &[String]) -> Vec<String> {
    let mut apps = Vec::new();
    for id in bundle_ids {
        let Ok(out) = std::process::Command::new("/usr/bin/mdfind")
            .arg(format!("kMDItemCFBundleIdentifier == '{id}'"))
            .output()
        else {
            continue;
        };
        for path in String::from_utf8_lossy(&out.stdout).lines() {
            if path.ends_with(".app")
                && std::path::Path::new(path).is_dir()
                && !apps.iter().any(|a| a == path)
            {
                apps.push(path.to_string());
            }
        }
    }
    apps
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(service: &str, value: &str) -> KeychainChange {
        KeychainChange {
            service: service.into(),
            account: "Bearer".into(),
            env_key: None,
            value: Some(value.into()),
            trusted_apps: vec!["dev.zed.Zed".into()],
        }
    }

    const URL: &str = "http://127.0.0.1:3625/v1";

    #[test]
    fn validate_rejects_malformed_entries() {
        for ok in [URL, "https://localhost/v1", "http://gateway.lan:3625/v1"] {
            validate(&set(ok, "zpk")).unwrap_or_else(|e| panic!("{ok}: {e}"));
        }
        for bad in [
            "zed:url=http://127.0.0.1:3625/v1",
            "http://127.0.0.1:3625/v1 ",
            "http:///v1",
            "",
        ] {
            assert!(validate(&set(bad, "zpk")).is_err(), "{bad} 应被拒绝");
        }
        let mut bad_app = set(URL, "zpk");
        bad_app.trusted_apps = vec!["dev.zed.Zed' || true".into()];
        assert!(validate(&bad_app).is_err());
        assert!(validate(&set(URL, "zpk\nx")).is_err());
    }

    #[test]
    fn reconcile_only_writes_under_the_gateway_base_url() {
        let gw = Some("http://gateway.lan:3625/");
        let lan = "http://gateway.lan:3625/v1";
        assert_eq!(reconcile(vec![set(lan, "zpk")], &[], gw, false).len(), 1);
        for foreign in [
            "https://github.com",
            "http://gateway.lan:36250/v1",
            "http://gateway.lan:3625.evil.com/v1",
            URL,
        ] {
            assert!(
                reconcile(vec![set(foreign, "zpk")], &[], gw, false).is_empty(),
                "{foreign} 不在网关地址之下"
            );
        }
        assert!(reconcile(vec![set(lan, "zpk")], &[], None, false).is_empty());
        for degenerate in ["http://", "https://", "http:", ""] {
            assert!(
                reconcile(vec![set(lan, "zpk")], &[], Some(degenerate), false).is_empty(),
                "退化网关地址 {degenerate:?} 不得放行写入"
            );
        }
    }

    #[test]
    fn debug_redacts_secret_value() {
        let change = set(URL, "zpk_super_secret_token");
        let rendered = format!("{change:?}");
        assert!(
            !rendered.contains("zpk_super_secret_token"),
            "Debug 输出不得泄漏明文凭据: {rendered}"
        );
        assert!(rendered.contains("[REDACTED]"));
    }

    #[test]
    fn reconcile_skips_unchanged_rewrites_changed_and_deletes_dropped() {
        let gw = Some("http://127.0.0.1:3625");
        let written = KeychainRecord::written(&set(URL, "zpk_old")).expect("record");
        let recorded = std::slice::from_ref(&written);
        assert!(reconcile(vec![set(URL, "zpk_old")], recorded, gw, false).is_empty());

        let changed = reconcile(vec![set(URL, "zpk_new")], recorded, gw, false);
        assert_eq!(changed, vec![set(URL, "zpk_new")]);

        // 网关换端口：新地址写入，旧地址删除
        let moved = reconcile(
            vec![set("http://127.0.0.1:4000/v1", "zpk_old")],
            recorded,
            Some("http://127.0.0.1:4000"),
            false,
        );
        assert_eq!(moved.len(), 2);
        assert_eq!(moved[0].service, "http://127.0.0.1:4000/v1");
        assert_eq!(
            (moved[1].service.as_str(), moved[1].value.as_ref()),
            (URL, None)
        );

        let unsync = reconcile(Vec::new(), recorded, None, true);
        assert_eq!(
            (unsync[0].service.as_str(), unsync[0].value.as_ref()),
            (URL, None)
        );

        // 没写过的条目，删除请求不进预览
        let mut del = set(URL, "x");
        del.value = None;
        assert!(reconcile(vec![del], &[], gw, false).is_empty());
    }

    /// 真实登录钥匙串：一次性假地址写入、更新、删除、重复删除。会改本机钥匙串，只手动跑：
    /// `cargo test -p zenpie-agent mac_keychain_round_trip -- --ignored`
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "writes a throwaway item to the real login keychain"]
    fn mac_keychain_round_trip_on_throwaway_item() {
        let service = format!("http://127.0.0.1:1/zenpie-test-{}", std::process::id());
        let read = || {
            std::process::Command::new(SECURITY)
                .args([
                    "find-internet-password",
                    "-s",
                    &service,
                    "-a",
                    "Bearer",
                    "-w",
                ])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        };
        let mut change = set(&service, "zpk_one");
        MacKeychain.apply(&change).expect("write");
        assert_eq!(read().as_deref(), Some("zpk_one"));
        change.value = Some("zpk_two".into());
        MacKeychain.apply(&change).expect("update");
        assert_eq!(read().as_deref(), Some("zpk_two"));
        change.value = None;
        MacKeychain.apply(&change).expect("delete");
        assert_eq!(read(), None);
        MacKeychain
            .apply(&change)
            .expect("deleting a missing item is ok");
        let apps = installed_apps(&["dev.zed.Zed".into(), "dev.zed.Zed-Preview".into()]);
        assert!(apps.iter().all(|p| p.ends_with(".app")), "{apps:?}");
        if std::path::Path::new("/Applications/Zed.app").is_dir() {
            assert!(
                apps.iter().any(|p| p == "/Applications/Zed.app"),
                "{apps:?}"
            );
        }
    }
}
