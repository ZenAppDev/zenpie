//! `zenpie key` 密钥管理与首次启动连接配对码生成。
//!
//! - 网关正在运行时经本机安全 IPC 操作，保证 `<data>/gateway.json` 唯一写入者；
//! - 网关未运行时自动回退为离线读写 `<data>/gateway.json`（缺失 `master.key` 时自动以 `0600` 生成）。

use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Subcommand;
use serde::Serialize;
use serde_json::{Value, json};
use zenpie_api::NewKeyResponse;
use zenpie_core::config::{AdminKeyRecord, ApiKeyRecord, GatewayConfig};
use zenpie_core::crypto::{MasterKey, generate_secret, hash_secret};
use zenpie_gateway::InitialBootstrap;

use super::{IpcError, dirs, fail, print_json, try_ipc};

#[derive(Debug, Subcommand)]
pub(crate) enum KeyCommand {
    /// 列出已签发的管理密钥与 AI 调用密钥。
    List {
        /// 以 JSON 输出。
        #[arg(long)]
        json: bool,
    },
    /// 签发新的管理密钥或 AI 调用密钥（密钥明文仅本次显示）。
    Add {
        /// 签发管理密钥（`zpa_...`，用于管理接口与桌面端连接远程服务器）。
        #[arg(long, conflicts_with = "api")]
        admin: bool,
        /// 签发 AI 调用密钥（`zpk_...`，用于 AI 接口与 MCP 客户端；默认类型）。
        #[arg(long, conflicts_with = "admin")]
        api: bool,
        /// 密钥备注名称（如设备名或 AI 工具名）。
        #[arg(long, default_value = "cli")]
        label: String,
        /// 以 JSON 输出。
        #[arg(long)]
        json: bool,
    },
    /// 一键生成桌面端连接远程服务器配对码（同时签发管理密钥与 AI 调用密钥）。
    Pair {
        /// 对外可访问的管理接口地址（如 `http://192.168.1.50:3626`；缺省自动探测）。
        #[arg(long)]
        url: Option<String>,
        /// 密钥备注名称（如桌面设备名）。
        #[arg(long, default_value = "remote-desktop")]
        label: String,
        /// 以 JSON 输出。
        #[arg(long)]
        json: bool,
    },
    /// 吊销指定 id 的管理密钥或 AI 调用密钥。
    Remove {
        /// 密钥 id（如 `adm_...` 或 `key_...`）。
        id: String,
    },
    /// 轮换指定 id 的密钥（保留原备注与范围设置，签发新密钥并吊销旧密钥）。
    Rotate {
        /// 密钥 id（如 `adm_...` 或 `key_...`）。
        id: String,
        /// 以 JSON 输出。
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Serialize)]
struct IssuedKeyOutput {
    kind: &'static str,
    label: String,
    id: String,
    secret: String,
}

#[derive(Debug, Serialize)]
struct PairingOutput {
    pairing_uri: String,
    admin_url: String,
    inference_url: String,
    name: String,
    label: String,
    admin_key: NewKeyResponse,
    api_key: NewKeyResponse,
}

pub(super) fn run_key_command(home: Option<&PathBuf>, command: KeyCommand) -> ExitCode {
    match command {
        KeyCommand::List { json } => list_keys(home, json),
        KeyCommand::Add {
            admin,
            api,
            label,
            json,
        } => {
            let is_admin = admin && !api;
            add_key(home, is_admin, &label, json)
        }
        KeyCommand::Pair { url, label, json } => pair_keys(home, url.as_deref(), &label, json),
        KeyCommand::Remove { id } => remove_key(home, &id),
        KeyCommand::Rotate { id, json } => rotate_key(home, &id, json),
    }
}

