# 多设备同步

## 这篇讲什么

多设备同步通过你自己的私有 GitHub 仓库，在你的几台电脑之间双向同步 ZenPie 的全部业务与本地工作区配置，并在开启凭据同步后以端到端加密形式一并同步供应商与远程服务器密钥。它和「远程服务器」不是一回事：后者是运行期连接另一台机器上的服务，见 [06-multi-instance-federation.md](06-multi-instance-federation.md)。这篇写给要开启同步、核对上传清单或排查同步冲突的人。

## 规则

**1. 只同步到用户自己的私有 GitHub 仓库。** 仓库是否为私有由同步插件核验：插件在每次读取和推送前都检查仓库的私有标记，公开仓库直接拒绝。宿主在连通性测试里也读取该标记。

**2. 传输与三方规划由 `Slot::Tools` 同步插件经宿主 HTTPS 完成。** 宿主按能力动态发现声明 `remote-sync` 的活跃插件（官方为 `tools-git-sync`），不硬编码插件 ID。插件通过宿主 `http-send` 调用 GitHub REST API，不派生系统 `git` 或 `ssh` 子进程，用户电脑无需安装 Git（见 [ADR-0025](../adr/0025-Sync-over-the-Slot-Tools-HTTPS-plugin-instead-of.md)）。

**3. 默认关闭。** 没配置远程仓库、没打开总开关时，同步定时任务不做事。凭据加密同步开关（`sync_secrets`）和远程服务器列表同步开关（`sync_peers_template`）默认也是关闭的；在界面点击「生成恢复口令」、填写已有恢复口令，或用 `zenpie sync init --enable-secrets` 初始化时自动开启凭据同步。

**4. 同步令牌与恢复口令只存在本机 `0600` 文件中。** GitHub 上传令牌存在 `data/sync-git.token`，同步恢复口令存在 `data/sync.key`，均为 `0600` 权限文件，永远不会进仓库（见 [ADR-0022](../adr/0022-Store-all-secrets-as-0600-files-under-zenpie-dat.md)）。两者都支持同名环境变量覆盖（`ZENPIE_SYNC_GIT_TOKEN` 与 `ZENPIE_SYNC_KEY` 优先于磁盘文件），见 [`crates/zenpie-x/src/sync/crypto.rs`](../../crates/zenpie-x/src/sync/crypto.rs) 的 `load_from_env_or_file`。

**5. 锁、同步密钥与凭据加解密留在宿主。** 同步过程持有 `run/sync.lock`，同一时刻只有一个进程写入。独立 256 位 `SyncKey`（恢复口令前缀 `zp-sync-v1-`，与各机本机 `MasterKey` 物理隔离）通过 `HKDF-SHA256`（`salt = "zenpie-sync"`，`info = "enc:sync:v1"`）派生加密密钥，使用随机 96 位 nonce、`AES-256-GCM` 和条目路径绑定 `AAD = "enc:sync:v1|" + item_path` 生成密文（前缀 `enc:sync:v1:`），统一封装在 `secrets/secrets.enc.json` 中，并在 `manifest.json` 写入不可逆 16 位指纹 `sync_key_fingerprint`。未变动的凭据采用幂等零 Diff 封装（`seal_entry_idempotent`）保留原密文；任一条目指纹、认证标签或 AAD 不匹配即整份 fail-closed 拒绝导入。合并规划阶段（`sync-plan-merge`）插件只拿到路径哈希和时间戳；传输阶段插件仅搬运已加密的 `secrets/secrets.enc.json` 密文，永远接触不到明文密钥或 `SyncKey`。

**6. 自动双向同步默认开启。** 到达检查周期（默认 15 分钟）时自动执行双向同步；若开启了 `sync_secrets` 但本机尚未解锁 `SyncKey`，后台自动同步会保留远端密文指纹并仅同步非敏感配置。关掉自动同步后，到点只做只读远端检查，不改本机文件。各项开关、周期与冲突策略的默认值见 [`crates/zenpie-x/src/sync/plan.rs`](../../crates/zenpie-x/src/sync/plan.rs) 的 `SyncConfig::default`。

## 哪些内容会同步

