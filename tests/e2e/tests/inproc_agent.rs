//! Layer A（`inproc`）：`zenpie-agent` 本机宿主加载真实 Wasm agent 插件，
//! `plan-sync` → 预览 → 确认落盘 → 一键回滚（用例 `E2E-AGENT-001`，测试规则见 docs/architecture/05-e2e-testing.md 的「写测试的规则」一节）。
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

// ---------------------------------------------------------------- 官方插件

fn tree(root: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    let mut out = std::collections::BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).expect("read_dir").flatten() {
            let p = e.path();
            let rel = p
                .strip_prefix(root)
                .expect("rel")
                .to_string_lossy()
                .replace('\\', "/");
            if p.is_dir() {
                out.insert(format!("{rel}/"), Vec::new());
                stack.push(p);
            } else {
                out.insert(rel, std::fs::read(&p).expect("read"));
            }
        }
    }
    out
}

const AGENTS_OFFICIAL: [(&str, &str); 6] = [
    ("agents/codex", "agent-codex"),
    ("agents/claude", "agent-claude"),
    ("agents/opencode", "agent-opencode"),
    ("agents/pi", "agent-pi"),
    ("agents/zed", "agent-zed"),
    ("agents/dsh", "agent-dsh"),
];

/// E2E-AGENT-001（官方插件）：`skills-hub` 与 6 家 `agent-*` 插件在沙箱 `$HOME` 中输出 `SyncPlan`，
/// 经宿主白名单复核后保格式落盘；重复同步幂等；逆序回滚后整棵 `$HOME` 字节级还原；解绑只移除受管内容。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_agent_001_official_agents_sync_and_restore_home() {
    let home = tempfile::tempdir().expect("home");
    let root = tempfile::tempdir().expect("root");
    let h = home.path();
    let data = root.path().join("data");
    for (rel, _) in AGENTS_OFFICIAL {
        zenpie_e2e::official::install_official(root.path(), rel);
    }
    zenpie_e2e::official::install_official(root.path(), "core/skills-hub");

    // 预置部分用户配置（带注释 / CRLF）；pi、opencode 留空，验证新建与回滚后目录清理
    let seeds = [
        (
            ".codex/config.toml",
            "# 我的 Codex\r\napproval_policy = \"on-request\"  # 别动\r\nmodel = \"o3\"\r\n",
        ),
        (".codex/AGENTS.md", "# 手写规则\n\n- 保持简洁\n"),
        (
            ".claude.json",
            "{\n  // 用户的 MCP\n  \"mcpServers\": {\"mine\": {\"command\": \"x\"}}\n}\n",
        ),
        (
            ".claude/settings.json",
            "{\n  \"theme\": \"dark\", // 主题\n}\n",
        ),
        (
            ".config/zed/settings.json",
            "{\n  // 字体\n  \"buffer_font_size\": 14,\n}\n",
        ),
        (".config/dsh/config.toml", "# dsh\nverbose = true\n"),
    ];
    for (rel, text) in seeds {
        let p = h.join(rel);
        std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        std::fs::write(&p, text).expect("seed");
    }
    let before = tree(h);

    let host = LocalHost::open(&data, FsLocalProbe::new(h).with_path_env(None)).expect("open");
    host.refresh().await.expect("refresh");
    let ids: Vec<&str> = AGENTS_OFFICIAL
        .iter()
        .map(|(_, id)| *id)
        .chain(["skills-hub"])
        .collect();
    for id in &ids {
        host.set_enabled(id, true).await.expect("enable");
        let sha = sha_of(&host, id);
        host.confirm(id, &sha).await.expect("confirm");
        assert_eq!(state_of(&host, id), LocalState::Active, "{id}");
    }

    // 能力中心：pdf 静态给全部 Agent，web 动态（不落盘）
    host.set_settings(
        "skills-hub",
        "default",
        json!({
            "skills": [
                {"id": "pdf", "name": "PDF", "summary": "读写 PDF",
                 "files": {"SKILL.md": "# pdf\n", "scripts/run.sh": "echo pdf\n"}},
                {"id": "web", "summary": "检索", "files": {"SKILL.md": "# web\n"}}
            ],
            "assignments": [{"id": "web", "load_mode": "dynamic"}]
        }),
    )
    .expect("settings");

    let mut snapshots = Vec::new();
    for (_, id) in AGENTS_OFFICIAL {
        let agent = id.trim_start_matches("agent-");
        let detect = host
            .call_agent(id, "detect", json!({"agent-id": agent}))
            .await
            .expect("detect");
        assert!(detect["binary"].is_null(), "{id}: 沙箱 PATH 为空");
        assert_eq!(
            detect["installed"],
            json!(false),
            "{id}: 空 PATH 下未检测到可执行文件时应判定为未安装"
        );
        let seeded = matches!(agent, "codex" | "claude" | "zed" | "dsh");
        let has_configs = detect["configs"]
            .as_array()
            .is_some_and(|arr| !arr.is_empty());
        assert_eq!(
            has_configs, seeded,
            "{id}: 空 PATH 下有预置配置文件的 Agent 仍应在 configs 列表中返回现有配置文件"
        );

        let index = host
            .call_skills("list-index", json!({"scope": {"agent": agent}}))
            .await
            .expect("list-index");
        let skills: Vec<serde_json::Value> = index["skills"]
            .as_array()
            .expect("skills")
            .iter()
            .filter(|s| s["load_mode"] == "static")
            .map(|s| json!({"name": s["id"], "files": s["files"]}))
            .collect();
        assert_eq!(skills.len(), 1, "只有静态技能落盘");
        let input = json!({
            "gateway": {"base_url": "http://127.0.0.1:3625", "api_key": "zpk_e2e", "models": ["sonnet"]},
            "rules": "Use ZenPie MCP.",
            "skills": skills,
        });
        let preview = host.plan_sync(id, agent, input.clone()).await.expect(id);
        assert!(!preview.is_empty(), "{id}");
        let written = preview.changes.iter().any(|c| {
            c.after
                .as_deref()
                .is_some_and(|t| t.contains("127.0.0.1:3625"))
        });
        assert!(written, "{id}: 网关地址写进配置 {:#?}", preview.changes);
        snapshots.push(host.apply(&preview, &preview.digest).expect(id));
        let again = host.plan_sync(id, agent, input).await.expect(id);
        assert!(again.is_empty(), "{id} 不幂等：{:#?}", again.changes);
    }

    // 区块外与键外的用户内容逐字保留（受管 model/model_provider 已写入 ZenPie 值）
    let codex_toml = read(h, ".codex/config.toml");
    assert!(
        codex_toml.starts_with("# 我的 Codex\r\napproval_policy = \"on-request\"  # 别动\r\n"),
        "{codex_toml}"
    );
    assert!(
        codex_toml.contains("model = \"sonnet\"")
            && codex_toml.contains("model_provider = \"zenpie\""),
        "{codex_toml}"
    );
    assert!(read(h, ".codex/AGENTS.md").starts_with("# 手写规则\n\n- 保持简洁\n"));
    let claude = read(h, ".claude.json");
    assert!(
        claude.contains("// 用户的 MCP") && claude.contains("\"mine\""),
        "{claude}"
    );
    assert!(read(h, ".config/zed/settings.json").contains("// 字体"));
    for skill in [
        ".codex/skills/pdf/SKILL.md",
        ".claude/skills/pdf/SKILL.md",
        ".config/opencode/skills/pdf/SKILL.md",
        ".pi/agent/skills/pdf/SKILL.md",
        ".config/zed/prompts/pdf/SKILL.md",
        ".config/dsh/skills/pdf/SKILL.md",
    ] {
        assert_eq!(read(h, skill), "# pdf\n", "{skill}");
    }
    assert!(!h.join(".codex/skills/web").exists(), "动态技能不落盘");

    // 逆序一键回滚：整棵 $HOME 字节级还原
    for id in snapshots.iter().rev() {
        host.rollback(id).expect("rollback");
    }
    assert_eq!(tree(h), before, "回滚后 $HOME 与同步前完全一致");

    // 解绑：只移除本插件的键、区块与技能副本
    let input = json!({
        "gateway": {"base_url": "http://127.0.0.1:3625"},
        "rules": "Use ZenPie MCP.",
        "skills": [{"name": "pdf", "files": {"SKILL.md": "# pdf\n"}}],
    });
    let p = host
        .plan_sync("agent-codex", "codex", input)
        .await
        .expect("sync");
    host.apply(&p, &p.digest).expect("apply");
    let p = host
        .plan_unsync("agent-codex", "codex", json!({"skills": ["pdf"]}))
        .await
        .expect("unsync");
    host.apply(&p, &p.digest).expect("unsync apply");
    assert_eq!(read(h, ".codex/AGENTS.md"), "# 手写规则\n\n- 保持简洁\n");
    assert!(!read(h, ".codex/config.toml").contains("zenpie"));
    assert!(!h.join(".codex/skills/pdf/SKILL.md").exists());
}
