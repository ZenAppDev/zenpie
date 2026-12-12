//! 插件离线扫描、打包、安全模式与 `zenpie mcp` stdio JSON-RPC 桥接。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde::Serialize;
use zenpie_host::probe::CrashGuard;
use zenpie_host::{
    Candidate, GateOutcome, HostPolicy, TrustLedger, Version, digest_dir, gate, scan_root,
};

use super::{SafeModeCommand, fail, ipc, ipc_print, print_json, runtime};

#[derive(Debug, Serialize)]
struct PluginRow {
    id: String,
    version: String,
    kind: String,
    sha256: Option<String>,
    outcome: String,
}

pub(super) fn plugins_list(
    plugins_dir: PathBuf,
    ledger: Option<PathBuf>,
    active: Option<Vec<String>>,
    headless: bool,
    json: bool,
) -> ExitCode {
    let policy = if headless {
        HostPolicy::headless()
    } else {
        HostPolicy::default()
    };
    let scan = scan_root(&plugins_dir, &policy);
    let ledger = match ledger {
        Some(path) => match std::fs::read_to_string(&path).map(|t| TrustLedger::from_toml(&t)) {
            Ok(Ok(l)) => l,
            Ok(Err(e)) => {
                return fail(format!(
                    "已授权权限记录文件 {} 格式无效：{e}",
                    path.display()
                ));
            }
            Err(e) => {
                return fail(format!(
                    "读取已授权权限记录文件 {} 失败：{e}",
                    path.display()
                ));
            }
        },
        None => TrustLedger::new(),
    };
    let mut rows = Vec::new();
    let mut candidates = Vec::new();
    for dir in &scan.plugins {
        match digest_dir(&dir.path, &dir.manifest) {
            Ok(sha256) => candidates.push(Candidate {
                manifest: dir.manifest.clone(),
                sha256,
                source: dir.manifest.repository.clone(),
            }),
            Err(e) => rows.push(PluginRow {
                id: dir.manifest.id.clone(),
                version: dir.manifest.version.clone(),
                kind: format!("{:?}", dir.manifest.kind),
                sha256: None,
                outcome: format!("rejected: {e}"),
            }),
        }
    }
    let active: BTreeSet<String> = active.map_or_else(
        || candidates.iter().map(|c| c.id().to_string()).collect(),
        |v| v.into_iter().collect(),
    );
    let host_version: Version = env!("CARGO_PKG_VERSION")
        .parse()
        .unwrap_or(Version::new(0, 0, 0));
    let report = gate(&candidates, &active, &ledger, host_version);
    for c in &candidates {
        let outcome = match report.outcome(c.id()) {
            Some(GateOutcome::Ready) => "ready".to_string(),
            Some(other) => format!("{other:?}"),
            None => "inactive".to_string(),
        };
        rows.push(PluginRow {
            id: c.id().to_string(),
            version: c.manifest.version.clone(),
            kind: format!("{:?}", c.manifest.kind),
            sha256: Some(c.sha256.clone()),
            outcome,
        });
    }
    for (path, err) in &scan.failures {
        rows.push(PluginRow {
            id: path.display().to_string(),
            version: String::new(),
            kind: String::new(),
            sha256: None,
            outcome: format!("scan failed: {err}"),
        });
    }
    rows.sort_by(|a, b| a.id.cmp(&b.id));
    if json {
        return print_json(&rows);
    }
    for r in &rows {
        let sha = r.sha256.as_deref().map_or("-", |s| &s[..12.min(s.len())]);
        println!(
            "{:<24} {:<10} {:<12} {:<14} {}",
            r.id, r.version, r.kind, sha, r.outcome
        );
    }
    ExitCode::SUCCESS
}