fn load_offline_config(home: Option<&PathBuf>) -> Result<(PathBuf, GatewayConfig), String> {
    let d = dirs(home)?;
    d.ensure().map_err(|e| e.to_string())?;
    let master = MasterKey::load(&d.data.join("master.key"), true).map_err(|e| e.to_string())?;
    let cfg_path = d.data.join("gateway.json");
    let cfg = GatewayConfig::load(&cfg_path, &master).map_err(|e| e.to_string())?;
    Ok((cfg_path, cfg))
}

fn new_offline_id(prefix: &str) -> Result<String, String> {
    let raw = generate_secret(prefix).map_err(|e| e.to_string())?;
    Ok(raw.chars().take(prefix.len() + 1 + 10).collect())
}

fn mint_offline_admin_key(cfg: &mut GatewayConfig, label: &str) -> Result<NewKeyResponse, String> {
    let secret = generate_secret("zpa").map_err(|e| e.to_string())?;
    let id = new_offline_id("adm")?;
    cfg.admin_keys.push(AdminKeyRecord {
        id: id.clone(),
        label: label.to_string(),
        sha256: hash_secret(&secret),
        created_at: zenpie_x::now_unix_secs(),
    });
    Ok(NewKeyResponse { id, secret })
}

fn mint_offline_api_key(
    cfg: &mut GatewayConfig,
    template: Option<&ApiKeyRecord>,
    label: &str,
) -> Result<NewKeyResponse, String> {
    let secret = generate_secret("zpk").map_err(|e| e.to_string())?;
    let id = new_offline_id("key")?;
    cfg.api_keys.push(ApiKeyRecord {
        id: id.clone(),
        label: label.to_string(),
        sha256: hash_secret(&secret),
        agent: template.and_then(|t| t.agent.clone()),
        models: template.map(|t| t.models.clone()).unwrap_or_default(),
        allowed_zones: template
            .map(|t| t.allowed_zones.clone())
            .unwrap_or_default(),
        allowed_envs: template.map(|t| t.allowed_envs.clone()).unwrap_or_default(),
        profile: template.and_then(|t| t.profile.clone()),
        created_at: zenpie_x::now_unix_secs(),
    });
    Ok(NewKeyResponse { id, secret })
}

fn parse_new_key_response(v: &Value) -> Result<NewKeyResponse, String> {
    let id = v
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| "密钥签发响应缺少 id".to_string())?;
    let secret = v
        .get("secret")
        .and_then(Value::as_str)
        .ok_or_else(|| "密钥签发响应缺少 secret".to_string())?;
    Ok(NewKeyResponse {
        id: id.to_string(),
        secret: secret.to_string(),
    })
}

fn list_keys(home: Option<&PathBuf>, as_json: bool) -> ExitCode {
    let (admin_keys, api_keys) = match try_ipc(home, json!({"cmd": "admin-key.list"})) {
        Ok(admins) => match try_ipc(home, json!({"cmd": "api-key.list"})) {
            Ok(apis) => (admins, apis),
            Err(e) => return fail(e),
        },
        Err(IpcError::Remote(e)) => return fail(e),
        Err(IpcError::Unavailable(_)) => {
            let (_, cfg) = match load_offline_config(home) {
                Ok(r) => r,
                Err(e) => return fail(e),
            };
            let admins = json!(
                cfg.admin_keys
                    .iter()
                    .map(|k| json!({"id": k.id, "label": k.label, "created_at": k.created_at}))
                    .collect::<Vec<_>>()
            );
            let apis = json!(
                cfg.api_keys
                    .iter()
                    .map(|k| json!({
                        "id": k.id,
                        "label": k.label,
                        "agent": k.agent,
                        "models": k.models,
                        "allowed_zones": k.allowed_zones,
                        "allowed_envs": k.allowed_envs,
                        "profile": k.profile,
                        "created_at": k.created_at,
                    }))
                    .collect::<Vec<_>>()
            );
            (admins, apis)
        }
    };

    if as_json {
        return print_json(&json!({
            "admin_keys": admin_keys,
            "api_keys": api_keys,
        }));
    }

    let admin_arr = admin_keys.as_array().cloned().unwrap_or_default();
    let api_arr = api_keys.as_array().cloned().unwrap_or_default();
    println!("管理密钥（{}）：", admin_arr.len());
    if admin_arr.is_empty() {
        println!("  （无）");
    } else {
        for k in &admin_arr {
            println!(
                "  {:<18} {:<22} created_at={}",
                k.get("id").and_then(Value::as_str).unwrap_or("-"),
                k.get("label").and_then(Value::as_str).unwrap_or("-"),
                k.get("created_at").and_then(Value::as_u64).unwrap_or(0),
            );
        }
    }
    println!("AI 调用密钥（{}）：", api_arr.len());
    if api_arr.is_empty() {
        println!("  （无）");
    } else {
        for k in &api_arr {
            let agent = k.get("agent").and_then(Value::as_str).unwrap_or("*");
            println!(
                "  {:<18} {:<22} agent={:<14} created_at={}",
                k.get("id").and_then(Value::as_str).unwrap_or("-"),
                k.get("label").and_then(Value::as_str).unwrap_or("-"),
                agent,
                k.get("created_at").and_then(Value::as_u64).unwrap_or(0),
            );
        }
    }
    ExitCode::SUCCESS
}

