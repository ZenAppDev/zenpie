# ZenPie 本地优先持久化与多层缓存架构规范

> 状态：已落地（单二进制目录与日志命名对齐 [ADR-0020](../adr/0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md)，插件隔离黄页/目录/同步缓存与薄宿主边界对齐 [ADR-0023](../adr/0023-Pluginize-gateway-routing-and-protocol-codecs-wi.md)、[ADR-0024](../adr/0024-Pluginize-gateway-catalog-telemetry-mcp-and-sync-planning.md)）。
> 配套文档：[01-architecture.md](01-architecture.md)、[02-layout.md](02-layout.md)、[04-cicd-ota.md](04-cicd-ota.md)、[08-multi-instance-federation.md](08-multi-instance-federation.md)、[13-cross-device-sync.md](13-cross-device-sync.md)、[ADR-0013](../adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)。

---

## 1. 五条持久化与缓存铁律

1. **本地优先、首帧零网络阻塞**：桌面端冷启动或切入「插件管理」「总览」「MCP 服务」「技能库」「AI 工具」时，首帧直接从本地磁盘与持久缓存渲染已装资产、偏好与上次快照；所有远端请求（`registry.json`、发现黄页、OTA 检查、远程服务器探活）一律在首帧后后台异步执行，严禁用网络拉取挡住本地已装列表。
2. **本地资产与远端目录彻底解耦**：本地已装插件与核心组件状态（`local_plugins`）和远端插件市场缓存目录（`remote_catalog`）在管理接口、内存状态槽与 SSE 事件上完全分离，互不阻塞。
3. **缓存先行 + SWR 后台去重刷新**：缓存处于 `fresh_ttl` 内零外网请求；过期或手动刷新时按订阅源执行 **Single-Flight 同源合并 + `ETag` / `If-None-Match` 条件请求**，网关与桌面端共享同一份插件索引缓存。
4. **纯 Rust 零 C 原子落盘**：不引入 `libsqlite3-sys`；所有 JSON/TOML/JSONL 文件统一通过 `zenpie-x::atomic_write`（同目录临时文件 + `sync_data` + `0600` 权限收紧 + 原子 `rename`，Windows 附短退避重试）写入，敏感密钥统一以 `enc:v1:` 加密。
5. **真源、运行态、缓存分目录与单进程单写者**：`config/` 与 `data/` 为用户持久真源；`state/` 存放可恢复运行态与已读基线；`cache/` 随时可一键清理重建而不丢失任何配置、密钥或已读状态；每个文件同一时刻仅由唯一归属进程写入。

---

## 2. `~/.zenpie/` 统一目录结构与单写者边界

