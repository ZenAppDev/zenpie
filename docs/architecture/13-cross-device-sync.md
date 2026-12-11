# ZenPie 多设备同步架构规范（私有 Git 仓库方案）

> 状态：已落地（核心选型见 [ADR-0007](../adr/0007-Use-a-private-Git-repo-via-system-git-CLI-for-de.md)）。
> 配套文档：[PRODUCT.md](../../PRODUCT.md)、[01-architecture.md](01-architecture.md)、[02-layout.md](02-layout.md)、[08-multi-instance-federation.md](08-multi-instance-federation.md)、[11-persistence-and-caching.md](11-persistence-and-caching.md)。
> 职责区分：**「多设备同步」**通过用户自己的私有 Git 仓库在个人多台电脑（macOS / Windows）之间同步配置、技能编排与可选端到端加密密钥；运行期连接或管理 Linux Docker 等其他机器上的服务见 [08-multi-instance-federation.md](08-multi-instance-federation.md)（**「远程服务器」**）。

---

## 1. 核心原则与安全红线

1. **零云端 SaaS、零 C 编译**：直接通过 `zenpie-x` 受控子进程调用系统 `git` CLI 对接用户自有私有 Git 仓库（GitHub / GitLab / Gitea / Forgejo / 自建 SSH 或 HTTPS 仓库），不引入 `libgit2-sys`，原生复用系统 SSH Key、Git Credential Manager 与钥匙串。
2. **默认关闭、默认不传密钥**：`sync.enabled` 与 `sync_secrets` 默认均为 `false`；仅在用户主动开启并配置独立 256 位同步密钥 `SyncKey`（恢复口令 `zp-sync-v1-<base32>`，与各设备本机 `MasterKey` 物理隔离）时，才以 `enc:sync:v1:` 端到端加密写入 `secrets/secrets.enc.json`。
3. **单写者快照边界**：同步协调器持有 `run/sync.lock`，经网关管理接口 `/api/v1/sync/export|import` 与进程内 `zenpie-agent` 交换规范化快照，不直接跨进程改写 `data/gateway.json`；无头 `zenpie sync` 仅同步 `gateway/`（与网关密钥项），原样保留仓库中的 `local/` 子树。
4. **三方哈希冲突暂停、拒绝盲目一键全覆盖**：拉取与推送前逐文件比对 `Base / Local / Remote` 规范 SHA-256；两端并发修改同一文件时立即暂停并列出逐项差异，必须由用户逐文件选择保留本地或采纳远端。
5. **防 Git 钩子代码执行**：每次调用 `git` 强制注入 `-c core.hooksPath=<empty-hooks-dir> -c core.fsmonitor=false -c core.symlinks=false -c protocol.ext.allow=never` 及 `GIT_TERMINAL_PROMPT=0`；HTTPS 令牌存入系统钥匙串（[ADR-0005](../adr/0005-Keep-node-admin-keys-in-the-OS-keyring-with-a-06.md)）并仅经短生命周期 `GIT_ASKPASS` 回调提供。

---

## 2. 同步仓库结构与硬排除资产

所有导出 JSON 按键名升序、2 空格缩进与统一 LF 换行序列化，消除跨平台 CRLF 伪差异：

```text
<private-sync-repo>/
├── manifest.json                     # schema_version = 1, sync_key_fingerprint, last_device
├── gateway/                          # plugin-sources.toml, plugins-desired.json, router.json,
│                                     # providers.json（不含明文/密文密钥）, mcp.json, pipeline.json, 可选 peers-template.json
├── local/                            # profiles/{global.json, projects/<slug>.json}, skills-manifest.json,
│                                     # 可选本机自建 skills/<id>/, agents-md/AGENTS.md, desktop-prefs.json（不含窗口坐标）
└── secrets/secrets.enc.json          # 仅 sync_secrets = true 时生成（enc:sync:v1: 逐条 AEAD 密文）
```

### 硬排除清单（严禁导出至 Git 仓库）

由 [`crates/zenpie-x/src/`](../../crates/zenpie-x/src/) 同步路径守卫强制过滤：

