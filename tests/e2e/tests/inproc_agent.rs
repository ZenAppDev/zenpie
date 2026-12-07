//! Layer A（`inproc`）：`zenpie-agent` 本机宿主加载真实 Wasm agent 插件，
//! `plan-sync` → 预览 → 确认落盘 → 一键回滚（06-e2e-testing.md §2.4 `E2E-AGENT-001`）。
//!
//! 全部在沙箱 `$HOME` 中运行，绝不触碰真实用户目录。

#![forbid(unsafe_code)]

use std::path::Path;

use serde_json::json;
use zenpie_agent::{HostError, LocalHost, LocalState};
use zenpie_e2e::{GuestVariant, PluginSpec, guest_wasm};
use zenpie_host::Slot;
use zenpie_host::wasm::FsLocalProbe;

const TOML: &str = "# 我的 Codex 配置\r\nmodel = \"o3\"  # 别动\r\n";
const AGENTS: &str = "# 手写规则\n\n- 保持简洁\n";

fn agent_spec(id: &str) -> PluginSpec {
    PluginSpec::new(id, Slot::Agent)
        .agent_paths(&["$HOME/.codex/**"])
        .entry_bytes(guest_wasm(GuestVariant::Local).to_vec())
}

fn install(data: &Path, spec: &PluginSpec) {
    spec.write_to_dir(&data.join("plugins").join(&spec.id));
}

fn state_of(host: &LocalHost, id: &str) -> LocalState {
    host.plugins()
        .into_iter()
        .find(|p| p.id == id)
        .unwrap_or_else(|| panic!("缺少插件 {id}"))
        .state
}

fn sha_of(host: &LocalHost, id: &str) -> String {
    host.plugins()
        .into_iter()
        .find(|p| p.id == id)
        .and_then(|p| p.sha256)
        .expect("sha256")
}

fn read(home: &Path, rel: &str) -> String {
    std::fs::read_to_string(home.join(rel)).expect(rel)
}

/// E2E-AGENT-001：信任守门 → `plan-sync` 预览只读 → 摘要确认落盘（保注释 / CRLF / 受管区块）→ 幂等 →
/// 字节级回滚；插件被篡改后重新待确认；插件不能冒用其他插件的受管区块身份。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_agent_001_plan_only_sync_apply_and_rollback() {
    let home = tempfile::tempdir().expect("home");
    let data = tempfile::tempdir().expect("data");
    let (h, d) = (home.path(), data.path());
    std::fs::create_dir_all(h.join(".codex")).expect("mkdir");
    std::fs::write(h.join(".codex/config.toml"), TOML).expect("toml");
    std::fs::write(h.join(".codex/AGENTS.md"), AGENTS).expect("md");
    install(d, &agent_spec("agent-codex"));
    // 同一份模块装成另一个 id：它的计划仍自称 agent-codex，必须被拒
    install(d, &agent_spec("agent-impostor"));

    let probe = FsLocalProbe::new(h).with_path_env(None);
    let host = LocalHost::open(d, probe).expect("open");
    host.refresh().await.expect("refresh");
    assert_eq!(state_of(&host, "agent-codex"), LocalState::Inactive);

    // 启用后首次安装待确认：此时不能调用插件
    host.set_enabled("agent-codex", true).await.expect("enable");
    assert!(matches!(
        state_of(&host, "agent-codex"),
        LocalState::PendingConfirmation { .. }
    ));
    let input = json!({"mcp_url": "http://127.0.0.1:3625/mcp", "rules": "Use ZenPie MCP."});
    assert!(matches!(
        host.plan_sync("agent-codex", "codex", input.clone()).await,
        Err(HostError::NotReady { .. })
    ));
    assert!(matches!(
        host.confirm("agent-codex", &"0".repeat(64)).await,
        Err(HostError::ConfirmMismatch)
    ));
    let sha = sha_of(&host, "agent-codex");
    host.confirm("agent-codex", &sha).await.expect("confirm");
    assert_eq!(state_of(&host, "agent-codex"), LocalState::Active);

    // 只读探测仍受白名单守门
    let detect = host
        .call_agent("agent-codex", "detect", json!({"agent-id": "codex"}))
        .await
        .expect("detect");
    assert_eq!(
        detect["files"]["$HOME/.ssh/id_rsa"],
        json!({"err": "capability-denied"})
    );

    // plan-sync：只生成预览，磁盘不变
    let preview = host
        .plan_sync("agent-codex", "codex", input.clone())
        .await
        .expect("plan-sync");
    assert_eq!(preview.changes.len(), 2, "{:#?}", preview.changes);
    assert_eq!(read(h, ".codex/config.toml"), TOML);
    assert_eq!(read(h, ".codex/AGENTS.md"), AGENTS);

    let snapshot = host.apply(&preview, &preview.digest).expect("apply");
    let toml = read(h, ".codex/config.toml");
    assert!(toml.starts_with(TOML), "保留注释与 CRLF：{toml:?}");
    assert!(
        toml.contains("url = \"http://127.0.0.1:3625/mcp\""),
        "{toml}"
    );
    let md = read(h, ".codex/AGENTS.md");
    assert!(md.starts_with(AGENTS), "区块外手写内容逐字保留：{md:?}");
    assert!(md.contains("owner=\"agent-codex\"") && md.contains("Use ZenPie MCP."));

    // 幂等：已是目标状态
    let again = host
        .plan_sync("agent-codex", "codex", input.clone())
        .await
        .expect("again");
    assert!(again.is_empty(), "{:#?}", again.changes);

    // 一键回滚：字节级还原
    host.rollback(&snapshot).expect("rollback");
    assert_eq!(read(h, ".codex/config.toml"), TOML);
    assert_eq!(read(h, ".codex/AGENTS.md"), AGENTS);

    // 冒用所有者：计划声明的 agent 与插件 id 不一致
    host.set_enabled("agent-impostor", true)
        .await
        .expect("enable");
    let sha = sha_of(&host, "agent-impostor");
    host.confirm("agent-impostor", &sha).await.expect("confirm");
    assert!(matches!(
        host.plan_sync("agent-impostor", "codex", input.clone())
            .await,
        Err(HostError::InvalidPlan(_))
    ));

    // 插件文件被篡改：联合摘要变化，重新待确认，不能再出计划
    let mut wasm = guest_wasm(GuestVariant::Local).to_vec();
    wasm.push(0);
    std::fs::write(d.join("plugins/agent-codex/plugin.wasm"), wasm).expect("tamper");
    host.refresh().await.expect("refresh");
    assert!(matches!(
        state_of(&host, "agent-codex"),
        LocalState::PendingConfirmation { .. }
    ));
    assert!(matches!(
        host.plan_sync("agent-codex", "codex", input).await,
        Err(HostError::NotReady { .. })
    ));
    assert_eq!(read(h, ".codex/config.toml"), TOML);
}
