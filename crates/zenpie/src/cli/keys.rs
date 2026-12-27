use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::process::ExitCode;

use deser::Serialize;
use zenpie_api::NewKeyResponse;
use zenpie_core::config::{AdminKeyRecord, ApiKeyRecord, GatewayConfig};
use zenpie_core::crypto::{MasterKey, generate_secret, hash_secret};
use zenpie_gateway::InitialBootstrap;
use zenpie_x::json::{Value, json};

use super::{IpcError, dirs, fail, print_json, try_ipc};

#[derive(Debug)]
pub(crate) enum KeyCommand {
    List {
        json: bool,
    },
    Add {
        admin: bool,
        api: bool,
        label: String,
        json: bool,
    },
    Pair {
        url: Option<String>,
        label: String,
        json: bool,
    },
    Remove {
        id: String,
    },
    Rotate {
        id: String,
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
    let res = match command {
        KeyCommand::List { json } => list_keys(home, json),
        KeyCommand::Add {
            admin,
            api,
            label,
            json,
        } => add_key(home, admin && !api, &label, json),
        KeyCommand::Pair { url, label, json } => pair_keys(home, url.as_deref(), &label, json),
        KeyCommand::Remove { id } => remove_key(home, &id),
        KeyCommand::Rotate { id, json } => rotate_key(home, &id, json),
    };
    res.unwrap_or_else(fail)
}

fn ipc_opt(home: Option<&PathBuf>, req: Value) -> Result<Option<Value>, String> {
    match try_ipc(home, req) {
        Ok(v) => Ok(Some(v)),
        Err(IpcError::Unavailable(_)) => Ok(None),
        Err(IpcError::Remote(e)) => Err(e),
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
    Ok(generate_secret(prefix)
        .map_err(|e| e.to_string())?
        .chars()
        .take(prefix.len() + 11)
        .collect())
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
        purpose: template.and_then(|t| t.purpose.clone()),
        created_at: zenpie_x::now_unix_secs(),
    });
    Ok(NewKeyResponse { id, secret })
}

fn parse_new_key_response(v: Value) -> Result<NewKeyResponse, String> {
    zenpie_x::json::from_value(v).map_err(|e| format!("密钥签发响应无效：{e}"))
}

fn print_key_rows(title: &str, rows: &Value, show_agent: bool) {
    let arr = rows.as_array().map(Vec::as_slice).unwrap_or(&[]);
    println!("{title}（{}）：", arr.len());
    if arr.is_empty() {
        println!("  （无）");
        return;
    }
    for k in arr {
        let id = k.get("id").and_then(Value::as_str).unwrap_or("-");
        let label = k.get("label").and_then(Value::as_str).unwrap_or("-");
        let created = k.get("created_at").and_then(Value::as_u64).unwrap_or(0);
        if show_agent {
            let agent = k.get("agent").and_then(Value::as_str).unwrap_or("*");
            println!("  {id:<18} {label:<22} agent={agent:<14} created_at={created}");
        } else {
            println!("  {id:<18} {label:<22} created_at={created}");
        }
    }
}