- **本机网络与身份**：`config/network.toml`（每台电脑代理环境不同）、`data/instance.json`（`instance_id`）、`data/master.key`、所有远程服务器的管理密钥（`X-Zenpie-Admin-Key`）。
- **本机权限审批与大体积/单机资产**：`data/trust-ledger.toml` 与 `data/agent-trust-ledger.toml`（新设备同步到 `plugins-desired.json` 后仍须重新确认权限方可启用）、`data/plugins/` 二进制包、`data/update/`、`data/models/`（本机识别模型需每台设备单独确认下载）、`data/agent-snapshots/`、`state/`、`cache/`、`logs/`、`run/`、窗口像素坐标，以及 `~/.claude` / `~/.codex` 等外部 AI 工具原生配置文件（拉取更新后仅将工具标为待同步，仍须经用户预览确认 Diff 后写入）。

---

## 3. 端到端密钥协议、跨平台路径清洗与三方合并

- **`enc:sync:v1:` 未变零 Diff 加密**：由 `SyncKey` 经 `HKDF-SHA256` 分别派生加密子密钥与不可逆指纹（`HMAC-SHA256` 前 16 位十六进制，用于在解密前快速识别输错口令）；每条凭据以 `AES-256-GCM` 加密并绑定逻辑条目路径作为 AAD（防跨条目置换）。推送前若常量时间比对明文未变，原样保留既有密文使 Git 产生 **0 行 Diff**；明文变化时重新生成随机 96 位 `nonce`。缺少或输错 `SyncKey`、密文或 AAD 校验失败时严格 fail-closed，绝不清空本机已有密钥。
- **跨 OS 逻辑路径解耦**：所有同步路径在导出时清洗为 `$HOME/...`、`$ZENPIE_HOME/...` 或 `$REPO_ROOT/...`（配合 Git `repo_match` 绑定项目）并统一为 POSIX `/`；无法归约为逻辑前缀的裸绝对路径直接拦截并提示改为仅保留本机。
- **三方状态机**：基于 `state/sync-state.json` 的 `base_hashes` 判定 `Clean`、`RemoteAhead`、`LocalAhead`、`Converged` 与 `Conflict`；若另一台设备刚推送了不同文件的改动，协调器自动 `git fetch` 无冲突合并后再推送，命中同一文件冲突则暂停待用户裁决。

---

## 4. CLI、管理接口与桌面端归位

- **CLI 子命令（`zenpie sync`）**：支持 `zenpie sync init <remote-url> [--branch main] [--enable-secrets]`、`status [--json]`、`fetch`、`pull [--apply]`、`push [-m <msg>]` 与 `resolve <path> --keep-local|--accept-remote`。
- **管理接口与设置页**：管理接口（`:3626`）提供 `/api/v1/sync/{status,config,export,import,fetch,pull,push,resolve}` 及 SSE `sync.status_changed`；桌面端全部操作收敛在 **`设置 -> 多设备同步`** 页（绑定仓库、继承 `config/network.toml` 代理测活、录入恢复口令、预览拉取/推送与逐文件冲突裁决），不增加一级侧栏项。

---

## 5. 端到端验收锚点

由 [`tests/e2e/tests/daemon_sync.rs`](../../tests/e2e/tests/daemon_sync.rs) 完整覆盖（使用 `TempDir` 内本地 `git init --bare` 裸仓模拟双设备，100% 离线）：

- **`E2E-SYNC-001..003`**：双设备配置往返与硬排除资产断言（新设备插件进入待确认态）、`enc:sync:v1:` 密钥加解密/AAD 防置换/未变 0 行 Diff、Windows 与 POSIX 逻辑路径互转及裸绝对路径拦截。
- **`E2E-SYNC-004..007`**：同文件并发修改 `Conflict` 暂停与逐项裁决（不同文件自动合并）、恶意 Git 钩子零执行及外部 AI 工具原生配置文件未经 Diff 确认零静默改写、全局 `AGENTS.md` 往返同步，以及 `local/skills-manifest.json` 与受管 `local/skills/<id>/**`（含跨 OS 逻辑路径规约与大小/软链守卫）完整双设备往返同步。