fn add_key(home: Option<&PathBuf>, is_admin: bool, label: &str, as_json: bool) -> ExitCode {
    let cmd = if is_admin {
        "admin-key.add"
    } else {
        "api-key.add"
    };
    let created = match try_ipc(home, json!({"cmd": cmd, "label": label})) {
        Ok(v) => match parse_new_key_response(&v) {
            Ok(r) => r,
            Err(e) => return fail(e),
        },
        Err(IpcError::Remote(e)) => return fail(e),
        Err(IpcError::Unavailable(_)) => {
            let (cfg_path, mut cfg) = match load_offline_config(home) {
                Ok(r) => r,
                Err(e) => return fail(e),
            };
            let minted = if is_admin {
                mint_offline_admin_key(&mut cfg, label)
            } else {
                mint_offline_api_key(&mut cfg, None, label)
            };
            let r = match minted {
                Ok(r) => r,
                Err(e) => return fail(e),
            };
            if let Err(e) = cfg.save(&cfg_path) {
                return fail(e);
            }
            r
        }
    };

    let kind = if is_admin { "admin" } else { "api" };
    if as_json {
        return print_json(&IssuedKeyOutput {
            kind,
            label: label.to_string(),
            id: created.id,
            secret: created.secret,
        });
    }
    let kind_zh = if is_admin {
        "管理密钥"
    } else {
        "AI 调用密钥"
    };
    println!("已签发{kind_zh}（明文仅本次显示，请立即保存）：");
    println!("  ID：{}", created.id);
    println!("  备注：{label}");
    println!("  密钥：{}", created.secret);
    ExitCode::SUCCESS
}

