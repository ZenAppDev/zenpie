# ZenPie 多设备同步架构规范（插件化私有仓库方案）

> 状态：已落地（原系统 Git CLI 方案见 [ADR-0007](../adr/0007-Use-a-private-Git-repo-via-system-git-CLI-for-de.md)，现已将远端传输、目标规约与三方合并规划解耦至 `Slot::Tools` 纯 Rust Wasm 插件，见 [ADR-0024](../adr/0024-Pluginize-gateway-catalog-telemetry-mcp-and-sync-planning.md)）。
> 配套文档：[PRODUCT.md](../../PRODUCT.md)、[01-architecture.md](01-architecture.md)、[02-layout.md](02-layout.md)、[08-multi-instance-federation.md](08-multi-instance-federation.md)、[11-persistence-and-caching.md](11-persistence-and-caching.md)。
> 职责区分：**「多设备同步」**通过同步插件对接用户自己的私有 GitHub 仓库在个人多台电脑（macOS / Windows）之间同步配置、技能编排与可选端到端加密密钥；运行期连接或管理 Linux Docker 等其他机器上的服务见 [08-multi-instance-federation.md](08-multi-instance-federation.md)（**「远程服务器」**）。

---

## 1. 核心原则与安全红线

1. **零云端 SaaS、零 C 编译、零系统 Git / Windows MSYS2 依赖、仅限私有仓库**：远端仓库传输、目标短标识规约（`sync-normalize-target`）与三方合并规划（`sync-plan-merge`）由外部 `Slot::Tools` 纯 Rust Core Wasm 插件承担（官方插件 `tools-git-sync` 通过宿主 `http-send` 纯 Rust HTTPS 直连 `api.github.com` Git Data API），宿主内核不派生任何 `git.exe` / `ssh.exe` / `sh.exe` 子进程，彻底消除 Windows 缺失 `msys-*.dll` 报错与免装系统 Git。网关按能力动态发现声明 `remote-sync` 的活跃插件（零硬编码插件 ID），且仅向插件传递文件哈希与时间戳；`SyncLock`、`SyncKey`、`SecretsEnvelope`、`gateway/*` 快照导出及硬排除守门严格留在核心。因同步内容包含用户配置与可选密钥信封，插件在每次检查、拉取与推送时强制核验仓库 `private == true`，**严禁绑定公开仓库**。
2. **默认关闭、全量文件化密钥（零 OS 钥匙串）**：`sync.enabled` 与 `sync_secrets` 默认均为 `false`；本机密钥与上传令牌均以 `0600` 普通文件存于 `~/.zenpie/data/`（见 [ADR-0022](../adr/0022-Store-all-secrets-as-0600-files-under-zenpie-dat.md)）。GitHub 上传 Token（PAT）经桌面端/CLI 直接录入并保存在 `.zenpie/data/sync-git.token`（或读取 `ZENPIE_SYNC_GIT_TOKEN`），绝不入仓；仅当用户开启 `sync_secrets` 并配置独立 `SyncKey`（恢复口令 `zp-sync-v1-<base32>`，存于 `.zenpie/data/sync.key`，`0600`，与本机 `MasterKey` 物理隔离）时，才以 `enc:sync:v1:` 加密写入 `secrets/secrets.enc.json`。
3. **单写者快照边界**：同步协调器持有 `run/sync.lock`，经网关管理接口 `/api/v1/sync/export|import` 与进程内 `zenpie-agent` 交换规范化快照，不直接跨进程改写 `data/gateway.json`；无头 `zenpie sync` 仅同步 `gateway/`（与网关密钥项），原样保留仓库中的 `local/` 子树。
4. **周期自动同步与默认较新优先裁决**：默认开启每 `15` 分钟后台双向自动同步（`auto_fetch_interval_mins = 15`，`auto_sync = true`；`SyncKey` 未解锁时自动跳过密文变更并保留远端指纹；关闭 `auto_sync` 则仅执行只读远端检查）。三方冲突默认采用 `latest_wins`（按 `local_file_updated_at` 与远端 `manifest.json` 的 `file_updated_at` 自动保留较新一方，新设备首次接入空配置自动视作基线一致）；切为 `manual` 时暂停并逐文件等待 `keep_local` / `accept_remote` 裁决。
5. **沙箱隔离与零钩子风险**：同步插件运行于 `wasmi` 沙箱，仅声明 `http_allow_hosts = ["api.github.com"]` 与 `storage = true`（缓存不可变 Git Blob 与树索引以支持离线状态比对与增量推送），无本地文件写权限、无子进程权限，从根源消除 Git 钩子代码执行风险。

