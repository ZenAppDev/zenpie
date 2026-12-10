# zenpie 跨设备配置与四维 Profile 安全同步规范（M4 · 私有 Git 仓库方案）

> 状态：v1（2026-12-09，已在 `v0.4.0` 落地，核心选型见 [ADR-0007](../adr/0007-Use-a-private-Git-repo-via-system-git-CLI-for-de.md)）。
> 配套文档：总体架构见 [01-architecture.md](01-architecture.md)，桌面端布局见 [02-layout.md](02-layout.md)，插件 ABI 与加载器见 [03-plugin-abi.md](03-plugin-abi.md)，端到端测试规范见 [06-e2e-testing.md](06-e2e-testing.md)，多实例对等联邦规范见 [08-multi-instance-federation.md](08-multi-instance-federation.md)，本地优先持久化与多层缓存见 [11-persistence-and-caching.md](11-persistence-and-caching.md)，中间件与观察者管线见 [12-middleware-and-observer.md](12-middleware-and-observer.md)。
> 适用范围：定义 ZenPie 跨多台设备（macOS / Windows / Linux 混合办公）同步核心配置、四维 Profile、MCP/Skills 分配矩阵、中间件管线与可选端到端加密凭据的**用户自有私有 Git 仓库同步协议**、单写者边界、跨 OS 路径解耦、三方哈希漂移冲突保护及 E2E 验收锚点。

---

## 1. 方案定位与核心原则

### 1.1 为什么选择“用户自有私有 Git 仓库”

对照 [PRODUCT.md](../../PRODUCT.md)（不做云端 SaaS、无强制账号登录、本地优先、个人自托管）与 [ADR-0012](../adr/0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md)（核心与宿主真·零 C 编译），跨设备同步采用**用户自有私有 Git 仓库**（GitHub / GitLab / Gitea / Forgejo / 自建 SSH 或 HTTPS 裸仓）：

- **零 SaaS、零供应商锁定**：数据完全留在用户自己的私有仓库里，自带完整版本历史、审计 diff 与随时回滚能力。
- **零 C 编译依赖**：通过 `zenpie-x` 受控子进程调用宿主机系统 `git` CLI，**严禁引入 `git2` / `libgit2-sys` 等 C 库**，同时原生复用用户既有的 SSH Key（`ssh-agent` / 硬件密钥）、Git Credential Manager、macOS Keychain 与企业代理配置。
- **与 M3 多实例对等联邦正交互补**：M3 对等联邦（[08-multi-instance-federation.md](08-multi-instance-federation.md)）解决“**运行期**跨机器调用不同网络域的模型与 MCP”；M4 私有 Git 同步解决“**换电脑 / 多台工作机**之间复用统一配置、四维 Profile、MCP/Skills 编排与加密凭据”。

### 1.2 六条不可违背的红线

1. **默认关闭、绝不越界**：`sync.enabled` 默认为 `false`；未由用户显式绑定私有仓库前，后台零 Git 调用、零网络请求。
2. **默认零密文上传（Opt-In E2EE）**：`sync_secrets` 默认为 `false`（仅同步非敏感配置、四维 Profile 与 `KeyPool` 结构拓扑）；仅在用户主动开启并配置独立 `SyncKey` 时，才将凭据经端到端 `AES-256-GCM`（`enc:sync:v1:`）加密后写入 `secrets/secrets.enc.json`。即使私有仓库被意外公开，凭据仍为不可解密密文。
3. **不打破单写者与本地安全边界**：严守 [11-persistence-and-caching.md §2.2](11-persistence-and-caching.md) 单写者矩阵；同步引擎绝不直接篡改 `gateway.json` 或 `agent-*.json`，也不同步本机 `trust-ledger.toml`、`instance_id`、`master.key` 或直接改写本机原生 Agent 配置文件。
4. **手动优先、零静默覆盖**：拉取远端变更前强制执行 **Base / Local / Remote 三方哈希比对**；发生并发修改冲突时立即暂停并展示逐项 Diff，由用户逐项选择保留本地或采纳远端，**严禁提供“盲目一键全部覆盖”**（对齐 [PRODUCT.md](../../PRODUCT.md)）。
5. **Git 子进程防钩子 RCE 加固**：每次调用 `git` 强制禁用仓库内钩子、文件系统监控与符号链接扩展，防止被污染的同步仓库在本地执行任意代码。
6. **首帧零阻塞**：后台定期 `git fetch` 仅作只读检查并在界面展示轻量徽标，绝不阻塞启动首帧或在使用中途静默改写当前配置。