fn pair_keys(
    home: Option<&PathBuf>,
    url_override: Option<&str>,
    label: &str,
    as_json: bool,
) -> ExitCode {
    let custom_url = match url_override.map(normalize_public_admin_url).transpose() {
        Ok(u) => u,
        Err(e) => return fail(e),
    };

    let (admin_key, api_key, admin_url, inference_url, name) =
        match try_ipc(home, json!({"cmd": "status"})) {
            Ok(st) => {
                let adm_v = match try_ipc(home, json!({"cmd": "admin-key.add", "label": label})) {
                    Ok(v) => v,
                    Err(e) => return fail(e),
                };
                let api_v = match try_ipc(home, json!({"cmd": "api-key.add", "label": label})) {
                    Ok(v) => v,
                    Err(e) => return fail(e),
                };
                let adm = match parse_new_key_response(&adm_v) {
                    Ok(r) => r,
                    Err(e) => return fail(e),
                };
                let api = match parse_new_key_response(&api_v) {
                    Ok(r) => r,
                    Err(e) => return fail(e),
                };
                let admin_addr = st
                    .get("admin_addr")
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse::<SocketAddr>().ok());
                let inf_addr = st
                    .get("inference_addr")
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse::<SocketAddr>().ok());
                let zone = st.get("zone").and_then(Value::as_str).unwrap_or("local");
                let resolved_admin = custom_url.clone().unwrap_or_else(|| {
                    admin_addr.map_or_else(default_admin_url, display_http_url_for_addr)
                });
                let resolved_inf = derive_inference_base_url(
                    custom_url.as_deref(),
                    inf_addr.map(|a| a.port()).unwrap_or(3625),
                    inf_addr,
                );
                let node_name = resolve_node_display_name(None, zone);
                (adm, api, resolved_admin, resolved_inf, node_name)
            }
            Err(IpcError::Remote(e)) => return fail(e),
            Err(IpcError::Unavailable(_)) => {
                let (cfg_path, mut cfg) = match load_offline_config(home) {
                    Ok(r) => r,
                    Err(e) => return fail(e),
                };
                let adm = match mint_offline_admin_key(&mut cfg, label) {
                    Ok(r) => r,
                    Err(e) => return fail(e),
                };
                let api = match mint_offline_api_key(&mut cfg, None, label) {
                    Ok(r) => r,
                    Err(e) => return fail(e),
                };
                if let Err(e) = cfg.save(&cfg_path) {
                    return fail(e);
                }
                let resolved_admin = custom_url.clone().unwrap_or_else(default_admin_url);
                let resolved_inf = derive_inference_base_url(custom_url.as_deref(), 3625, None);
                let node_name = resolve_node_display_name(cfg.env.as_deref(), &cfg.zone);
                (adm, api, resolved_admin, resolved_inf, node_name)
            }
        };

    let pairing_uri =
        build_pairing_uri(&admin_url, &admin_key.secret, Some(&api_key.secret), &name);
    let payload = PairingOutput {
        pairing_uri: pairing_uri.clone(),
        admin_url: admin_url.clone(),
        inference_url: inference_url.clone(),
        name,
        label: label.to_string(),
        admin_key,
        api_key,
    };
    if as_json {
        return print_json(&payload);
    }

    println!("已签发远程服务器连接配对码（密钥明文仅本次显示，请妥善保存）：");
    println!("  桌面端连接配对码：");
    println!("    {}", payload.pairing_uri);
    println!("  管理接口地址：{admin_url}");
    println!(
        "  管理密钥（{}）：{}",
        payload.admin_key.id, payload.admin_key.secret
    );
    println!("  AI 工具调用地址：{inference_url}/v1");
    println!(
        "  AI 调用密钥（{}）：{}",
        payload.api_key.id, payload.api_key.secret
    );
    ExitCode::SUCCESS
}