同步采用结构化规范导出，覆盖网关业务配置、桌面本地工作区配置与加密凭据信封（实现见 [`crates/zenpie-gateway/src/gateway/sync/snapshot.rs`](../../crates/zenpie-gateway/src/gateway/sync/snapshot.rs) 与 [`crates/zenpie-gateway/src/gateway/sync/local.rs`](../../crates/zenpie-gateway/src/gateway/sync/local.rs)）：

- **网关配置（`gateway/*`）**：
  - `gateway/plugin-sources.toml`：插件订阅源清单。
  - `gateway/plugins-desired.json`：期望启用的网关插件与本机 `agent_active` 清单（不含插件二进制和信任账本；新设备拉取后仍需经 Stage 2 权限确认）。
  - `gateway/router.json`：备用路线、模型别名、默认路线、路由插件设置与访问范围规则（`zone_profiles`）。
  - `gateway/policy.json`：全局与按工具上下文上限、默认思考强度以及联网搜索策略。
  - `gateway/providers.json`：供应商设置、密钥池拓扑（池策略、密钥 ID/备注/权重/优先级，不含明文密钥）、用户授权域名（`granted_hosts`）与模型可见性。
  - `gateway/mcp.json`：MCP 服务列表、搜索源与分配配置。
  - `gateway/pipeline.json` 与 `gateway/protocol.json`：中间件/观察者编排与协议转换配置（非空/非默认时导出）。
  - `gateway/peers-template.json`（开启 `sync_peers_template` 时）：远程服务器的地址、网络范围、环境备注、代理与启用状态（不含原始密钥）。
- **本地工作区配置（`local/*`；无头网关推送时原样保留远端已有 `local/` 子树）**：
  - `local/profiles/global.json` 与 `local/profiles/projects/*.json`：全局与项目级 Profile。
  - `local/agents-md/AGENTS.md` 与 `local/agents-md/*.md`（`sync_agents_md` 默认开启）：受管全局与模板指令规则。
  - `local/skills-manifest.json` 与 `local/skills/<id>/**`：`skills-lock.json`、`skills-hub` 分配配置以及全部用户自建本地技能文件（单文件上限 2 MiB，总上限 16 MiB，跳过符号链接、`.git` 与 `.zenpie-managed.json`）。
  - `local/agent-sync-policies.json`：各 AI 工具的同步策略。
  - `local/desktop-prefs.json`（`sync_desktop_prefs` 默认开启）：外观主题、强调色、字体、缩放、托盘与隐私等白名单偏好（不含窗口坐标与尺寸）。
  - `local/desktop-nodes.json`（开启 `sync_peers_template` 时）：桌面端远程服务器拓扑列表（已剥离明文 `admin_key`）。
- **加密凭据信封（`secrets/secrets.enc.json`，开启 `sync_secrets` 时）**：
  - 全部供应商密钥池密钥（`keypools/{plugin_id}/{pool_id}/key-{id}`）：导出时用本机 `MasterKey` 解密，再用 `SyncKey` 加密写入信封；目标电脑拉取解密后再用目标机的 `MasterKey`（`enc:v1:`）重新封装落盘。
  - 当同时开启 `sync_peers_template` 与 `sync_secrets` 时，远程服务器调用密钥（`peers/{id}/api_key`）与桌面端远程服务器管理密钥（`desktop_nodes/{id}/admin_key`）也经同一加密信封同步，导入端直接写回本机 `gateway.json` 与 `0600` 权限的 `data/desktop-nodes.json`。
- **同步清单（`manifest.json`）**：记录格式版本、可选 `sync_key_fingerprint`、最近推送设备名、推送时间以及各受管文件最近实质变更时间戳 `file_updated_at`。

## 哪些内容不会同步

以下本机专属密钥、原始未脱敏文件、二进制与运行态目录被硬排除，永远不会原样上传到仓库，完整守门规则见 [`crates/zenpie-x/src/sync/paths.rs`](../../crates/zenpie-x/src/sync/paths.rs) 的 `is_hard_excluded`：