---

## 2. 双宿主协作架构与单写者边界

为严格遵守 [11-persistence-and-caching.md §2.2](11-persistence-and-caching.md)「任何磁盘文件同一时刻只允许 1 个进程写入」，同步协调器采用**规范快照导入/导出（Canonical Export / Import）**模式，而非直接操作其他进程的数据文件：

```text
                       ┌───────────────────────────────────────────────┐
                       │     用户自有私有 Git 仓库（SSH / HTTPS）        │
                       │  manifest.json · gateway/ · local/ · secrets/ │
                       └───────────────────────▲───────────────────────┘
                                               │ 系统 git CLI（禁 hooks / 无交互 / 走配置代理）
                       ┌───────────────────────▼───────────────────────┐
                       │   Sync Coordinator（独占锁 run/sync.lock）     │
                       │   工作副本：~/.zenpie/data/sync-repo/          │
                       │   基线账本：~/.zenpie/state/sync-state.json    │
                       └───┬───────────────────────────────────────┬───┘
                           │ gateway/ 快照交换                     │ local/ 快照交换
                           │ (GET/POST /api/v1/sync/export|import) │ (进程内调用)
                           ▼                                       ▼
          ┌────────────────────────────────┐      ┌──────────────────────────────────┐
          │ zenpied（唯一 gateway.json 写者）│      │ desktop + zenpie-agent           │
          │ • 导出/导入路由、供应商、MCP、   │      │ • 导出/导入四维 Profile、Skills、 │
          │   管线、插件期望清单与密文剥离   │      │   AGENTS.md 模板与跨设备 UI 偏好  │
          │ • 新插件落地 PendingConfirmation│      │ • 标记受影响 Agent 为 PendingSync │
          └────────────────────────────────┘      └──────────────────────────────────┘
```

- **桌面完整模式**：桌面端同步协调器同时对接本机 `zenpied`（负责 `gateway/`）与内嵌 `zenpie-agent` / `desktop`（负责 `local/`），单次提交同时覆盖网关与本机四维 Profile。
- **远端无头 `zenpied` 模式**：无桌面端时，`zenpied sync` 仅同步 `gateway/`（与可选 `secrets/` 的网关项），**原样保留仓库中已有的 `local/` 子树不删除、不改写**，使云主机与笔记本安全共用同一个私有仓库。

---

## 3. 私有 Git 仓库目录布局与硬排除清单

### 3.1 细粒度规范目录布局

为最大化降低多设备并行修改时的合并冲突，同步仓库按业务域拆分为独立文件；所有 JSON 文件按**键名升序规范序列化、2 空格缩进、统一 LF 换行与尾换行**（消除 Windows CRLF 与 macOS/Linux LF 造成的伪 Diff）：