---

## 2. 同步仓库结构与硬排除资产

所有导出 JSON 按键名升序、2 空格缩进与统一 LF 换行序列化，消除跨平台 CRLF 伪差异（实现见 [`crates/zenpie-gateway/src/gateway/sync.rs`](../../crates/zenpie-gateway/src/gateway/sync.rs)）：

```text
<private-sync-repo>/
├── manifest.json                     # schema_version = 1, sync_key_fingerprint, last_device, updated_at, file_updated_at
├── gateway/                          # plugin-sources.toml, plugins-desired.json（含 agent_active）,
│                                     # router.json（含 zone_profiles）, policy.json（model_policy / web_search_mode）,
│                                     # providers.json（含 model_visibility，无密钥）, mcp.json, pipeline.json,
│                                     # protocol.json, 可选 peers-template.json
├── local/                            # profiles/{global.json, projects/<slug>.json}, skills-manifest.json,
│                                     # local/skills/<id>/**, agents-md/{AGENTS.md, *.md},
│                                     # agent-sync-policies.json, 可选 desktop-nodes.json, desktop-prefs.json
└── secrets/secrets.enc.json          # 仅 sync_secrets = true 时生成（enc:sync:v1: 逐条 AEAD 密文）
```

### 业务域与硬排除清单

- **`gateway/` 网关配置域**：覆盖订阅源、期望插件清单与本机工具激活清单（`data/agent-active.json`，导入时按 `data/agent-trust-ledger.toml` 过滤，未授权项进入 `pending_install_plugins`）、路由规则与安全域（`router`、`zone_profiles`）、模型上下文/思考策略与联网搜索策略（`gateway/policy.json`：`model_policy`、`web_search_mode`、`provider_web_search_modes`）、供应商与模型可见性（`providers.json`：`settings`、`keypools` 拓扑、`granted_hosts`、`model_visibility`）、`mcp.json`、`pipeline.json`、`protocol.json` 及可选 `peers-template.json`（`sync_peers_template` 开启时导出非敏感拓扑，不含明文 `api_key`）。
- **`local/` 桌面与编排域**：覆盖四维 Profile、受管技能清单与自建技能树（`local/skills-manifest.json` 保留 POSIX `/` 路径，`local/skills/<id>/**` 单文件 `<= 2 MiB`、总计 `<= 16 MiB`）、`AGENTS.md` 全局与模板规则（`sync_agents_md` 默认开；导入仅将受影响工具标为 `pending_sync_agents`）、Agent 同步策略（`config/agent-sync-policies.json`）、可选远程服务器清单 `local/desktop-nodes.json`（剥离明文 `admin_key`）及非窗口 `DesktopPrefs`（`local/desktop-prefs.json` 仅白名单同步主题、字体、缩放、托盘、`reduce_motion`、`hide_accounts`、`sidebar_collapsed`、`last_page`、`last_scope`、`preferred_scope`，硬排除窗口像素坐标）。
- **硬排除资产（严禁导出至 Git 仓库，由 [`crates/zenpie-x/src/sync/paths.rs`](../../crates/zenpie-x/src/sync/paths.rs) 守门）**：`config/network.toml`、`data/instance.json`、`data/master.key`、`data/sync.key`、`data/sync-git.token`、`data/desktop-nodes.json`（含明文 `admin_key` 的本地原文件）、`data/desktop-agent-keys.json`、`data/trust-ledger.toml` 与 `data/agent-trust-ledger.toml`、`data/plugins/` 二进制包、`data/update/`、`data/models/`、`data/agent-snapshots/`、`state/`、`cache/`、`logs/`、`run/`、窗口像素坐标，以及 `~/.claude` / `~/.codex` 等外部 AI 工具原生配置文件。