- **本机身份与不可跨机共享的密钥/令牌**：`data/master.key`、`data/sync.key`、`data/sync-git.token`、`data/instance.json`、`data/desktop-agent-keys.json`（本机各 AI 工具自动签发的 `Desktop Sync` 调用密钥）、网关自身的 `admin_keys` / `api_keys`、`data/trust-ledger.toml`、`data/agent-trust-ledger.toml`，以及任何 `*.key` / `*.token` 文件。
- **原始整文件与本机网络配置**：原始 `data/gateway.json`、`data/desktop-nodes.json`（两者只走上节的结构化拆解与加密信封，不推原文件）和 `config/network.toml`（各台电脑代理环境独立）。
- **二进制、缓存、日志与运行态**：`data/plugins/`、`data/update/`、`data/agent-snapshots/`、`.rollback/`、`state/`、`cache/`、`logs/`、`run/`、`.git/` 以及 `.wasm` / `.dylib` / `.so` / `.dll` / `.exe`。
- **窗口几何与原生 AI 工具配置文件**：桌面窗口位置与宽高不进 `local/desktop-prefs.json`；`~/.claude`、`~/.codex` 等原生工具配置文件既不上传也不在拉取时直接改写，拉取更新后只把受影响的 AI 工具记入 `pending_sync_agents`，等你预览差异并确认后再落盘。

## 冲突怎么处理

**三方比较。** 每次比较需要三份哈希：上次同步的本机基线（`state/sync-state.json`）、本机当前内容哈希、远端当前内容哈希。远端文件树拉取后会缓存在同步插件的 `storage` 中，供离线只读状态检查（`cache_only`）复用，不污染宿主配置目录。三份哈希决定每个文件是无变化、仅远端领先、仅本机领先、两边收敛为同一内容，还是并发冲突。

**默认较新优先。** 按文件最近一次实质内容变化的时间戳比较，保留较新的一方；遇到并发推送非快进碰撞时，宿主自动重试拉取并在不同文件间无冲突合并。也可以改成逐个文件手动裁决：同步会暂停并展示脱敏摘要（`secrets/*` 绝不展示明文），由你逐项选择保留本机或采纳远端。

**合并规划严格委托同步插件。** 宿主不保留内置三方合并回退实现：[`crates/zenpie-gateway/src/gateway/sync/plugin_transport.rs`](../../crates/zenpie-gateway/src/gateway/sync/plugin_transport.rs) 的 `plan_merge` 把路径哈希与时间戳发给活跃同步插件的 `sync-plan-merge` 动作计算；未启用支持合并规划的同步插件时返回 `SyncError::PluginNotInstalled`。

**跨系统路径。** 导出时把路径字段归约为 `$HOME/...`、`$ZENPIE_HOME/...` 等逻辑前缀，导入时按目标系统还原成原生路径。无法映射的裸绝对路径直接 fail-closed 拦截。`$REPO_ROOT` 转换逻辑已在核心实现，目前仅有单元测试覆盖，尚未接入调用方。

**导出格式固定。** 导出的 JSON 按键名升序、两空格缩进、统一 LF 换行并带尾换行序列化，避免跨平台换行差异触发伪冲突。实现在 [`crates/zenpie-x/src/sync/paths.rs`](../../crates/zenpie-x/src/sync/paths.rs) 的 `canonical_json_bytes`。

## 命令与界面

- **命令行**：`zenpie sync` 的子命令是 `init`、`test`、`status`、`fetch`、`pull`、`push`、`resolve`。`init` 绑定远程仓库，可指定仓库标识、分支、令牌、`--enable-secrets`、`--sync-key` 与设备名；`pull` 不加 `--apply` 时只预览变更。参数定义见 [`crates/zenpie/src/cli.rs`](../../crates/zenpie/src/cli.rs) 的 `SyncCommand`。
- **管理接口**：`/api/v1/sync/*` 挂在管理鉴权下，路由与错误码映射见 [`crates/zenpie-gateway/src/gateway/sync/http.rs`](../../crates/zenpie-gateway/src/gateway/sync/http.rs)。
- **桌面端**：所有同步开关、仓库绑定、恢复口令、冲突裁决与离线导入/导出统一收口在「设置 → 备份与同步」（与独立的「设置 → 远程服务器」页面彻底分离，配置抽屉动态读取同步插件 `sync-backend-info` 下发的表单文案，插件详情页仅展示只读状态与跳转引导），实现见 [`crates/zenpie-desktop/src/ui/settings/sync.rs`](../../crates/zenpie-desktop/src/ui/settings/sync.rs)。