```text
<private-sync-repo>/
├── .gitignore                        # 忽略临时文件与 OS 杂项（.DS_Store / Thumbs.db）
├── manifest.json                     # schema_version = 1, format = "zenpie-sync", sync_key_fingerprint, last_device
├── gateway/
│   ├── plugin-sources.toml           # 官方与社区插件索引订阅源
│   ├── plugins-desired.json          # 期望安装的插件清单（id / version / source / pinned / active，不含二进制）
│   ├── router.json                   # 独占 router 设置、逻辑别名、回退与安全域防外泄开关
│   ├── providers.json                # 供应商配置与 KeyPool 结构拓扑（策略/权重/标签，不含明文/密文 Key）
│   ├── mcp.json                      # MCP 上游声明、WebSearch 搜索源与三维分配矩阵
│   ├── pipeline.json                 # M4 middleware.* 与 observer.* 有序管线与故障策略（12 规范）
│   └── peers-template.json           # 可选（默认关）：对等节点非敏感模板（名称/URL/zone/env/proxy）
├── local/
│   ├── profiles/
│   │   ├── global.json               # Global 四维 Profile
│   │   └── projects/<slug>.json      # Project Profile（采用逻辑路径与 repo_match，跨 OS 无关）
│   ├── skills-manifest.json          # skills-registries、skills-lock 来源引用与三维分配矩阵
│   ├── skills/<skill-id>/            # 可选：用户自建受管技能纯文本源码（SKILL.md / references / assets）
│   ├── agents-md/
│   │   ├── AGENTS.md                 # 全局受管指令规则正文（映射 ~/.zenpie/config/AGENTS.md，统一 LF）
│   │   └── <name>.md                 # 可选：额外受管 AGENTS.md 指令规则模板（映射 ~/.zenpie/config/agents-md/<name>.md）
│   └── desktop-prefs.json            # 可选：跨设备桌面偏好（theme / sidebar_collapsed 等，不含窗口坐标）
└── secrets/                          # 仅当 sync_secrets = true 时创建；否则完全不生成
    └── secrets.enc.json              # 端到端加密凭据信封（enc:sync:v1:，见 §4）
```

### 3.2 硬排除清单（绝对禁止进入 Git 仓库）

导出器在写盘前强制过滤以下资产，即使配置误指也必须拒绝导出：

| 排除资产 | 禁止同步原因 |
| --- | --- |
| `config/network.toml`（本机代理配置） | 每台机器所在网络环境、代理地址与代理认证各异，由 [`crates/zenpie-x/src/sync/paths.rs`](../../crates/zenpie-x/src/sync/paths.rs) `is_hard_excluded` 硬排除，绝不进入 Git 仓库 |
| `data/instance.json`（`instance_id`） | 每台机器的不可变联邦身份，同步会导致对等节点误判自环（[08-multi-instance-federation.md §3.2](08-multi-instance-federation.md)） |
| `data/trust-ledger.toml`、`data/agent-trust-ledger.toml` | 本机安全授权账本；新设备通过同步获知 `plugins-desired.json` 后，必须重新走 Stage 2 SHA-256 与权限清单人工确认（`PendingConfirmation`），绝不跳过审批自动执行代码 |
| `data/master.key` | 本机本地存储主密钥，各设备独立生成与轮换 |
| 任意节点的 `X-Zenpie-Admin-Key` | 仅存于各桌面端系统钥匙串（[ADR-0005](../adr/0005-Keep-node-admin-keys-in-the-OS-keyring-with-a-06.md)），严禁离开本机 |
| `data/plugins/<id>/` 产物、`.rollback/`、`data/update/` | 二进制与安装缓存体积大且含平台差异，按 `plugins-desired.json` 从来源仓重新拉取校验 |
| `data/agent-snapshots/` | 强绑定单机本地文件系统路径的回滚快照 |
| `data/models/` | 本机识别模型文件体积大，且每台设备都要由用户确认后才能下载（[local-detect-scope.md §6](../specs/local-detect-scope.md)） |
| `state/`、`cache/`、`logs/`、`run/` | 单机临时运行态、SWR 缓存、脱敏日志与 IPC 锁 |
| 各 Agent 原生配置文件（`~/.claude/*`、`~/.codex/*` 等） | 同步只更新 ZenPie 内部四维 Profile；写回目标机原生 Agent 文件仍必须走 `zenpie-agent` 的 `Plan-Only` Diff 审批落盘 |
| 窗口像素坐标 `{ x, y, width, height }` | 多屏分辨率因设备而异，不同步以避免窗口飞出屏幕 |