fn list_keys(home: Option<&PathBuf>, as_json: bool) -> Result<ExitCode, String> {
    let (admin_keys, api_keys) = match ipc_opt(home, json!({"cmd": "admin-key.list"}))? {
        Some(admins) => (
            admins,
            ipc_opt(home, json!({"cmd": "api-key.list"}))?.unwrap_or_default(),
        ),
        None => {
            let (_, cfg) = load_offline_config(home)?;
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
        return Ok(print_json(
            &json!({ "admin_keys": admin_keys, "api_keys": api_keys }),
        ));
    }
    print_key_rows("管理密钥", &admin_keys, false);
    print_key_rows("AI 调用密钥", &api_keys, true);
    Ok(ExitCode::SUCCESS)
}

fn add_key(
    home: Option<&PathBuf>,
    is_admin: bool,
    label: &str,
    as_json: bool,
) -> Result<ExitCode, String> {
    let cmd = if is_admin {
        "admin-key.add"
    } else {
        "api-key.add"
    };
    let created = match ipc_opt(home, json!({"cmd": cmd, "label": label}))? {
        Some(v) => parse_new_key_response(v)?,
        None => {
            let (cfg_path, mut cfg) = load_offline_config(home)?;
            let r = if is_admin {
                mint_offline_admin_key(&mut cfg, label)?
            } else {
                mint_offline_api_key(&mut cfg, None, label)?
            };
            cfg.save(&cfg_path).map_err(|e| e.to_string())?;
            r
        }
    };
    let (kind, kind_zh) = if is_admin {
        ("admin", "管理密钥")
    } else {
        ("api", "AI 调用密钥")
    };
    if as_json {
        return Ok(print_json(&IssuedKeyOutput {
            kind,
            label: label.to_string(),
            id: created.id,
            secret: created.secret,
        }));
    }
    println!("已签发{kind_zh}（明文仅本次显示，请立即保存）：");
    println!(
        "  ID：{}\n  备注：{label}\n  密钥：{}",
        created.id, created.secret
    );
    Ok(ExitCode::SUCCESS)
}

fn pair_keys(
    home: Option<&PathBuf>,
    url_override: Option<&str>,
    label: &str,
    as_json: bool,
) -> Result<ExitCode, String> {
    let custom_url = url_override.map(normalize_public_admin_url).transpose()?;
    let (admin_key, api_key, admin_url, inference_url, name) =
        match ipc_opt(home, json!({"cmd": "status"}))? {
            Some(st) => {
                let adm = parse_new_key_response(super::ipc(
                    home,
                    json!({"cmd": "admin-key.add", "label": label}),
                )?)?;
                let api = parse_new_key_response(super::ipc(
                    home,
                    json!({"cmd": "api-key.add", "label": label}),
                )?)?;
                let parse_addr = |key| {
                    st.get(key)
                        .and_then(Value::as_str)
                        .and_then(|s| s.parse::<SocketAddr>().ok())
                };
                let admin_addr = parse_addr("admin_addr");
                let inf_addr = parse_addr("inference_addr");
                let zone = st.get("zone").and_then(Value::as_str).unwrap_or("local");
                let resolved_admin = custom_url.clone().unwrap_or_else(|| {
                    admin_addr.map_or_else(default_admin_url, display_http_url_for_addr)
                });
                let resolved_inf = derive_inference_base_url(
                    custom_url.as_deref(),
                    inf_addr.map_or(3625, |a| a.port()),
                    inf_addr,
                );
                (
                    adm,
                    api,
                    resolved_admin,
                    resolved_inf,
                    resolve_node_display_name(None, zone),
                )
            }
            None => {
                let (cfg_path, mut cfg) = load_offline_config(home)?;
                let adm = mint_offline_admin_key(&mut cfg, label)?;
                let api = mint_offline_api_key(&mut cfg, None, label)?;
                cfg.save(&cfg_path).map_err(|e| e.to_string())?;
                let resolved_admin = custom_url.clone().unwrap_or_else(default_admin_url);
                let resolved_inf = derive_inference_base_url(custom_url.as_deref(), 3625, None);
                (
                    adm,
                    api,
                    resolved_admin,
                    resolved_inf,
                    resolve_node_display_name(cfg.env.as_deref(), &cfg.zone),
                )
            }
        };

    let pairing_uri =
        build_pairing_uri(&admin_url, &admin_key.secret, Some(&api_key.secret), &name);
    let payload = PairingOutput {
        pairing_uri,
        admin_url,
        inference_url,
        name,
        label: label.to_string(),
        admin_key,
        api_key,
    };
    if as_json {
        return Ok(print_json(&payload));
    }
    println!("已签发远程服务器连接配对码（密钥明文仅本次显示，请妥善保存）：");
    println!("  桌面端连接配对码：\n    {}", payload.pairing_uri);
    println!("  管理接口地址：{}", payload.admin_url);
    println!(
        "  管理密钥（{}）：{}",
        payload.admin_key.id, payload.admin_key.secret
    );
    println!("  AI 工具调用地址：{}/v1", payload.inference_url);
    println!(
        "  AI 调用密钥（{}）：{}",
        payload.api_key.id, payload.api_key.secret
    );
    Ok(ExitCode::SUCCESS)
}

fn ipc_is_admin_key(admins: &Value, id: &str) -> bool {
    admins.as_array().is_some_and(|arr| {
        arr.iter()
            .any(|k| k.get("id").and_then(Value::as_str) == Some(id))
    })
}

fn remove_key(home: Option<&PathBuf>, id: &str) -> Result<ExitCode, String> {
    match ipc_opt(home, json!({"cmd": "admin-key.list"}))? {
        Some(admins) => {
            let cmd = if ipc_is_admin_key(&admins, id) {
                "admin-key.remove"
            } else {
                "api-key.remove"
            };
            super::ipc(home, json!({"cmd": cmd, "id": id}))?;
        }
        None => {
            let (cfg_path, mut cfg) = load_offline_config(home)?;
            let adm_before = cfg.admin_keys.len();
            cfg.admin_keys.retain(|k| k.id != id);
            let api_before = cfg.api_keys.len();
            if cfg.admin_keys.len() == adm_before {
                cfg.api_keys.retain(|k| k.id != id);
            }
            if cfg.admin_keys.len() == adm_before && cfg.api_keys.len() == api_before {
                return Err(format!("密钥 {id} 不存在"));
            }
            cfg.save(&cfg_path).map_err(|e| e.to_string())?;
        }
    }
    println!("已吊销密钥 {id}");
    Ok(ExitCode::SUCCESS)
}

fn rotate_key(home: Option<&PathBuf>, id: &str, as_json: bool) -> Result<ExitCode, String> {
    let (kind, rotated) = match ipc_opt(home, json!({"cmd": "admin-key.list"}))? {
        Some(admins) => {
            let is_admin = ipc_is_admin_key(&admins, id);
            let cmd = if is_admin {
                "admin-key.rotate"
            } else {
                "api-key.rotate"
            };
            let parsed = parse_new_key_response(super::ipc(home, json!({"cmd": cmd, "id": id}))?)?;
            (if is_admin { "admin" } else { "api" }, parsed)
        }
        None => {
            let (cfg_path, mut cfg) = load_offline_config(home)?;
            let outcome =
                if let Some(existing) = cfg.admin_keys.iter().find(|k| k.id == id).cloned() {
                    let fresh = mint_offline_admin_key(&mut cfg, &existing.label)?;
                    cfg.admin_keys.retain(|k| k.id != id);
                    ("admin", fresh)
                } else if let Some(existing) = cfg.api_keys.iter().find(|k| k.id == id).cloned() {
                    let fresh = mint_offline_api_key(&mut cfg, Some(&existing), &existing.label)?;
                    cfg.api_keys.retain(|k| k.id != id);
                    ("api", fresh)
                } else {
                    return Err(format!("密钥 {id} 不存在"));
                };
            cfg.save(&cfg_path).map_err(|e| e.to_string())?;
            outcome
        }
    };
    if as_json {
        return Ok(print_json(&json!({
            "kind": kind,
            "replaced_id": id,
            "id": rotated.id,
            "secret": rotated.secret,
        })));
    }
    println!("已轮换密钥（旧密钥 {id} 已失效，新密钥明文仅本次显示）：");
    println!("  新 ID：{}\n  新密钥：{}", rotated.id, rotated.secret);
    Ok(ExitCode::SUCCESS)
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

pub(super) fn build_pairing_uri(
    admin_url: &str,
    admin_key: &str,
    api_key: Option<&str>,
    name: &str,
) -> String {
    let enc_url =
        zenpie_x::percent_encode_with_allowed(admin_url.trim().trim_end_matches('/'), b":/[]");
    let enc_key = zenpie_x::percent_encode(admin_key.trim());
    let enc_name = zenpie_x::percent_encode(name.trim());
    match api_key.map(str::trim).filter(|s| !s.is_empty()) {
        Some(api) => {
            let enc_api = zenpie_x::percent_encode(api);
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
    use std::fmt::Write as _;

    let mut out = String::new();
    out.push_str("╭──────────────────────────────────────────────────────────────╮\n");
    out.push_str("│ ZenPie 首次启动：连接信息与初始密钥（仅本次显示，请立即保存） │\n");
    out.push_str("╰──────────────────────────────────────────────────────────────╯\n");
    out.push_str("  桌面端连接配对码（打开桌面端“连接远程服务器”粘贴即可一键连接）：\n");
    let _ = writeln!(out, "    {pairing_uri}\n");
    let _ = writeln!(out, "  管理接口地址：{admin_url}");
    let _ = writeln!(out, "  管理密钥（仅首次显示）：{}\n", boot.admin_key.secret);
    let _ = writeln!(out, "  AI 工具调用地址：{inference_url}/v1");
    let _ = writeln!(
        out,
        "  AI 调用密钥（仅首次显示）：{}\n",
        boot.api_key.secret
    );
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