macOS / Linux 默认位于 `~/.zenpie/`（`0700`），Windows 默认位于 `%USERPROFILE%\.zenpie\`（剥离 `\\?\`），支持 `ZENPIE_HOME=<dir>` 整体覆写（如 Docker 容器 `/data` 或开发隔离目录）：

```text
~/.zenpie/
├── bin/                                 # [仅 Windows 免 UAC 自安装] 单一 zenpie.exe（04-cicd-ota.md）
├── config/                              # [真源] 用户明文偏好与来源配置
│   ├── desktop.json                     # 桌面外观、字体、缩放、窗口坐标、上次停留页面与托盘偏好
│   ├── network.toml                     # 本机代理配置（System/Custom/Direct，0600，硬排除出多设备同步）
│   ├── AGENTS.md                        # 全局受管指令规则正文（可选）
│   ├── agent-sync-policies.json         # 各 AI 工具同步接管策略与默认模型/思考强度覆盖
│   ├── update-prefs.json                # OTA 自动检查/下载偏好与跳过版本
│   ├── plugin-sources.toml              # 插件来源订阅清单（官方 + 社区仓库）
│   ├── peers.toml                       # 远程服务器列表与网络范围标记（08-multi-instance-federation.md）
│   └── sync.toml                        # 多设备私有 Git 同步配置（默认关闭，13-cross-device-sync.md）
├── data/                                # [真源] 核心业务配置、加密密钥、已授权权限与已装资产
│   ├── master.key / instance.json       # 本机主密钥文件（0600，首启按需生成）与不可变实例 ID
│   ├── sync.key / sync-git.token        # 多设备同步加密密钥与可选 HTTPS Git 令牌（均为 0600，硬排除出同步仓库）
│   ├── gateway.json                     # 网关配置（密钥哈希、路由、WebSearchMode、已启用插件、enc:v1: 密钥池）
│   ├── trust-ledger.toml                # 网关侧插件已授权权限账本（联合 SHA-256 + 权限快照）
│   ├── agent-trust-ledger.toml          # 桌面端 zenpie-agent 本机插件已授权权限账本
│   ├── agent-active.json / agent-settings.json # 本机启用插件集合与技能分配（仅存 POSIX 相对路径）
│   ├── desktop-nodes.json               # 远程服务器清单与管理密钥（0600 普通文件，与 gateway.json 隔离，零 OS 钥匙串）
│   ├── desktop-agent-keys.json          # 本机 AI 工具专用调用密钥缓存（0600 普通文件，零 OS 钥匙串）
│   ├── fonts/                           # 按需一键下载的开源界面/等宽字体文件
│   ├── plugin-state/<id>.json           # 已装插件来源绑定与版本锁定标记
│   ├── plugins/<id>/ & .rollback/       # 已装插件平铺目录（<id>/data/ 含发现黄页、模型目录与远程同步缓存）与上一版回退快照
│   ├── skills/<id>/ & skills/local/<id>/ & skills-lock.json # 远端锁定技能与本机自建技能真源
│   ├── agent-snapshots/<snap-id>/       # 本机 AI 工具原生配置修改前快照备份
│   └── update/                          # 单二进制 OTA 暂存（zenpie[.exe].pending、attempts、manifest.json）
├── state/                               # [可恢复运行态] 跨重启连续性状态
│   ├── loading-probe.json               # Stage 7 单插件崩溃探针与 3次/60s 全局安全模式计数
│   ├── discovery-seen.json              # 插件市场已读基线（清缓存不重弹新上架提示）
│   ├── agent-sync-state.json            # 各 AI 工具最近同步快照与外部手改漂移基线
│   ├── sync-state.json                  # 多设备同步基线 commit 与三方冲突账本
│   ├── keypool-health.json              # 多密钥限流冷却截止时间与失效标记（零明文密钥）
│   └── staged/<id>/                     # 待确认安装/更新暂存元数据（24h TTL）
├── cache/                               # [可丢弃缓存] 随时可清空重建
│   ├── scan-index.json                  # 本地插件 (mtime, size) 联合哈希快检索引（审批/启用前仍强制复算真字节哈希）
│   ├── discovery/<source-id>.json & update-summary.json # 共享插件市场索引（30 min TTL + ETag）与更新比对摘要
│   ├── packages/<sha256>.zenpie-plugin  # 内容寻址插件包缓存（默认 256 MiB LRU，命中前强制复算 SHA-256）
│   ├── ota-latest.json                  # GitHub Releases 版本检查缓存（6h TTL + ETag）
│   └── federation/<peer-id>.json        # 远程服务器只读能力目录缓存（离线置灰可读）
├── logs/                                # [按本机 OS 时区按日滚动脱敏日志] 默认保留最近 7 天文件，无 ANSI 转义（zenpie-x::local_time）
│   ├── zenpie-gateway.YYYY-MM-DD.log    # 后台服务运行日志（LocalRfc3339Timer，桥接至桌面端运行日志页）
│   ├── zenpie-gui.YYYY-MM-DD.log        # 桌面端与 zenpie-agent 运行日志
│   └── zenpie-YYYY-MM-DD.jsonl          # 网关脱敏结构化请求与审计 JSONL 日志（按本机日期切分与 7 天清理）
└── run/                                 # [运行期锁与套接字] 0700，退出清理
    ├── zenpie.sock / lock / pid         # 本机 IPC 套接字、单实例锁与服务进程信息
    └── sync.lock                        # 多设备同步协调器独占锁
```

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