fn remove_key(home: Option<&PathBuf>, id: &str) -> ExitCode {
    match try_ipc(home, json!({"cmd": "admin-key.list"})) {
        Ok(admins) => {
            let is_admin = admins.as_array().is_some_and(|arr| {
                arr.iter()
                    .any(|k| k.get("id").and_then(Value::as_str) == Some(id))
            });
            let cmd = if is_admin {
                "admin-key.remove"
            } else {
                "api-key.remove"
            };
            match try_ipc(home, json!({"cmd": cmd, "id": id})) {
                Ok(_) => {
                    println!("已吊销密钥 {id}");
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        Err(IpcError::Remote(e)) => fail(e),
        Err(IpcError::Unavailable(_)) => {
            let (cfg_path, mut cfg) = match load_offline_config(home) {
                Ok(r) => r,
                Err(e) => return fail(e),
            };
            let adm_before = cfg.admin_keys.len();
            cfg.admin_keys.retain(|k| k.id != id);
            let api_before = cfg.api_keys.len();
            if cfg.admin_keys.len() == adm_before {
                cfg.api_keys.retain(|k| k.id != id);
            }
            if cfg.admin_keys.len() == adm_before && cfg.api_keys.len() == api_before {
                return fail(format!("密钥 {id} 不存在"));
            }
            if let Err(e) = cfg.save(&cfg_path) {
                return fail(e);
            }
            println!("已吊销密钥 {id}");
            ExitCode::SUCCESS
        }
    }
}

fn rotate_key(home: Option<&PathBuf>, id: &str, as_json: bool) -> ExitCode {
    let (kind, rotated) = match try_ipc(home, json!({"cmd": "admin-key.list"})) {
        Ok(admins) => {
            let is_admin = admins.as_array().is_some_and(|arr| {
                arr.iter()
                    .any(|k| k.get("id").and_then(Value::as_str) == Some(id))
            });
            let cmd = if is_admin {
                "admin-key.rotate"
            } else {
                "api-key.rotate"
            };
            let v = match try_ipc(home, json!({"cmd": cmd, "id": id})) {
                Ok(v) => v,
                Err(e) => return fail(e),
            };
            let parsed = match parse_new_key_response(&v) {
                Ok(r) => r,
                Err(e) => return fail(e),
            };
            (if is_admin { "admin" } else { "api" }, parsed)
        }
        Err(IpcError::Remote(e)) => return fail(e),
        Err(IpcError::Unavailable(_)) => {
            let (cfg_path, mut cfg) = match load_offline_config(home) {
                Ok(r) => r,
                Err(e) => return fail(e),
            };
            let outcome = if let Some(idx) = cfg.admin_keys.iter().position(|k| k.id == id) {
                let label = cfg.admin_keys[idx].label.clone();
                let fresh = match mint_offline_admin_key(&mut cfg, &label) {
                    Ok(r) => r,
                    Err(e) => return fail(e),
                };
                cfg.admin_keys.retain(|k| k.id != id);
                ("admin", fresh)
            } else if let Some(existing) = cfg.api_keys.iter().find(|k| k.id == id).cloned() {
                let fresh = match mint_offline_api_key(&mut cfg, Some(&existing), &existing.label) {
                    Ok(r) => r,
                    Err(e) => return fail(e),
                };
                cfg.api_keys.retain(|k| k.id != id);
                ("api", fresh)
            } else {
                return fail(format!("密钥 {id} 不存在"));
            };
            if let Err(e) = cfg.save(&cfg_path) {
                return fail(e);
            }
            outcome
        }
    };

    if as_json {
        return print_json(&json!({
            "kind": kind,
            "replaced_id": id,
            "id": rotated.id,
            "secret": rotated.secret,
        }));
    }
    println!("已轮换密钥（旧密钥 {id} 已失效，新密钥明文仅本次显示）：");
    println!("  新 ID：{}", rotated.id);
    println!("  新密钥：{}", rotated.secret);
    ExitCode::SUCCESS
}

pub(super) fn normalize_public_admin_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return Err("管理接口地址不能为空且不能包含空白字符".to_string());
    }
    let with_scheme = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else if trimmed.contains("://") {
        return Err(format!(
            "不支持的地址协议 `{trimmed}`（仅支持 http:// 或 https://）"
        ));
    } else {
        format!("http://{trimmed}")
    };
    let rest = with_scheme
        .strip_prefix("https://")
        .or_else(|| with_scheme.strip_prefix("http://"))
        .unwrap_or_default();
    if rest.is_empty() || rest.starts_with('/') {
        return Err(format!("管理接口地址 `{raw}` 缺少主机名"));
    }
    Ok(with_scheme)
}

fn default_admin_url() -> String {
    let host = resolve_display_host(IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED));
    format!("http://{host}:3626")
}

fn display_http_url_for_addr(addr: SocketAddr) -> String {
    let host = resolve_display_host(addr.ip());
    format!("http://{host}:{}", addr.port())
}