pub(super) fn safe_mode(state_dir: PathBuf, command: SafeModeCommand) -> ExitCode {
    let guard = match CrashGuard::open(&state_dir) {
        Ok(g) => g,
        Err(e) => return fail(format!("打开状态目录 {} 失败：{e}", state_dir.display())),
    };
    match command {
        SafeModeCommand::Status { json } => {
            let safe = match guard.safe_mode() {
                Ok(s) => s,
                Err(e) => return fail(e),
            };
            if json {
                return print_json(&serde_json::json!({
                    "safe_mode": safe,
                    "quarantined": guard.quarantined(),
                }));
            }
            match &safe {
                Some(s) => println!("安全模式：已开启（{}）", s.reason),
                None => println!("安全模式：未开启"),
            }
            for q in guard.quarantined() {
                println!(
                    "异常停用：{} {} sha256={}",
                    q.plugin_id, q.version, q.sha256
                );
            }
            ExitCode::SUCCESS
        }
        SafeModeCommand::Clear => match guard.clear_safe_mode() {
            Ok(true) => {
                println!("已退出安全模式");
                ExitCode::SUCCESS
            }
            Ok(false) => {
                println!("当前未处于安全模式");
                ExitCode::SUCCESS
            }
            Err(e) => fail(e),
        },
        SafeModeCommand::Release { plugin_id } => match guard.release(&plugin_id) {
            Ok(true) => {
                println!("已恢复异常停用的插件 {plugin_id}");
                ExitCode::SUCCESS
            }
            Ok(false) => fail(format!("{plugin_id} 不在异常停用列表中")),
            Err(e) => fail(e),
        },
    }
}

/// 从本地开发目录暂存并展示 Diff；给了 `--sha256` 且一致才落盘。
pub(super) fn preview_dev_then_apply(
    home: Option<&PathBuf>,
    dir: &Path,
    sha256: Option<&str>,
) -> ExitCode {
    let abs = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let diff = match ipc(
        home,
        serde_json::json!({"cmd": "plugins.preview-dev", "dir": abs.to_string_lossy()}),
    ) {
        Ok(d) => d,
        Err(e) => return fail(e),
    };
    let Some(confirmed) = sha256 else {
        eprintln!("请核对下方的权限变更，确认后传入 --sha256 <new_combined_sha256> 完成安装：");
        return print_json(&diff);
    };
    let Some(id) = diff.get("id").and_then(serde_json::Value::as_str) else {
        return fail("预览响应缺少插件 id");
    };
    ipc_print(
        home,
        serde_json::json!({"cmd": "plugins.apply", "id": id, "sha256": confirmed}),
    )
}

/// 暂存并展示 Diff；给了 `--sha256` 且与暂存一致才落盘（CLI 等价于原生确认框）。
pub(super) fn preview_then_apply(
    home: Option<&PathBuf>,
    id: &str,
    source: Option<&str>,
    sha256: Option<&str>,
) -> ExitCode {
    let diff = match ipc(
        home,
        serde_json::json!({"cmd": "plugins.preview", "id": id, "source": source}),
    ) {
        Ok(d) => d,
        Err(e) => return fail(e),
    };
    let Some(confirmed) = sha256 else {
        eprintln!("请核对下方的权限变更，确认后传入 --sha256 <new_combined_sha256> 完成安装：");
        return print_json(&diff);
    };
    ipc_print(
        home,
        serde_json::json!({"cmd": "plugins.apply", "id": id, "sha256": confirmed}),
    )
}