---

## 3. 端到端密钥协议、跨平台路径清洗与三方合并

- **`enc:sync:v1:` 未变零 Diff 加密**：`SyncKey` 经 `HKDF-SHA256` 派生加密子密钥与指纹（`HMAC-SHA256` 前 16 位十六进制）；每条凭据以 `AES-256-GCM` 加密并绑定逻辑路径作为 AAD（覆盖 `keypools/<plugin>/<pool>/key-<id>`，且在 `sync_peers_template = true` 时覆盖转发 `peers/<id>/api_key` 与 `desktop_nodes/<id>/admin_key`）。导入端先写拓扑文件（保留本机既有 `admin_key`），再把解密后的管理密钥合并回 `data/desktop-nodes.json`（`0600`），全程零系统钥匙串调用。推送前若明文未变，原样保留既有密文，Git 产生 **0 行 Diff**；缺/错 `SyncKey` 或 AAD 校验失败时严格 fail-closed，不清空本机密钥。
- **跨 OS 逻辑路径解耦**：所有同步路径在导出时清洗为 `$HOME/...`、`$ZENPIE_HOME/...` 或 `$REPO_ROOT/...`（配合 Git `repo_match` 绑定项目）并统一为 POSIX `/`；无法归约为逻辑前缀的裸绝对路径直接拦截并提示改为仅保留本机。
- **三方状态机**：基于 `state/sync-state.json` 的 `base_hashes`、`local_hashes` 与 `remote_hashes` 判定 `Clean`、`RemoteAhead`、`LocalAhead`、`Converged` 与 `Conflict`；当活跃 `remote-sync` 插件声明 `plan_merge = true` 时由插件计算三方合并计划（宿主侧仅透传哈希与时间戳并复核策略，插件未声明时走 [`crates/zenpie-x/src/sync/plan.rs`](../../crates/zenpie-x/src/sync/plan.rs) 兜底）。若另一台设备推送了不同文件改动，协调器自动无冲突合并后再提交推送；同文件冲突按 `conflict_policy` 执行 `latest_wins` 自动裁决或 `manual` 暂停等待逐文件选择。

---

## 4. CLI、管理接口与桌面端归位

- **CLI 子命令（`zenpie sync`）**：支持 `zenpie sync init <owner/repo> [--branch main] [--token <PAT>] [--enable-secrets]`、`test`、`status [--json]`、`fetch`、`pull [--apply]`、`push [-m <msg>]` 与 `resolve <path> --keep-local|--accept-remote`。
- **管理接口与设置页**：管理接口（`:3626`）提供 `/api/v1/sync/{status,config,test,export,import,fetch,pull,push,resolve}` 及 SSE `sync.status_changed`；桌面端全部操作收敛在 **`设置 -> 多设备同步`** 页（直接填写 GitHub 用户名 + 私有仓库名 + 上传 Token、一键测试连接、录入恢复口令、预览拉取/推送、逐文件冲突裁决与未装插件一键前往安装引导），不增加一级侧栏项。

---

## 5. 端到端验收锚点

由 [`tests/e2e/tests/daemon_sync.rs`](../../tests/e2e/tests/daemon_sync.rs) 完整覆盖（使用本地内存 Mock HTTP 远端仓 + 真实 `Slot::Tools` Wasm 同步插件夹具模拟双设备，100% 离线且零外部 `git` 依赖）：

- **`E2E-SYNC-001..003`**：双设备配置往返与硬排除资产断言（新设备插件进入待确认态）、`enc:sync:v1:` 密钥加解密/AAD 防置换/未变 0 字节差异、Windows 与 POSIX 逻辑路径互转及裸绝对路径拦截。
- **`E2E-SYNC-004..009`**：同文件并发修改 `Conflict` 暂停与逐项裁决（不同文件自动合并）、沙箱无外部钩子执行与外部 AI 工具原生配置文件零静默改写、全局 `AGENTS.md` 往返同步、`local/skills-manifest.json` 与受管技能树完整往返，以及全量恢复与 `LatestWins` 零变更幂等验证。