fn derive_inference_base_url(
    custom_admin_url: Option<&str>,
    inference_port: u16,
    inference_addr: Option<SocketAddr>,
) -> String {
    if let Some(admin_url) = custom_admin_url
        && let Some((scheme, rest)) = admin_url.split_once("://")
    {
        let authority = rest.split('/').next().unwrap_or_default();
        let host = if authority.starts_with('[') {
            authority
                .find(']')
                .map(|idx| &authority[..=idx])
                .unwrap_or(authority)
        } else {
            authority.split(':').next().unwrap_or(authority)
        };
        if !host.is_empty() {
            return format!("{scheme}://{host}:{inference_port}");
        }
    }
    if let Some(addr) = inference_addr {
        return display_http_url_for_addr(addr);
    }
    let host = resolve_display_host(IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED));
    format!("http://{host}:{inference_port}")
}

pub(super) fn resolve_display_host(bind_ip: IpAddr) -> String {
    if let Ok(env_host) = std::env::var("ZENPIE_PUBLIC_HOST") {
        let cleaned = env_host
            .trim()
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .split('/')
            .next()
            .unwrap_or_default()
            .trim();
        if !cleaned.is_empty() {
            if cleaned.contains(':') && !cleaned.starts_with('[') {
                return format!("[{cleaned}]");
            }
            return cleaned.to_string();
        }
    }
    let ip = if bind_ip.is_unspecified() {
        probe_outbound_ip(bind_ip).unwrap_or(match bind_ip {
            IpAddr::V4(_) => IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            IpAddr::V6(_) => IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
        })
    } else {
        bind_ip
    };
    match ip {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => format!("[{v6}]"),
    }
}

fn probe_outbound_ip(bind_ip: IpAddr) -> Option<IpAddr> {
    let target = match bind_ip {
        IpAddr::V4(_) => "198.51.100.1:80",
        IpAddr::V6(_) => "[2001:db8::1]:80",
    };
    let sock = UdpSocket::bind((bind_ip, 0)).ok()?;
    sock.connect(target).ok()?;
    let ip = sock.local_addr().ok()?.ip();
    (!ip.is_unspecified()).then_some(ip)
}

