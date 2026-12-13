# ZenPie 本地优先持久化与多层缓存架构规范

> 状态：已落地（单二进制目录与日志命名对齐 [ADR-0020](../adr/0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md)，插件隔离黄页/目录/同步缓存与薄宿主边界对齐 [ADR-0023](../adr/0023-Pluginize-gateway-routing-and-protocol-codecs-wi.md)、[ADR-0024](../adr/0024-Pluginize-gateway-catalog-telemetry-mcp-and-sync-planning.md)）。
> 配套文档：[01-architecture.md](01-architecture.md)、[02-layout.md](02-layout.md)、[04-cicd-ota.md](04-cicd-ota.md)、[06-multi-instance-federation.md](06-multi-instance-federation.md)、[11-cross-device-sync.md](11-cross-device-sync.md)、[ADR-0013](../adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)。

---

## 1. 五条持久化与缓存铁律

1. **本地优先、首帧零网络阻塞**：桌面端冷启动或切入「插件管理」「总览」「MCP 服务」「技能库」「AI 工具」时，首帧直接从本地磁盘与持久缓存渲染已装资产、偏好与上次快照；所有远端请求（`registry.json`、发现黄页、OTA 检查、远程服务器探活）一律在首帧后后台异步执行，严禁用网络拉取挡住本地已装列表。
2. **本地资产与远端目录彻底解耦**：本地已装插件与核心组件状态（`local_plugins`）和远端插件市场缓存目录（`remote_catalog`）在管理接口、内存状态槽与 SSE 事件上完全分离，互不阻塞。
3. **缓存先行 + SWR 后台去重刷新**：缓存处于 `fresh_ttl` 内零外网请求；过期或手动刷新时按订阅源执行 **Single-Flight 同源合并 + `ETag` / `If-None-Match` 条件请求**，网关与桌面端共享同一份插件索引缓存。
4. **纯 Rust 零 C 原子落盘**：不引入 `libsqlite3-sys`；所有 JSON/TOML/JSONL 文件统一通过 `zenpie-x::atomic_write`（同目录临时文件 + `sync_data` + `0600` 权限收紧 + 原子 `rename`，Windows 附短退避重试）写入，敏感密钥统一以 `enc:v1:` 加密。
5. **真源、运行态、缓存分目录与单进程单写者**：`config/` 与 `data/` 为用户持久真源；`state/` 存放可恢复运行态与已读基线；`cache/` 随时可一键清理重建而不丢失任何配置、密钥或已读状态；每个文件同一时刻仅由唯一归属进程写入。

---

## 2. `~/.zenpie/` 统一目录结构与单写者边界

