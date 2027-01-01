//! 本机专用的助手管理器。通过网关持有子进程，桌面窗口可随时关闭。
//! 不按 PID 杀进程，不接受调用方指定可执行文件、任意参数或环境变量。
mod launch;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use tokio::process::Child;
use tokio::sync::{Mutex, Notify};
use zenpie_api::PluginState;
use zenpie_core::config::GatewayConfig;
use zenpie_x::crypto::sha256_hex;
use zenpie_x::json::{Value, json};

use super::{Shared, lock};

type Outcome<T> = Result<T, &'static str>;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Browser,
    Sessions,
}

impl Kind {
    fn plugin(self) -> &'static str {
        match self {
            Self::Browser => "tools-browser",
            Self::Sessions => "tools-sessions",
        }
    }

    fn pool(self) -> &'static str {
        match self {
            Self::Browser => "browser",
            Self::Sessions => "sessions",
        }
    }

    fn port(self, config: &GatewayConfig) -> Outcome<u16> {
        let settings = config.settings(self.plugin(), "default");
        let Some(port) = settings
            .get("port")
            .filter(|v| self != Self::Browser || !v.is_null())
        else {
            return Ok(if self == Self::Browser { 3697 } else { 3698 });
        };
        port.as_u64()
            .or_else(|| port.as_str()?.parse().ok())
            .and_then(|v| u16::try_from(v).ok())
            .filter(|v| *v >= 1024)
            .ok_or("invalidPort")
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Action {
    Status,
    Start,
    Stop,
    Restart,
    Pair,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    action: Action,
    kind: Option<Kind>,
    pid: Option<u32>,
    digest: Option<String>,
    #[serde(default)]
    sources: Vec<String>,
}

// 助手只持有所选来源。调用身份和工具分配由 MCP 在每次请求时核对。
#[derive(Default)]
struct Grant {
    sources: Vec<String>,
}

impl Grant {
    fn resolve(kind: Kind, req: Request) -> Outcome<Self> {
        if kind == Kind::Browser {
            if !req.sources.is_empty() {
                return Err("invalidRequest");
            }
            return Ok(Self::default());
        }
        if req.sources.is_empty()
            || req.sources.len() > 5
            || req.sources.iter().enumerate().any(|(i, s)| {
                req.sources[..i].contains(s)
                    || !matches!(
                        s.as_str(),
                        "codex" | "claude" | "cursor" | "opencode" | "kimi"
                    )
            })
        {
            return Err("invalidSources");
        }
        Ok(Self {
            sources: req.sources,
        })
    }
}

struct Running {
    child: Child,
    port: u16,
    digest: String,
    // 仅用于检测配对码轮换。普通状态响应不含此值或密钥。
    pairing_hash: String,
    grant: Grant,
}

#[derive(Default)]
struct Processes {
    running: BTreeMap<Kind, Running>,
    last: BTreeMap<Kind, &'static str>,
}

#[derive(Default)]
pub(super) struct Manager {
    processes: Mutex<Processes>,
    wake: Notify,
}

fn active(s: &Shared, kind: Kind) -> Outcome<(std::path::PathBuf, zenpie_host::Candidate)> {
    let plugins = lock(&s.plugins);
    let record = plugins.get(kind.plugin()).ok_or("pluginMissing")?;
    if !matches!(record.state, PluginState::Active { .. }) {
        return Err("pluginInactive");
    }
    let candidate = record.candidate.clone().ok_or("pluginInactive")?;
    if kind == Kind::Sessions
        && !candidate
            .manifest
            .version
            .parse::<zenpie_host::Version>()
            .is_ok_and(|v| v >= zenpie_host::Version::new(0, 0, 2))
    {
        return Err("upgradeRequired");
    }
    if !plugins
        .get("mcp-hub")
        .is_some_and(|m| matches!(m.state, PluginState::Active { .. }))
    {
        return Err("hubInactive");
    }
    Ok((record.dir.clone(), candidate))
}

fn pairing(s: &Shared, kind: Kind) -> Outcome<Option<String>> {
    let keys = s
        .config()
        .pool_keys(&s.key, kind.plugin(), kind.pool())
        .map_err(|_| "pairConflict")?;
    match keys.as_slice() {
        [] => Ok(None),
        [entry]
            if entry.secret.len() == 64 && entry.secret.bytes().all(|c| c.is_ascii_hexdigit()) =>
        {
            Ok(Some(entry.secret.clone()))
        }
        _ => Err("pairConflict"),
    }
}

fn still_allowed(s: &Shared, kind: Kind, running: &Running) -> bool {
    let cfg = s.config();
    active(s, kind).is_ok_and(|(_, candidate)| candidate.sha256 == running.digest)
        && kind.port(&cfg) == Ok(running.port)
        && pairing(s, kind)
            .is_ok_and(|key| key.is_some_and(|k| sha256_hex(k.as_bytes()) == running.pairing_hash))
}

impl Processes {
    async fn stop(&mut self, kind: Kind) -> Outcome<()> {
        if let Some(process) = self.running.get_mut(&kind) {
            if process
                .child
                .try_wait()
                .map_err(|_| "stopFailed")?
                .is_none()
            {
                tokio::time::timeout(Duration::from_secs(2), process.child.kill())
                    .await
                    .map_err(|_| "stopFailed")?
                    .map_err(|_| "stopFailed")?;
            }
            self.running.remove(&kind);
        }
        self.last.remove(&kind);
        Ok(())
    }

    async fn refresh(&mut self, s: &Shared) {
        for kind in [Kind::Browser, Kind::Sessions] {
            let Some(item) = self.running.get_mut(&kind) else {
                continue;
            };
            let reason = match item.child.try_wait() {
                Ok(None) if still_allowed(s, kind, item) => continue,
                Ok(None) => "authorizationChanged",
                _ => "exited",
            };
            if self.stop(kind).await.is_ok() {
                self.last.insert(kind, reason);
            }
        }
    }

    async fn snapshot(&self, s: &Shared) -> Value {
        let cfg = s.config();
        let mut data = json!({});
        for kind in [Kind::Browser, Kind::Sessions] {
            let item = self.running.get(&kind);
            let port = kind.port(&cfg);
            let active = active(s, kind);
            let key = pairing(s, kind);
            let issue = active
                .as_ref()
                .err()
                .or(port.as_ref().err())
                .or(key.as_ref().err())
                .copied();
            data[kind.pool()] = json!({
                "running":item.is_some(),
                "pid":item.and_then(|p|p.child.id()),
                "port":port.ok(),
                "version":active.as_ref().ok().map(|(_,candidate)|&candidate.manifest.version),
                "digest":active.ok().map(|(_,candidate)|candidate.sha256),
                "paired":matches!(key,Ok(Some(_))),
                "issue":issue,
                "last":self.last.get(&kind),
                "sources":item.map(|p|&p.grant.sources),
            });
        }
        let bridge = launch::bridge_path(s);
        data["browser"]["installPath"] = json!(bridge);
        if !self.running.contains_key(&Kind::Browser)
            && data["browser"]["issue"].is_null()
            && !tokio::task::spawn_blocking(move || launch::bridge_installed(&bridge))
                .await
                .unwrap_or(false)
        {
            data["browser"]["issue"] = json!("bridgeMissing");
        }
        data
    }
}

pub(super) async fn handle(s: &Arc<Shared>, input: &Value) -> Outcome<Value> {
    if !s.local_host_enabled || *s.shutdown.borrow() {
        return Err("localOnly");
    }
    let req: Request = zenpie_x::json::from_value(input.clone()).map_err(|_| "invalidRequest")?;
    let mut state = s.assistants.processes.lock().await;
    state.refresh(s).await;
    if !matches!(req.action, Action::Status) {
        let kind = req.kind.ok_or("invalidRequest")?;
        // 仅用 PID 识别用户看到的那一轮运行。停止仍只操作持有的子进程句柄。
        if matches!(req.action, Action::Restart | Action::Stop | Action::Pair) {
            let current = state.running.get(&kind).and_then(|p| p.child.id());
            if current.is_none() && !matches!(req.action, Action::Stop) {
                return Err("notRunning");
            }
            if req.pid != current {
                return Err("processChanged");
            }
        }
        match req.action {
            Action::Stop => state.stop(kind).await?,
            Action::Pair => {
                if kind != Kind::Browser {
                    return Err("notRunning");
                }
                let code = pairing(s, kind)?.ok_or("pairConflict")?;
                if state.running[&kind].pairing_hash != sha256_hex(code.as_bytes()) {
                    return Err("pairConflict");
                }
                let pid = state.running[&kind].child.id().ok_or("notRunning")?;
                return Ok(json!({"code":code,"pid":pid}));
            }
            Action::Start | Action::Restart => {
                let restart = matches!(req.action, Action::Restart);
                if state.running.contains_key(&kind) && !restart {
                    return Err("alreadyRunning");
                }
                let (dir, candidate) = active(s, kind)?;
                if req.digest.as_deref() != Some(&candidate.sha256) {
                    return Err("pluginChanged");
                }
                let grant = Grant::resolve(kind, req)?;
                let plan = launch::prepare(s, kind, grant, dir, candidate).await?;
                if restart {
                    state.stop(kind).await?;
                }
                let process = launch::start(s, kind, plan).await?;
                if *s.shutdown.borrow() || !still_allowed(s, kind, &process) {
                    return Err("authorizationChanged");
                }
                state.running.insert(kind, process);
                state.last.remove(&kind);
                s.assistants.wake.notify_one();
            }
            Action::Status => {}
        }
    }
    Ok(state.snapshot(s).await)
}

pub(super) async fn supervise(s: Arc<Shared>) {
    let mut shutdown = s.shutdown.subscribe();
    loop {
        let idle = {
            let mut state = s.assistants.processes.lock().await;
            if *shutdown.borrow() {
                for kind in [Kind::Browser, Kind::Sessions] {
                    let _ = state.stop(kind).await;
                }
                break;
            }
            state.refresh(&s).await;
            state.running.is_empty()
        };
        tokio::select! {
            _=shutdown.changed()=>{},
            _=s.assistants.wake.notified()=>{},
            _=tokio::time::sleep(Duration::from_secs(2)), if !idle=>{},
        }
    }
}