pub(super) fn pack(dir: &Path, output: Option<PathBuf>) -> ExitCode {
    let (bytes, sha) = match zenpie_host::package::pack(dir) {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    let out = output.unwrap_or_else(|| {
        let m = std::fs::read_to_string(dir.join("plugin.toml"))
            .ok()
            .and_then(|t| zenpie_host::Manifest::parse(&t).ok());
        let name = m.map_or_else(
            || "plugin".to_string(),
            |m| format!("{}-{}", m.id, m.version),
        );
        PathBuf::from(format!("{name}.{}", zenpie_host::package::EXTENSION))
    });
    if let Err(e) = std::fs::write(&out, &bytes) {
        return fail(format!("写入 {} 失败：{e}", out.display()));
    }
    println!("{sha}  {}", out.display());
    ExitCode::SUCCESS
}

/// stdio MCP 桥接：逐行读入 JSON-RPC 2.0 请求，转发至运行中网关的 `http://<inference>/mcp`。
pub(super) fn mcp_stdio(
    home: Option<&PathBuf>,
    profile: Option<String>,
    api_key: Option<String>,
) -> ExitCode {
    use std::io::{BufRead, Write};

    let status = match ipc(home, serde_json::json!({"cmd": "status"})) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let Some(inference_addr) = status
        .get("inference_addr")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return fail("运行中的本地服务未返回 AI 接口地址（inference_addr）");
    };
    let url = format!("http://{inference_addr}/mcp");

    let (token, ephemeral_id) = match api_key.filter(|k| !k.trim().is_empty()) {
        Some(k) => (k, None),
        None => {
            let label = format!("mcp-stdio:{}", profile.as_deref().unwrap_or("default"));
            match ipc(
                home,
                serde_json::json!({
                    "cmd": "api-key.add",
                    "label": label,
                    "agent": profile,
                }),
            ) {
                Ok(v) => {
                    let id = v
                        .get("id")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string);
                    let secret = v
                        .get("secret")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string);
                    match (id, secret) {
                        (Some(id), Some(secret)) => (secret, Some(id)),
                        _ => return fail("生成临时 AI 调用密钥失败：服务返回字段不完整"),
                    }
                }
                Err(e) => return fail(format!("无法生成 MCP 临时 AI 调用密钥：{e}")),
            }
        }
    };

    let rt = runtime();
    let client = match zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
        no_proxy: true,
        ..zenpie_core::net::NetConfig::default()
    }) {
        Ok(c) => c,
        Err(e) => {
            if let Some(id) = &ephemeral_id {
                let _ = ipc(home, serde_json::json!({"cmd": "api-key.remove", "id": id}));
            }
            return fail(format!("初始化 HTTP 客户端失败：{e}"));
        }
    };

    let browser_session = ephemeral_id.as_ref().map_or_else(
        || format!("stdio-{}", std::process::id()),
        |id| format!("stdio-{id}"),
    );

    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let mut code = ExitCode::SUCCESS;

    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(e) => {
                eprintln!("zenpie mcp: 读取 stdin 失败：{e}");
                code = ExitCode::FAILURE;
                break;
            }
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed: serde_json::Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err_line = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": serde_json::Value::Null,
                    "error": {"code": -32700, "message": format!("非法 JSON：{e}")},
                });
                let _ = writeln!(out, "{err_line}");
                let _ = out.flush();
                continue;
            }
        };
        let req_id = parsed.get("id").cloned();
        let resp = rt.block_on(async {
            client
                .post(&url)
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .header(zenpie_api::BROWSER_SESSION_HEADER, &browser_session)
                .body(trimmed.to_string())
                .send()
                .await
        });
        match resp {
            Ok(r) if r.status() == reqwest::StatusCode::ACCEPTED => {}
            Ok(r) => {
                let status = r.status();
                let bytes = rt.block_on(r.bytes()).unwrap_or_default();
                if bytes.is_empty() {
                    continue;
                }
                if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                    if let Ok(compact) = serde_json::to_string(&v) {
                        let _ = writeln!(out, "{compact}");
                        let _ = out.flush();
                    }
                } else if let Some(id) = req_id {
                    let msg = String::from_utf8_lossy(&bytes);
                    let err_line = serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": {"code": -32603, "message": format!("HTTP {status}: {msg}")},
                    });
                    let _ = writeln!(out, "{err_line}");
                    let _ = out.flush();
                }
            }
            Err(e) => {
                if let Some(id) = req_id {
                    let err_line = serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": {"code": -32603, "message": format!("连接本地服务 /mcp 接口失败：{e}")},
                    });
                    let _ = writeln!(out, "{err_line}");
                    let _ = out.flush();
                } else {
                    eprintln!("zenpie mcp: 转发通知失败：{e}");
                }
            }
        }
    }

    if let Some(id) = ephemeral_id {
        let _ = ipc(home, serde_json::json!({"cmd": "api-key.remove", "id": id}));
    }
    code
}