macOS / Linux 默认位于 `~/.zenpie/`（`0700`），Windows 默认位于 `%USERPROFILE%\.zenpie\`（剥离 `\\?\`），支持 `ZENPIE_HOME=<dir>` 整体覆写（Docker 容器 `/data` 或开发隔离目录）。6 个子目录是 `config/`、`data/`、`state/`、`cache/`、`logs/`、`run/`，定义与权限收紧都在 [`crates/zenpie-x/src/dirs.rs`](../../crates/zenpie-x/src/dirs.rs)。目录里放什么文件由代码决定，这里只记已核对过的几条：

- **`config/`**：`desktop.json`、`network.toml`、`AGENTS.md`、`agent-sync-policies.json`、`update-prefs.json`、`plugin-sources.toml`、`sync.toml`、`profiles/{global.json, projects/<slug>.json}`。远程服务器清单不在这里，是 `data/gateway.json` 的 `peers` 字段（`zenpie-core/src/config.rs`），旧文档写的 config 下 peers 文件并不存在。
- **`data/`**：`master.key`、`instance.json`、`sync.key`、`sync-git.token`、`gateway.json`、`trust-ledger.toml`、`agent-trust-ledger.toml`、`agent-active.json`、`agent-settings.json`、`desktop-nodes.json`、`desktop-agent-keys.json`、`plugins/`、`skills/`、`update/` 等。
- **`state/`**：`loading-probe.json`、`discovery-seen.json`、`agent-sync-state.json`、`sync-state.json`、`keypool-health.json`。**`cache/`**：`scan-index.json`、`packages/`、`ota-latest.json`。
- **`logs/`**：`zenpie-gateway.YYYY-MM-DD.log`、`zenpie-gui.YYYY-MM-DD.log`、`zenpie-YYYY-MM-DD.jsonl`。**`run/`**：IPC 套接字、单实例锁、`sync.lock`。

### 单写者与分级损坏自愈边界

| 资产分类 | 唯一写者 | 损坏处理策略 |
| --- | --- | --- |
| **`data/` 安全真源**（`gateway.json`、`*trust-ledger.toml`、`skills-lock.json`） | `zenpie serve` 写网关账本与配置；`zenpie --gui`（`zenpie-agent`）写本机插件与技能账本 | **严格 Fail-Closed**：拒绝静默重置，明确报告路径与损坏原因，防止绕过权限确认或覆盖密钥 |
| **`config/` 与 `state/` 偏好及运行态**（`desktop.json`、`discovery-seen.json`、`keypool-health.json`、`sync-state.json`） | 桌面端写界面偏好与已读基线；后台服务写密钥健康度、同步基线与崩溃探针 | **留证回退**：原子重命名为 `<name>.corrupt.<unix_ts>` 后以安全默认值启动，绝不卡死界面 |
| **`cache/` 可丢弃缓存** | `zenpie serve` 主写共享 `cache/discovery/`（未启动时由 `zenpie-agent` 兜底），各自宿主写 `scan-index.json` | **静默重建**：直接删除损坏缓存条目并按需重新计算或回源，一键「清理缓存」仅清空 `cache/` |

---

## 3. 接口读写分离与性能预算

- **纯本地秒读 vs 显式后台同步**：
  - `GET /api/v1/plugins`、`GET /api/v1/plugins/catalog`、`GET /api/v1/plugins/updates` 为**纯本地只读接口**（`< 1 ms`，`0` 次外网请求）；桌面端收到 `plugin.*` SSE 事件时只调本地只读接口刷新画面，避免 SSE 回流风暴。
  - `POST /api/v1/plugins/sync` 触发过期订阅源的后台刷新（Single-Flight + `ETag`，`304` 时仅更新 `fetched_at`）。
  - `mcp-hub`、`skills-hub` 的发现黄页缓存、`tools-model-catalog` 的 `models.dev` 紧凑目录索引（6 小时 TTL + `ETag`）以及 `tools-git-sync` 的远端树/Blob 缓存，均保存在各自插件隔离存储 `data/plugins/<id>/data/` 中；宿主 [`crates/zenpie-gateway/src/gateway/provider_models/store.rs`](../../crates/zenpie-gateway/src/gateway/provider_models/store.rs) 仅保留供应商模型列表 SWR 缓存（`cache/provider-models.json`）。
- **核心性能与空间预算**：打开「插件管理」本地视图 p95 `< 16 ms`；桌面冷启动至首帧可见已装资产 p95 `< 150 ms`；`cache/` + `logs/` 默认可丢弃总预算 `<= 512 MiB`（超限自动 LRU 清理）。

---

## 4. 端到端验收锚点

由 [`tests/e2e/tests/persist_caching.rs`](../../tests/e2e/tests/persist_caching.rs) 完整覆盖：

- **`E2E-PERSIST-001..003`**：远端索引挂起时本地已装列表与缓存目录零阻塞秒回、30 分钟 Fresh TTL 零外网请求与并发 Single-Flight `If-None-Match` 合并、跨重启全量恢复偏好/同步快照/已读基线/密钥冷却态与 JSONL 日志。
- **`E2E-PERSIST-004..006`**：`scan-index.json` 快检不降级字节篡改拦截、`cache/packages/` 内容寻址免重下与坏包自愈、三类目录分级损坏处置与「清理缓存」零真源丢失。