---

## 4. 端到端加密凭据协议（`enc:sync:v1:`）

### 4.1 独立 `SyncKey` 与本地 `MasterKey` 物理隔离

- **独立密钥**：跨设备同步使用独立的 256 位随机密钥 **`SyncKey`**（由 `getrandom` 生成 32 字节），编码为一次性恢复口令 `zp-sync-v1-<base32>` 供用户在其他设备录入，与各设备本机 `MasterKey` 完全解耦。
- **存储方式**：
  - 桌面端沿用 [ADR-0005](../adr/0005-Keep-node-admin-keys-in-the-OS-keyring-with-a-06.md)，优先存系统安全存储（服务名 `com.zenappdev.zenpie`，账户名 `sync-key:default`），写入失败可按策略降级至 `0600` 文件；
  - 无头 `zenpied` 优先读取环境变量 `ZENPIE_SYNC_KEY`，其次读取 `<data-dir>/sync.key`（`0600`）。
- **加解密零新依赖**：100% 复用工作区既有纯 Rust 密码学原语（`hkdf`、`sha2`、`hmac`、`aes-gcm`、`subtle`、`getrandom`）：
  - 加密子密钥：`enc_key = HKDF-SHA256(sync_key, salt = "zenpie-sync", info = "enc:sync:v1")`
  - 指纹子密钥：`fp_key = HKDF-SHA256(sync_key, salt = "zenpie-sync", info = "fp:sync:v1")`
  - 密钥指纹（写入 `manifest.json`）：`sync_key_fingerprint = hex(HMAC-SHA256(fp_key, "zenpie-sync-v1"))[0..16]`（不可逆，仅用于在解密前快速拦截“输错 SyncKey”）。

### 4.2 逐条加密信封与“未变零 Diff”策略

`secrets/secrets.enc.json` 按逻辑路径存储每条敏感凭据（例如 `keypools/provider-std/openai/key-1`、`peers/cloud-hk/api_key`）：

```json
{
  "schema_version": 1,
  "algorithm": "aes-256-gcm",
  "kdf": "hkdf-sha256",
  "entries": {
    "keypools/provider-std/openai/key-1": "enc:sync:v1:<base64(nonce[12] || ciphertext || tag[16])>"
  }
}
```

- **强字段绑定（AAD）**：每条密文的 AAD 固定为 `"enc:sync:v1|" + item_path`，防止攻击者把 A 条目的密文挪到 B 条目位置骗过解密。
- **避免无意义噪声 Diff**：导出推送时，先用 `SyncKey` 在内存中解密仓库内已有同路径密文，以常量时间比对（`subtle::ConstantTimeEq`）明文是否变化：
  - **未变化** → 原样保留仓库内已有的 `(nonce, ciphertext)`，Git 产生 **0 行 Diff**；
  - **已变化或新增** → 用 `getrandom` 生成全新随机 96 位 `nonce` 重新加密，保证永不复用 `(key, nonce)`。
- **导入重加密**：拉取解密后，由本机 `zenpied` 在内存中改用本机 `MasterKey` 重新封装为本地 `enc:v1:` 写入 `data/gateway.json`，全过程明文不落临时文件。
- **严格 Fail-Closed**：开启 `sync_secrets = true` 但本机缺少 `SyncKey`、指纹不匹配、密文损坏或 AAD 校验失败时，立即中止导入并返回结构化错误 `SyncError::DecryptFailed`，**绝不清空或覆盖本机已有凭据**。

---

## 5. 跨平台路径解耦规范（macOS · Windows · Linux）

为避免在 Windows 写的 `C:\Users\alice\work\demo` 同步到 macOS 失效（或暴露本机用户名），所有写入 `gateway/` 与 `local/` 的路径必须经过**导出清洗（Sanitizer）与导入展开（Resolver）**：

