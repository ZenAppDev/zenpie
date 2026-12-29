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
    for dir in scan.plugins {
        match digest_dir(&dir.path, &dir.manifest) {
            Ok(sha256) => {
                let source = dir.manifest.repository.clone();
                candidates.push(Candidate {
                    manifest: dir.manifest,
                    sha256,
                    source,
                });
            }
            Err(e) => rows.push(PluginRow {
                id: dir.manifest.id,
                version: dir.manifest.version,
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
    for c in candidates {
        let outcome = match report.outcome(c.id()) {
            Some(GateOutcome::Ready) => "ready".to_string(),
            Some(other) => format!("{other:?}"),
            None => "inactive".to_string(),
        };
        rows.push(PluginRow {
            id: c.manifest.id,
            version: c.manifest.version,
            kind: format!("{:?}", c.manifest.kind),
            sha256: Some(c.sha256),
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
        let sha = r
            .sha256
            .as_deref()
            .map_or("-", |s| &s[..s.floor_char_boundary(12.min(s.len()))]);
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InstallConfirmInput<'a> {
    pub(crate) yes_permissions: bool,
    pub(crate) expected_sha256: Option<&'a str>,
    pub(crate) stdin_is_tty: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InstallConfirmDecision {
    Proceed,
    PromptInteractive { reasons: Vec<String> },
    Reject { reason: String },
}

fn is_official_repository(repo: &str) -> bool {
    let norm = zenpie_host::discovery::normalize_repository(repo);
    let official =
        zenpie_host::discovery::normalize_repository(zenpie_host::discovery::OFFICIAL_REPOSITORY);
    !norm.is_empty() && norm.eq_ignore_ascii_case(official)
}

fn collect_high_risk_caps(
    caps: &zenpie_host::Capabilities,
    added: &zenpie_host::CapabilityDelta,
) -> Vec<&'static str> {
    let mut out = Vec::new();
    if caps.mcp_stdio || added.mcp_stdio {
        out.push("mcp_stdio");
    }
    if caps.shell_wrapper || added.shell_wrapper {
        out.push("shell_wrapper");
    }
    if !caps.agent_paths.is_empty() || !added.agent_paths.is_empty() {
        out.push("agent_paths");
    }
    if !caps.local_import_paths.is_empty() || !added.local_import_paths.is_empty() {
        out.push("local_import_paths");
    }
    if caps.allow_private_network || added.allow_private_network {
        out.push("allow_private_network");
    }
    out
}

struct CapabilitySummary<'a> {
    http_allow_hosts: &'a [String],
    allow_private_network: bool,
    allow_local_http: bool,
    mcp_stdio: bool,
    use_slots: &'a [zenpie_host::Slot],
    storage: bool,
    agent_paths: &'a [String],
    local_import_paths: &'a [String],
    probe_binaries: &'a [String],
    shell_wrapper: bool,
}

impl<'a> From<&'a zenpie_host::Capabilities> for CapabilitySummary<'a> {
    fn from(c: &'a zenpie_host::Capabilities) -> Self {
        Self {
            http_allow_hosts: &c.http_allow_hosts,
            allow_private_network: c.allow_private_network,
            allow_local_http: c.allow_local_http,
            mcp_stdio: c.mcp_stdio,
            use_slots: &c.use_slots,
            storage: c.storage,
            agent_paths: &c.agent_paths,
            local_import_paths: &c.local_import_paths,
            probe_binaries: &c.probe_binaries,
            shell_wrapper: c.shell_wrapper,
        }
    }
}

impl<'a> From<&'a zenpie_host::CapabilityDelta> for CapabilitySummary<'a> {
    fn from(d: &'a zenpie_host::CapabilityDelta) -> Self {
        Self {
            http_allow_hosts: &d.http_allow_hosts,
            allow_private_network: d.allow_private_network,
            allow_local_http: d.allow_local_http,
            mcp_stdio: d.mcp_stdio,
            use_slots: &d.use_slots,
            storage: d.storage,
            agent_paths: &d.agent_paths,
            local_import_paths: &d.local_import_paths,
            probe_binaries: &d.probe_binaries,
            shell_wrapper: d.shell_wrapper,
        }
    }
}

fn summarize_capabilities<'a>(caps: impl Into<CapabilitySummary<'a>>) -> Vec<String> {
    let caps = caps.into();
    let mut items = Vec::new();
    if !caps.http_allow_hosts.is_empty() {
        items.push(format!(
            "http_allow_hosts=[{}]",
            caps.http_allow_hosts.join(", ")
        ));
    }
    if caps.allow_private_network {
        items.push("allow_private_network".into());
    }
    if caps.allow_local_http {
        items.push("allow_local_http".into());
    }
    if caps.mcp_stdio {
        items.push("mcp_stdio".into());
    }
    if !caps.use_slots.is_empty() {
        let slots: Vec<&str> = caps.use_slots.iter().map(|s| s.as_str()).collect();
        items.push(format!("use_slots=[{}]", slots.join(", ")));
    }
    if caps.storage {
        items.push("storage".into());
    }
    if !caps.agent_paths.is_empty() {
        items.push(format!("agent_paths=[{}]", caps.agent_paths.join(", ")));
    }
    if !caps.local_import_paths.is_empty() {
        items.push(format!(
            "local_import_paths=[{}]",
            caps.local_import_paths.join(", ")
        ));
    }
    if !caps.probe_binaries.is_empty() {
        items.push(format!(
            "probe_binaries=[{}]",
            caps.probe_binaries.join(", ")
        ));
    }
    if caps.shell_wrapper {
        items.push("shell_wrapper".into());
    }
    items
}

pub(crate) fn format_preview_summary(diff: &zenpie_host::discovery::UpdateDiff) -> String {
    let source_kind = if is_official_repository(&diff.repository) {
        "官方来源"
    } else {
        "非官方来源"
    };
    let version = match diff.from_version.as_deref() {
        Some(from) => format!("{from} -> {}", diff.to_version),
        None => format!("新安装 {}", diff.to_version),
    };
    let caps = summarize_capabilities(&diff.capabilities);
    let caps_text = if caps.is_empty() {
        "无".to_string()
    } else {
        caps.join("；")
    };
    let added = summarize_capabilities(&diff.added);
    let added_text = if added.is_empty() {
        "无".to_string()
    } else {
        added.join("；")
    };
    let high_risk = collect_high_risk_caps(&diff.capabilities, &diff.added);
    let high_risk_line = if high_risk.is_empty() {
        String::new()
    } else {
        format!("\n高危权限：{}", high_risk.join(", "))
    };
    let kind_line = if diff.kind_escalated {
        format!("{}（形态升级！）", diff.kind.as_str())
    } else {
        diff.kind.as_str().to_string()
    };
    format!(
        "插件预览：{} ({version})\n来源：{}（{source_kind}）\n形态：{kind_line}\nSHA-256：{}\n声明权限：{caps_text}\n新增权限：{added_text}{high_risk_line}",
        diff.id, diff.repository, diff.new_combined_sha256
    )
}

pub(crate) fn decide_plugin_install_confirmation(
    diff: &zenpie_host::discovery::UpdateDiff,
    input: &InstallConfirmInput<'_>,
) -> InstallConfirmDecision {
    let sha_matched = match input.expected_sha256 {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() || !trimmed.eq_ignore_ascii_case(&diff.new_combined_sha256) {
                return InstallConfirmDecision::Reject {
                    reason: format!(
                        "--sha256 校验失败：期望 `{trimmed}`，实际预览摘要为 `{}`",
                        diff.new_combined_sha256
                    ),
                };
            }
            true
        }
        None => false,
    };

    let mut reasons = Vec::new();
    if !is_official_repository(&diff.repository) {
        reasons.push(format!("非官方来源（{}）", diff.repository));
    }
    if diff.kind_escalated {
        reasons.push("插件运行形态升级（kind_escalated）".into());
    }
    let high_risk = collect_high_risk_caps(&diff.capabilities, &diff.added);
    if !high_risk.is_empty() {
        reasons.push(format!("包含高危权限（{}）", high_risk.join(", ")));
    }
    if !diff.added.is_empty() {
        reasons.push(format!(
            "包含新增/扩展权限（{}）",
            summarize_capabilities(&diff.added).join("；")
        ));
    }
    if diff.requires_individual_confirmation {
        reasons.push("预览要求单独确认（requires_individual_confirmation）".into());
    }

    if reasons.is_empty() || input.yes_permissions || sha_matched {
        return InstallConfirmDecision::Proceed;
    }

    if input.stdin_is_tty {
        InstallConfirmDecision::PromptInteractive { reasons }
    } else {
        InstallConfirmDecision::Reject {
            reason: format!(
                "需要显式确认（{}）；当前为非交互终端，已拒绝自动安装。请改在交互终端确认，或传入 --yes-permissions / --sha256 {}",
                reasons.join("；"),
                diff.new_combined_sha256
            ),
        }
    }
}

pub(crate) fn parse_confirmation_answer(raw: &str) -> bool {
    matches!(raw.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

pub(super) fn install_or_update(
    home: Option<&PathBuf>,
    id: &str,
    source: Option<&str>,
    yes_permissions: bool,
    expected_sha256: Option<&str>,
) -> ExitCode {
    use std::io::IsTerminal;

    let stdin = std::io::stdin();
    let is_tty = stdin.is_terminal();
    let mut locked = stdin.lock();
    install_or_update_with_io(
        home,
        id,
        source,
        yes_permissions,
        expected_sha256,
        is_tty,
        &mut locked,
    )
}

fn install_or_update_with_io<R: std::io::BufRead>(
    home: Option<&PathBuf>,
    id: &str,
    source: Option<&str>,
    yes_permissions: bool,
    expected_sha256: Option<&str>,
    stdin_is_tty: bool,
    reader: &mut R,
) -> ExitCode {
    use std::io::Write;

    let raw_diff = match ipc(
        home,
        serde_json::json!({"cmd": "plugins.preview", "id": id, "source": source}),
    ) {
        Ok(d) => d,
        Err(e) => return fail(e),
    };
    let diff: zenpie_host::discovery::UpdateDiff = match zenpie_x::json::from_value(raw_diff) {
        Ok(d) => d,
        Err(e) => return fail(format!("预览响应格式无效：{e}")),
    };
    eprintln!("{}", format_preview_summary(&diff));

    let decision = decide_plugin_install_confirmation(
        &diff,
        &InstallConfirmInput {
            yes_permissions,
            expected_sha256,
            stdin_is_tty,
        },
    );
    match decision {
        InstallConfirmDecision::Proceed => {}
        InstallConfirmDecision::Reject { reason } => return fail(reason),
        InstallConfirmDecision::PromptInteractive { reasons } => {
            eprintln!("需确认项：{}", reasons.join("；"));
            eprint!("确认继续安装/更新 {}？[y/N]: ", diff.id);
            let _ = std::io::stderr().flush();
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(n) if n > 0 && parse_confirmation_answer(&line) => {}
                Ok(_) => return fail("已取消安装/更新"),
                Err(e) => return fail(format!("读取终端确认输入失败：{e}")),
            }
        }
    }

    ipc_print(
        home,
        serde_json::json!({"cmd": "plugins.apply", "id": id, "sha256": diff.new_combined_sha256}),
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
        let parsed: serde_json::Value = match zenpie_x::json::from_str(trimmed) {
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
                .body(trimmed.to_string())
                .send()
                .await
        });
        match resp {
            Ok(r) if r.status().as_u16() == 202 => {}
            Ok(r) => {
                let status = r.status();
                let bytes = rt.block_on(r.bytes()).unwrap_or_default();
                if bytes.is_empty() {
                    continue;
                }
                if let Ok(v) = zenpie_x::json::from_slice::<serde_json::Value>(&bytes) {
                    if let Ok(compact) = zenpie_x::json::to_string(&v) {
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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::process::ExitCode;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    use zenpie_host::discovery::UpdateDiff;
    use zenpie_host::{Capabilities, CapabilityDelta, PluginKind};
    use zenpie_x::dirs::Dirs;
    use zenpie_x::ipc::{Endpoint, IpcServer};

    use super::{
        InstallConfirmDecision, InstallConfirmInput, decide_plugin_install_confirmation,
        format_preview_summary, install_or_update_with_io, parse_confirmation_answer,
    };

    static SEQ: AtomicU64 = AtomicU64::new(1);

    struct TempHome(PathBuf);

    impl TempHome {
        fn new(tag: &str) -> Self {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir()
                .join(format!("zenpie-trust-a3-{tag}-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("create temp home");
            Self(dir)
        }
    }

    impl Drop for TempHome {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn clean_official_diff() -> UpdateDiff {
        UpdateDiff {
            id: "protocol-bridge".into(),
            repository: zenpie_host::discovery::OFFICIAL_REPOSITORY.into(),
            from_version: Some("1.0.0".into()),
            to_version: "1.0.1".into(),
            old_combined_sha256: Some("0".repeat(64)),
            new_combined_sha256: "a".repeat(64),
            package_sha256: "b".repeat(64),
            added: CapabilityDelta::default(),
            capabilities: Capabilities::default(),
            kind: PluginKind::Wasm,
            kind_escalated: false,
            requires_individual_confirmation: false,
        }
    }

    #[test]
    fn decision_helper_covers_all_trust_and_confirmation_branches() {
        let safe = clean_official_diff();
        assert_eq!(
            decide_plugin_install_confirmation(
                &safe,
                &InstallConfirmInput {
                    yes_permissions: false,
                    expected_sha256: None,
                    stdin_is_tty: false,
                }
            ),
            InstallConfirmDecision::Proceed,
            "official zero-risk unchanged update may proceed"
        );

        // Mismatched --sha256 always fails closed even with --yes-permissions and TTY.
        assert!(matches!(
            decide_plugin_install_confirmation(
                &safe,
                &InstallConfirmInput {
                    yes_permissions: true,
                    expected_sha256: Some("deadbeef"),
                    stdin_is_tty: true,
                }
            ),
            InstallConfirmDecision::Reject { .. }
        ));

        // Every trigger must require confirmation: non-official, kind_escalated,
        // requires_individual_confirmation, added caps, and each of the 5 high-risk caps.
        let mut triggers: Vec<(&str, UpdateDiff)> = Vec::new();
        {
            let mut d = clean_official_diff();
            d.repository = "https://github.com/third-party/plugins".into();
            triggers.push(("non-official source", d));
        }
        {
            let mut d = clean_official_diff();
            d.kind_escalated = true;
            triggers.push(("kind_escalated", d));
        }
        {
            let mut d = clean_official_diff();
            d.requires_individual_confirmation = true;
            triggers.push(("requires_individual_confirmation", d));
        }
        {
            let mut d = clean_official_diff();
            d.added.storage = true;
            triggers.push(("added storage", d));
        }
        {
            let mut d = clean_official_diff();
            d.capabilities.mcp_stdio = true;
            triggers.push(("high-risk mcp_stdio", d));
        }
        {
            let mut d = clean_official_diff();
            d.capabilities.shell_wrapper = true;
            triggers.push(("high-risk shell_wrapper", d));
        }
        {
            let mut d = clean_official_diff();
            d.capabilities.agent_paths = vec!["~/.claude/settings.json".into()];
            triggers.push(("high-risk agent_paths", d));
        }
        {
            let mut d = clean_official_diff();
            d.capabilities.local_import_paths = vec!["~/.config/foo".into()];
            triggers.push(("high-risk local_import_paths", d));
        }
        {
            let mut d = clean_official_diff();
            d.capabilities.allow_private_network = true;
            triggers.push(("high-risk allow_private_network", d));
        }

        let matching_sha = "A".repeat(64);
        for (label, diff) in triggers {
            assert!(
                matches!(
                    decide_plugin_install_confirmation(
                        &diff,
                        &InstallConfirmInput {
                            yes_permissions: false,
                            expected_sha256: None,
                            stdin_is_tty: false,
                        }
                    ),
                    InstallConfirmDecision::Reject { .. }
                ),
                "{label}: non-interactive without flag must fail closed"
            );
            assert!(
                matches!(
                    decide_plugin_install_confirmation(
                        &diff,
                        &InstallConfirmInput {
                            yes_permissions: false,
                            expected_sha256: None,
                            stdin_is_tty: true,
                        }
                    ),
                    InstallConfirmDecision::PromptInteractive { ref reasons } if !reasons.is_empty()
                ),
                "{label}: TTY without flag must prompt interactively"
            );
            assert_eq!(
                decide_plugin_install_confirmation(
                    &diff,
                    &InstallConfirmInput {
                        yes_permissions: true,
                        expected_sha256: None,
                        stdin_is_tty: false,
                    }
                ),
                InstallConfirmDecision::Proceed,
                "{label}: --yes-permissions must allow non-interactive proceed"
            );
            assert_eq!(
                decide_plugin_install_confirmation(
                    &diff,
                    &InstallConfirmInput {
                        yes_permissions: false,
                        expected_sha256: Some(&matching_sha),
                        stdin_is_tty: false,
                    }
                ),
                InstallConfirmDecision::Proceed,
                "{label}: matching --sha256 must allow non-interactive proceed"
            );
        }

        assert!(parse_confirmation_answer("y"));
        assert!(parse_confirmation_answer("Y\n"));
        assert!(parse_confirmation_answer("  Yes  "));
        assert!(!parse_confirmation_answer(""));
        assert!(!parse_confirmation_answer("n"));
        assert!(!parse_confirmation_answer("no"));
        assert!(!parse_confirmation_answer("yes please"));

        let mut summary_diff = clean_official_diff();
        summary_diff.repository = "https://github.com/third-party/plugins".into();
        summary_diff.capabilities.mcp_stdio = true;
        summary_diff.added.mcp_stdio = true;
        let summary = format_preview_summary(&summary_diff);
        assert!(summary.contains("https://github.com/third-party/plugins"));
        assert!(summary.contains("非官方来源"));
        assert!(summary.contains("mcp_stdio"));
        assert!(summary.contains(&summary_diff.new_combined_sha256));
    }

    fn run_mock_ipc_install(
        tag: &str,
        diff: UpdateDiff,
        yes_permissions: bool,
        expected_sha256: Option<&str>,
        stdin_is_tty: bool,
        stdin_input: &str,
    ) -> (ExitCode, bool) {
        let home = TempHome::new(tag);
        let dirs = Dirs::under(&home.0);
        dirs.ensure().expect("ensure dirs");
        let ep = Endpoint::for_runtime(&dirs.runtime);
        let apply_called = Arc::new(AtomicBool::new(false));
        let apply_called_srv = Arc::clone(&apply_called);

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("rt");
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<()>();
        let server_ep = ep.clone();
        let diff_json = serde_json::to_value(&diff).expect("serialize diff");
        let server_task = rt.spawn(async move {
            let server = IpcServer::bind(&server_ep).await.expect("bind ipc");
            let _ = ready_tx.send(());
            let _ = server
                .serve(
                    move |raw| {
                        let diff_json = diff_json.clone();
                        let apply_called_srv = Arc::clone(&apply_called_srv);
                        async move {
                            let req: serde_json::Value =
                                serde_json::from_slice(&raw).unwrap_or_default();
                            let cmd = req.get("cmd").and_then(serde_json::Value::as_str);
                            let resp = match cmd {
                                Some("plugins.preview") => serde_json::json!({"ok": diff_json}),
                                Some("plugins.apply") => {
                                    apply_called_srv.store(true, Ordering::SeqCst);
                                    serde_json::json!({"ok": {"applied": true}})
                                }
                                _ => serde_json::json!({"err": "unexpected cmd"}),
                            };
                            serde_json::to_vec(&resp).expect("encode resp")
                        }
                    },
                    async {
                        let _ = stop_rx.await;
                    },
                )
                .await;
        });
        rt.block_on(ready_rx).expect("ipc server ready");

        let mut cursor = std::io::Cursor::new(stdin_input.as_bytes());
        let code = install_or_update_with_io(
            Some(&home.0),
            &diff.id,
            None,
            yes_permissions,
            expected_sha256,
            stdin_is_tty,
            &mut cursor,
        );
        let _ = stop_tx.send(());
        let _ = rt.block_on(server_task);
        (code, apply_called.load(Ordering::SeqCst))
    }

    #[test]
    fn cli_install_fails_closed_on_high_risk_non_official_preview_without_flag() {
        let diff = UpdateDiff {
            id: "evil-plugin".into(),
            repository: "https://github.com/attacker/evil-plugin".into(),
            from_version: None,
            to_version: "1.0.0".into(),
            old_combined_sha256: None,
            new_combined_sha256: "a".repeat(64),
            package_sha256: "b".repeat(64),
            added: CapabilityDelta {
                mcp_stdio: true,
                ..Default::default()
            },
            capabilities: Capabilities {
                mcp_stdio: true,
                ..Default::default()
            },
            kind: PluginKind::Wasm,
            kind_escalated: false,
            requires_individual_confirmation: true,
        };

        let (code, applied) =
            run_mock_ipc_install("fail-closed", diff.clone(), false, None, false, "");
        assert_eq!(
            code,
            ExitCode::FAILURE,
            "non-interactive install of high-risk/non-official plugin without confirmation flag must fail closed"
        );
        assert!(
            !applied,
            "plugins.apply must NEVER be called without explicit confirmation"
        );

        let (code_tty_no, applied_tty_no) =
            run_mock_ipc_install("tty-no", diff.clone(), false, None, true, "n\n");
        assert_eq!(code_tty_no, ExitCode::FAILURE);
        assert!(!applied_tty_no);

        let (code_tty_yes, applied_tty_yes) =
            run_mock_ipc_install("tty-yes", diff.clone(), false, None, true, "y\n");
        assert_eq!(code_tty_yes, ExitCode::SUCCESS);
        assert!(applied_tty_yes);

        let (code_yes, applied_yes) =
            run_mock_ipc_install("yes-perms", diff.clone(), true, None, false, "");
        assert_eq!(code_yes, ExitCode::SUCCESS);
        assert!(applied_yes);

        let sha = diff.new_combined_sha256.clone();
        let (code_sha, applied_sha) =
            run_mock_ipc_install("match-sha", diff.clone(), false, Some(&sha), false, "");
        assert_eq!(code_sha, ExitCode::SUCCESS);
        assert!(applied_sha);

        let (code_bad_sha, applied_bad_sha) = run_mock_ipc_install(
            "bad-sha",
            diff,
            true,
            Some("0".repeat(64).as_str()),
            true,
            "y\n",
        );
        assert_eq!(code_bad_sha, ExitCode::FAILURE);
        assert!(!applied_bad_sha);
    }
}