pub(super) fn resolve_node_display_name(env_label: Option<&str>, zone: &str) -> String {
    if let Some(label) = env_label.map(str::trim).filter(|s| !s.is_empty()) {
        return label.to_string();
    }
    for var in ["HOSTNAME", "COMPUTERNAME"] {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    let z = zone.trim();
    if z.is_empty() {
        "zenpie".to_string()
    } else {
        z.to_string()
    }
}

fn percent_encode_bytes(input: &str, allow_url_delims: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        let unreserved = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~');
        let url_safe = allow_url_delims && matches!(b, b':' | b'/' | b'[' | b']');
        if unreserved || url_safe {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub(super) fn build_pairing_uri(
    admin_url: &str,
    admin_key: &str,
    api_key: Option<&str>,
    name: &str,
) -> String {
    let enc_url = percent_encode_bytes(admin_url.trim().trim_end_matches('/'), true);
    let enc_key = percent_encode_bytes(admin_key.trim(), false);
    let enc_name = percent_encode_bytes(name.trim(), false);
    match api_key.map(str::trim).filter(|s| !s.is_empty()) {
        Some(api) => {
            let enc_api = percent_encode_bytes(api, false);
            format!(
                "zenpie://connect?url={enc_url}&key={enc_key}&api_key={enc_api}&name={enc_name}"
            )
        }
        None => format!("zenpie://connect?url={enc_url}&key={enc_key}&name={enc_name}"),
    }
}

pub(super) fn format_first_boot_box(
    boot: &InitialBootstrap,
    admin_addr: SocketAddr,
    inference_addr: SocketAddr,
) -> String {
    let admin_url = display_http_url_for_addr(admin_addr);
    let inference_url = display_http_url_for_addr(inference_addr);
    let name = resolve_node_display_name(boot.env.as_deref(), &boot.zone);
    let pairing_uri = build_pairing_uri(
        &admin_url,
        &boot.admin_key.secret,
        Some(&boot.api_key.secret),
        &name,
    );
    let mut out = String::new();
    out.push_str("╭──────────────────────────────────────────────────────────────╮\n");
    out.push_str("│ ZenPie 首次启动：连接信息与初始密钥（仅本次显示，请立即保存） │\n");
    out.push_str("╰──────────────────────────────────────────────────────────────╯\n");
    out.push_str("  桌面端连接配对码（打开桌面端“连接远程服务器”粘贴即可一键连接）：\n");
    out.push_str(&format!("    {pairing_uri}\n\n"));
    out.push_str(&format!("  管理接口地址：{admin_url}\n"));
    out.push_str(&format!(
        "  管理密钥（仅首次显示）：{}\n\n",
        boot.admin_key.secret
    ));
    out.push_str(&format!("  AI 工具调用地址：{inference_url}/v1\n"));
    out.push_str(&format!(
        "  AI 调用密钥（仅首次显示）：{}\n\n",
        boot.api_key.secret
    ));
    out.push_str("  后续随时签发新的配对码或密钥：\n");
    out.push_str("    zenpie key pair --url http://<服务器地址>:3626\n");
    out.push_str("    zenpie key add --admin --label <设备名>\n");
    out.push_str("    zenpie key add --api --label <工具名>");
    if admin_addr.ip().is_unspecified() {
        out.push_str(
            "\n  提示：容器或跨网部署时可设置 ZENPIE_PUBLIC_HOST=<服务器IP>，或用 `zenpie key pair --url` 生成指定地址的配对码。",
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_uri_preserves_clean_url_and_encodes_special_name() {
        let uri = build_pairing_uri(
            "http://192.168.1.50:3626/",
            "zpa_admin_demo-123",
            Some("zpk_api_demo_456"),
            "家里 NAS & Docker",
        );
        assert!(
            uri.starts_with(
                "zenpie://connect?url=http://192.168.1.50:3626&key=zpa_admin_demo-123&api_key=zpk_api_demo_456&name="
            ),
            "{uri}"
        );
        assert!(uri.contains("%26"), "name 中的 & 必须百分号编码：{uri}");
        assert!(!uri.contains(' '), "URI 不得包含裸空格：{uri}");
    }

    #[test]
    fn normalize_public_admin_url_handles_scheme_and_trailing_slash() {
        assert_eq!(
            normalize_public_admin_url("http://10.0.0.8:3626/").expect("http"),
            "http://10.0.0.8:3626"
        );
        assert_eq!(
            normalize_public_admin_url("192.168.1.20:3626").expect("bare host:port"),
            "http://192.168.1.20:3626"
        );
        assert!(normalize_public_admin_url("").is_err());
        assert!(normalize_public_admin_url("ftp://example.com").is_err());
    }

    #[test]
    fn first_boot_box_contains_pairing_uri_and_both_initial_keys() {
        let boot = InitialBootstrap {
            admin_key: NewKeyResponse {
                id: "adm_init".into(),
                secret: "zpa_first_boot_admin".into(),
            },
            api_key: NewKeyResponse {
                id: "key_init".into(),
                secret: "zpk_first_boot_api".into(),
            },
            zone: "intranet".into(),
            env: Some("docker-hk".into()),
        };
        let admin_addr: SocketAddr = "127.0.0.1:3626".parse().expect("addr");
        let inf_addr: SocketAddr = "127.0.0.1:3625".parse().expect("addr");
        let text = format_first_boot_box(&boot, admin_addr, inf_addr);
        assert!(text.contains(
            "zenpie://connect?url=http://127.0.0.1:3626&key=zpa_first_boot_admin&api_key=zpk_first_boot_api&name=docker-hk"
        ));
        assert!(text.contains("http://127.0.0.1:3625/v1"));
        assert!(text.contains("zenpie key pair"));
        assert!(text.contains("zenpie key add"));
    }
}