1. **统一逻辑前缀与 POSIX 分隔符**：
   - `$HOME/...`：当前用户主目录；
   - `$ZENPIE_HOME/...`：当前 `~/.zenpie/` 根目录；
   - `$REPO_ROOT/...`：项目级 Profile 所属代码仓根目录。
   - 仓库内一律使用正斜杠 `/`；Windows 导出前先经 `dunce` 剥离 `\\?\` 并转为 `/`。
2. **Project Profile 优先按代码仓身份绑定**：
   - `local/profiles/projects/<slug>.json` 使用规范化 Git remote 标识（如 `repo_match = "github.com/owner/repo"`）与可选相对路径（`$HOME/projects/demo`）匹配目标机项目，支持在目标机按本机目录覆写映射（本机映射保存在 `state/sync-state.json`，不回推污染其他设备）。
3. **未映射裸绝对路径 Fail-Closed 拦截**：
   - 导出清洗器检测到无法归约为逻辑前缀的 OS 绝对路径（如 `D:\secret\...`、`/Volumes/...`）时，拒绝直接写入同步仓库，提示用户将其改配为逻辑路径变量或标为“仅本机保留”。

---

## 6. 三方哈希漂移检测与冲突解决协议

### 6.1 本机基线账本（`~/.zenpie/state/sync-state.json`）

每次成功同步后，协调器原子更新 `state/sync-state.json`：

```json
{
  "schema_version": 1,
  "last_synced_commit": "a1b2c3d4...",
  "last_synced_at": "2026-12-08T12:00:00Z",
  "base_hashes": {
    "gateway/router.json": "<sha256>",
    "gateway/mcp.json": "<sha256>",
    "local/profiles/global.json": "<sha256>"
  },
  "pending_conflicts": []
}
```

### 6.2 三方状态机与冲突处理

执行同步前，协调器对每个受管相对路径计算三份规范内容哈希：`base`（上次同步快照）、`local`（当前本机实时导出）、`remote`（远端目标分支最新提交）：

| 判定条件 | 状态 | 协调器行为 |
| --- | --- | --- |
| `local == base && remote == base` | `Clean` | 无变更跳过 |
| `local == base && remote != base` | `RemoteAhead` | 安全快进：展示变更摘要/Diff，确认后调用对应宿主导入并更新 `base_hashes` |
| `local != base && remote == base` | `LocalAhead` | 本机领先：展示变更文件清单，确认后写工作副本、`git commit` 并 `git push` |
| `local == remote && local != base` | `Converged` | 两端改成了完全相同内容，直接推进 `base_hashes` 至最新提交 |
| `local != base && remote != base && local != remote` | **`Conflict`** | **立即暂停！** 绝不自动覆盖；记录至 `pending_conflicts`，在桌面端/CLI 逐文件展示 `Base / Local / Remote` 三方 Diff，用户须对每个冲突项显式选择 `保留本地 (keep-local)`、`采纳远端 (accept-remote)` 或编辑合并后方可继续提交/应用 |

- **远端非快进推送自动收敛**：`git push` 若因另一台设备刚刚推送而被拒绝（non-fast-forward），协调器自动执行 `git fetch` 并对新远端重跑上述三方判定——若两台设备改的是**不同文件**（例如 A 改了 `gateway/mcp.json`，B 改了 `local/skills-manifest.json`），自动无冲突合并后再提交推送；若命中同一文件冲突，立即暂停交由用户逐项裁决。
- **落地后的二次安全门禁**：
  - 导入 `gateway/plugins-desired.json` 发现本机未装插件 → 仅登记为“同步待安装”，安装与启用仍须走 Stage 2 原生权限弹窗确认；
  - 导入 `local/profiles/*` 或 `local/skills-manifest.json` 影响本机已纳管 Agent → 仅把对应 Agent 标记为 `PendingSync`，真正修改 `~/.claude` / `~/.codex` 等原生配置前仍须用户审核 `SyncPlan` Diff。

---

## 7. 系统 `git` 子进程安全调用约定（零 C 编译）

同步传输层由 `zenpie-x` 的受控子进程封装调用系统 `git` 二进制，遵守以下约束：

1. **安全参数强制注入**：每次调用统一附带：
   ```text
   git -c core.hooksPath=<zenpie-run-empty-hooks-dir> \
       -c core.fsmonitor=false \
       -c core.symlinks=false \
       -c protocol.ext.allow=never \
       -c advice.detachedHead=false ...
   ```
   同时强制环境变量 `GIT_TERMINAL_PROMPT=0` 与 `LC_ALL=C`（确保输出可解析且永不因等待密码卡死）。
2. **凭据零命令行暴露**：优先复用用户已配好的 SSH（`ssh-agent`）或系统 Git Credential Helper；若用户在 GUI 输入 HTTPS PAT，令牌存入本机系统钥匙串（[ADR-0005](../adr/0005-Keep-node-admin-keys-in-the-OS-keyring-with-a-06.md)），仅在执行 `git fetch/push` 期间经短生命周期 `GIT_ASKPASS` 受控回调提供，绝不拼进远程 URL、`.git/config`、命令行参数或日志。
3. **代理继承**：当 `config/sync.toml` 的 `proxy = "inherit"` 时，[`crates/zenpie-x/src/sync/git.rs`](../../crates/zenpie-x/src/sync/git.rs) 优先读取当前实例的 `~/.zenpie/config/network.toml`（回退默认实例与系统/环境变量代理，见 [`crates/zenpie-x/src/proxy.rs`](../../crates/zenpie-x/src/proxy.rs)），经 `apply_proxy_to_git_cmd` 向 `git` 子进程注入 `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY` / `NO_PROXY`；亦可显式设为 `direct` 或具体代理 URL。
4. **优雅降级**：启动期不强制依赖 `git`；仅当用户启用同步且本机缺少 `git` 可执行文件时，在设置页与 CLI 清晰提示“未检测到 `git` 命令，请安装后使用跨设备同步”。

---

## 8. 配置 Schema、CLI、管理 API 与桌面端交互

### 8.1 `~/.zenpie/config/sync.toml`

```toml
schema_version = 1
enabled = false
remote_url = "git@github.com:alice/zenpie-sync-private.git"
branch = "main"
device_name = "alice-macbook"
sync_secrets = false          # 默认关；开启需配置独立 SyncKey
sync_peers_template = false   # 默认关；避免私网拓扑模板意外同步
sync_desktop_prefs = true
sync_agents_md = true         # 默认开；同步 config/AGENTS.md 与 config/agents-md/*.md（不直接改写原生 Agent 文件）
auto_fetch_interval_mins = 15 # 仅后台只读 fetch 提示，绝不静默改写本地
proxy = "inherit"             # "inherit" | "direct" | "http://..." | "socks5h://..."
```

### 8.2 CLI 与管理面 API

- **CLI 子命令**（`zenpied sync`）：
  - `zenpied sync init <remote-url> [--branch main] [--enable-secrets]`：初始化并校验远端连通性与目录结构；
  - `zenpied sync status [--json]`：查看当前分支、最近同步提交、本地待推送与远端待拉取差异、冲突列表；
  - `zenpied sync fetch`：仅拉取远端元数据并计算三方 Diff，不修改本地配置；
  - `zenpied sync pull [--apply]`：预览并应用无冲突远端变更（有冲突时拒绝盲目覆写并列出冲突路径）；
  - `zenpied sync push [-m <msg>]`：规范导出并提交推送本地变更；
  - `zenpied sync resolve <path> --keep-local|--accept-remote`：逐项解决冲突。
- **管理面 API**（`zenpie-api`，`127.0.0.1:3626`）：
  - `GET /api/v1/sync/status`、`PUT /api/v1/sync/config`
  - `GET /api/v1/sync/export`、`POST /api/v1/sync/import`（内部规范快照边界，保持 `zenpied` 单写者）
  - `POST /api/v1/sync/fetch`、`POST /api/v1/sync/pull`、`POST /api/v1/sync/push`、`POST /api/v1/sync/resolve`
  - SSE `sync.status_changed`

### 8.3 桌面端交互归位（对齐 [02-layout.md](02-layout.md)）

- 不新增一级侧边栏导航项；完整配置与操作收敛在 **「设置 → 跨设备同步」** 分组（采用 `FormSettings` 模板）：
  - 绑定私有仓库 URL 与分支、测试连通性、勾选同步范围（网关配置 / 四维 Profile / Skills / `AGENTS.md` 全局指令规则 / 桌面偏好 / 对等节点模板 / 可选 E2EE 凭据）与一次性复制/录入 `SyncKey`；
  - 一键 `检查远端更新`、`预览并拉取`、`预览并推送`；
  - 命中冲突时弹出系统原生三方 Diff 审阅视图，按文件逐条点选 `保留本地` 或 `采纳远端`。

---

## 9. E2E 验收锚点（细化 M4 `E2E-ECO-002`）

全部纳入 [06-e2e-testing.md](06-e2e-testing.md) Layer B/C（`daemon` + `desktop`）Hermetic 验收体系——使用 `TempDir` 内 `git init --bare` 本地裸仓模拟私有远端，**100% 离线、零公网依赖、三平台对等**：

| 锚点 | 验收重点 |
| --- | --- |
| `E2E-SYNC-001` | **双设备端到端往返与安全排除**：设备 A（含路由、MCP 三维矩阵、中间件管线、Global Profile）推送至本地裸仓 → 设备 B 拉取导入并验证配置一致；断言裸仓内**绝不包含** `instance_id`、`trust-ledger.toml`、`master.key`、`Admin Key` 或插件二进制，且新同步的插件在设备 B 进入 `PendingConfirmation` 而非自动激活 |
| `E2E-SYNC-002` | **可选 E2EE 凭据（`enc:sync:v1:`）与未变零 Diff**：默认 `sync_secrets = false` 时仓库内无 `secrets/` 目录且无明文 Key；开启 `sync_secrets = true` 后，设备 A 推送的 `KeyPool` 密钥在设备 B 用正确 `SyncKey` 成功解密并转存为设备 B 本地 `MasterKey` 密文；错误 `SyncKey` 或篡改密文/置换条目路径（AAD 不匹配）严格 fail-closed 拒绝导入；连续两次未改密钥推送验证 `secrets.enc.json` 产生 **0 行 Git Diff** |
| `E2E-SYNC-003` | **跨 OS 路径解耦与防泄露**：在模拟 Windows 路径与模拟 POSIX 路径双设备间同步 Project Profile（`$HOME` / `repo_match`），断言仓库中全为逻辑 POSIX 路径，导入后各自还原为本机原生路径；导出含未映射原始绝对路径时被清洗器 fail-closed 拦截 |
| `E2E-SYNC-004` | **三方哈希漂移冲突暂停与逐项裁决**：设备 A、B 基于同一基线分别修改同一文件并推送，断言后同步方精确检出 `Conflict` 并暂停写入（本机文件零静默覆写）；调用 `resolve --keep-local` / `--accept-remote` 逐项解决后顺利收敛；同时修改不同文件时自动无冲突合并 |
| `E2E-SYNC-005` | **Git 钩子加固与原生 Agent `Plan-Only` 边界**：在裸仓注入恶意 `post-checkout` 钩子尝试落盘标记文件，断言受控 `git` 参数使其零执行；拉取更新 Profile 后本机模拟 `~/.claude` / `~/.codex` 原生文件保持未改动，仅将 Agent 标为 `PendingSync` 等待用户确认 `SyncPlan` Diff |
