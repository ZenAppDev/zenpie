# zenpie 端到端测试框架与可扩展验收规范

> 状态：草案 v3（2026-12-08），配套架构总览见 [01-architecture.md](01-architecture.md)，桌面端布局规范见 [02-layout.md](02-layout.md)，插件 ABI 与加载器规范见 [03-plugin-abi.md](03-plugin-abi.md)，CI/CD 发版与 OTA 自更新规范见 [04-cicd-ota.md](04-cicd-ota.md)，插件索引自发现与更新决策见 [ADR-0013](../adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)，WebSearch 规范见 [07-websearch.md](07-websearch.md)，多实例对等联邦规范见 [08-multi-instance-federation.md](08-multi-instance-federation.md)，MCP Hub 规范见 [09-mcp-hub.md](09-mcp-hub.md)，Skills Hub 规范见 [10-skills-hub.md](10-skills-hub.md)，本地优先持久化与多层缓存规范见 [11-persistence-and-caching.md](11-persistence-and-caching.md)，中间件与观察者管线规范见 [12-middleware-and-observer.md](12-middleware-and-observer.md)，跨设备同步规范见 [13-cross-device-sync.md](13-cross-device-sync.md)。
> 适用范围：定义主仓库 `ZenAppDev/zenpie` 的端到端（E2E）测试五层模型、M0–M4 里程碑验收场景目录（Scenario Catalog）、无外网确定性（Hermetic）工程约定、BDD 选型立场与零 C 依赖实测结论、新场景/夹具/Fake/新层扩展步骤清单、CI 集成排期及 PR 真实验证证据规范。

---

## 1. 定位与分层模型

### 1.1 为什么放在 `docs/architecture/06-e2e-testing.md`

E2E 体系横跨宿主加载器（`zenpie-host`）、无头网关（`zenpied`）、桌面外壳与本地加载器（`desktop` + `zenpie-agent`）、跨仓公开合规套件（`zenpie-plugin-test`）以及双进程 OTA 更新器（[04-cicd-ota.md](04-cicd-ota.md)），同时受零 C 编译红线（[ADR-0012](../adr/0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md)、[ADR-0002](../adr/0002-Use-wasmi-for-pure-Rust-zero-C-Wasm-plugins.md)）与模块分层守门（[`tests/deps`](../../tests/deps)）约束，属于全仓统一的架构级验收契约，因此延续 `01`–`05` 架构规范序列编号为 `06`。

**与单 crate 测试的边界**：
- **单 crate `tests/`**（如 `crates/zenpie-host/tests/*`、`crates/zenpie-core/tests/*`、`crates/zenpie-decl/tests/*`）：验证单个模块内部的语法边界、状态机穷举分支与算法不变量。
- **工作区 E2E（[`tests/e2e`](../../tests/e2e)，crate `zenpie-e2e`）**：站在真实磁盘布局、跨阶段流水线与用户可感知行为的视角，把“文件落盘 → 扫描摘要 → 守门与信任账本持久化 → 能力总线路由/热切排空 →（后续）守护进程 HTTP/IPC → 桌面端 `SyncPlan` → OTA 原子替换”串成闭环验收场景。

### 1.2 五层 E2E 架构总览

```text
  ┌─────────────────────────────────────────────────────────────────────────────────┐
  │ Layer E: 发版打包与双进程 OTA 冒烟 (ota-release)                                 │
  │   打包脚本 --self-test · Fake Releases · 四重 SHA-256 · 跨进程双二进制替换与熔断   │
  ├─────────────────────────────────────────────────────────────────────────────────┤
  │ Layer C: 桌面端与三平台实跑冒烟 (desktop)                                        │
  │   gpui 主骨架 + 4 模板 · daemonctl · zenpie-agent + 6 家 Agent SyncPlan 沙箱落盘 │
  ├────────────────────────────────────────┬────────────────────────────────────────┤
  │ Layer B: 守护进程网关 E2E (daemon)      │ Layer D: 插件一致性套件                 │
  │   拉起 zenpied · 双平面随机端口/IPC     │   (plugin-conformance)                 │
  │   Fake LLM/Search/MCP/Registry 上游    │   zenpie-plugin-test FakeHost × 双仓CI │
  ├────────────────────────────────────────┴────────────────────────────────────────┤
  │ Layer A: 进程内宿主与总线 E2E (inproc)  ◀── 当前已落地并常驻三平台 CI             │
  │   TempDir 真实插件目录 · Stage 0–7 状态机 · 信任账本持久化 · SlotBus · KeyPool   │
  └─────────────────────────────────────────────────────────────────────────────────┘
```

| 层级 | 代码标识与承载目录 | 驱动方式 | 隔离手段 | 适用被测 Crate | CI 跑法（平台、常驻策略与超时） |
| --- | --- | --- | --- | --- | --- |
| **Layer A**<br>进程内宿主与总线 E2E | `inproc`<br>`tests/e2e/src/`<br>`tests/e2e/tests/inproc_*.rs` | 直接调用工作区公开 Rust API，在 `E2eWorld` 上按 Given/When/Then 串联磁盘清单扫描、联合哈希、Stage 2 守门、账本 TOML 持久化与 `SlotBus` 并发调度（后续含 `wasmi` / `rust-dylib` Stage 3–6） | 每场景独占 `tempfile::TempDir`（`plugins/`、`data/`、`cache/`、`state/`）；时间经 `ManualClock` 或 `tokio::time::pause()` 注入；不绑端口、不起外部子进程 | `zenpie-host`<br>`zenpie-core`<br>`zenpie-decl`<br>`zenpie-edit`<br>`zenpie-x` | **三平台常驻必跑**（`ubuntu-latest` / `macos-latest` / `windows-latest`，每次 PR 与 `main` 推送）；单场景 `<= 5s`，整层 `< 30s` |
| **Layer B**<br>守护进程网关 E2E | `daemon`<br>`tests/e2e/tests/daemon_*.rs`<br>（随 M1 落地） | `tokio::process::Command` 拉起真实 `zenpied` 二进制，经 `zenpie-client` / 纯 Rust `reqwest` 驱动双平面 HTTP + SSE，经 CLI 子命令走平台安全 IPC；上游 LLM/搜索/MCP/`registry.json` 全走进程内 `axum` Fake 服务 | 独立 `TempDir` 数据/插件/状态目录；注入测试 `ZENPIE_MASTER_KEY` 与 `ZENPIE_NO_UPDATE=1`；双平面绑定 `127.0.0.1:0` 随机端口；`TempDir` 内短路径 UDS / 随机后缀 Named Pipe；`Drop` 守卫 + 进程组 / Windows Job Object 强回收 | `zenpied`<br>`zenpie-api`<br>`zenpie-client`<br>`zenpie-core`<br>`zenpie-host`<br>`zenpie-x` | M1 起**三平台常驻必跑**（PR 与 `main`，后续含 `windows-11-arm`）；单场景 `<= 15s`，整层 `<= 3 min` |
| **Layer C**<br>桌面端与三平台实跑冒烟 | `desktop`<br>`crates/zenpie-desktop/tests/`<br>`tests/e2e/tests/desktop_*.rs`<br>（随 M0 骨架 / M2 落地） | 双轨驱动：① 无头状态机驱动 `zenpie_desktop::ui`、`zenpie-agent` 与 `daemonctl`，断言布局树约束、`Node::Unknown` 降级与 `SyncPlan` 落盘回滚；② 图形会话冒烟（Linux `xvfb-run` + Mesa Vulkan，macOS/Windows 原生会话/WARP）拉起窗口验首帧截图与干净退出 | 重定向虚拟 `HOME` / `USERPROFILE` / `APPDATA` / `XDG_*` 至场景 `TempDir`，注入内存测试 Keyring 与 `ZENPIE_NO_UPDATE=1`、`ZENPIE_NO_INSTALL=1`，**严禁触碰宿主机真实 `~/.claude`、`~/.codex` 等用户目录或注册表** | `zenpie-desktop`<br>`zenpie-agent`<br>`zenpie-decl`<br>`zenpie-edit`<br>`zenpie` | 无头布局与 `SyncPlan` E2E **三平台 PR 常驻**（`<= 2 min`）；窗口截图冒烟在桌面相关路径变更 PR 与 `main` 必跑，产出三平台 PNG 上传 Artifact（`<= 5 min`） |
| **Layer D**<br>插件契约一致性 E2E | `plugin-conformance`<br>[`crates/zenpie-plugin-test`](../../crates/zenpie-plugin-test)<br>`tests/e2e/tests/conformance_*.rs` | `zenpie-plugin-test` 提供零宿主内部依赖的 `FakeHost` 与 7 项标准合规套件（[03-plugin-abi.md §8.2](03-plugin-abi.md)）；主仓 `tests/e2e` 用同一夹具交叉跑 `FakeHost` 与真实 `zenpie-host` 防语义漂移；`ZenAppDev/zenpie-plugins` 与社区插件仓直接在 `dev-dependencies` 引入 `zenpie-plugin-test` 驱动 `.wasm` / `rust-dylib` 双产物 | `FakeHost` 纯内存沙箱（可控能力开关、虚拟 HTTP 桩、确定性 `BodyHandle` 引用计数表、只读虚拟文件树），零磁盘外溢、零真实网络 | `zenpie-plugin-test`<br>`zenpie-plugin`<br>`zenpie-abi`<br>`zenpie-decl`<br>外仓全部插件 | 主仓 `contract-package` + 三平台 `cargo test` **PR 常驻**（`<= 1 min`）；`zenpie-plugins` 仓每次插件 PR 与发版 Tag **常驻必跑** |
| **Layer E**<br>发版打包与双进程 OTA 冒烟 | `ota-release`<br>`scripts/* --self-test`<br>`tests/e2e/tests/ota_*.rs`<br>（对接 [04-cicd-ota.md](04-cicd-ota.md)） | ① 发版脚本自测在临时裸 Git 仓验证版本仲裁、`CHANGELOG.md` 门禁与 `advance-main` 无强推重放；② OTA 冒烟将两组不同测试版本号的真实二进制装入临时目录，由本地 `axum` Fake GitHub Releases 服务提供归档与 `.sha256`，真实触发平台替换器完成排空、原子替换、重启与 3 次熔断对账 | 同文件系统临时安装目录与 `<data-dir>/update/`、`127.0.0.1:0` 本地 Fake Release Server、裸 Git 临时仓，严禁请求真实 `api.github.com` 或写入系统安装目录 | `zenpie-core`<br>`zenpie-x`<br>`zenpied`<br>`desktop`<br>`scripts/` | 脚本 `--self-test` 与协议级四重校验 E2E **PR 常驻**（`ubuntu-latest`，`< 1 min`）；三平台双二进制跨进程替换冒烟在更新器/打包变更 PR、`main` 与 `[release]` 流水线必跑（`<= 3 min`） |

> **Layer D 跨仓复用边界（对齐 `tests/deps`）**：`zenpie-plugin-test` 属于独立发版至 crates.io 的公开契约套件，在 `tests/deps/src/layers.rs` 中仅允许依赖 `zenpie-abi`、`zenpie-decl`、`zenpie-plugin`，**绝不反向依赖 `zenpie-host`**。因此 `zenpie-plugins` 及任意社区插件仓库无需拉取 ZenPie 主仓源码，仅凭 `cargo test` 即可复用完整一致性检查，再衔接 `zenpied plugins pack` 与 `registry.json` 自动生成流水线（[ADR-0013](../adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)）。

---

## 2. 场景目录（Scenario Catalog：M0–M4 逐条映射）

本目录将 [01-architecture.md §10](01-architecture.md) M0–M4 每个里程碑的核心交付与完成标准（结合 [03-plugin-abi.md §7–§8](03-plugin-abi.md)、[04-cicd-ota.md §7](04-cicd-ota.md)、[ADR-0013](../adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)）逐条映射为稳定场景 ID。

> **铁律**：状态为 `blocked: <原因>` 的场景**只登记在本规范目录中跟踪**，严禁在 `tests/e2e` 代码里提前编造空测试、永真桩或 `#[ignore]` 占位假用例；待对应能力落地的同一个 PR 将场景实现为真实测试并把状态翻转为 `runnable`。

### 2.1 状态汇总

| 里程碑 | `runnable` 数量 | `blocked` / `deferred` 数量 | 小计 | 当前覆盖焦点 |
| --- | --- | --- | --- | --- |
| **M0 加载器与布局原型** | **17** | **0** | 17 | 已完整覆盖 Stage 0–7（`wasmi`）、纯 Rust 出站客户端、性能基准与 `gpui-kit` 主骨架（Track B `E2E-LOADER-008` 按 [ADR-0006](../adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md) 移至 §2.7 Post-1.0 可选扩展目录） |
| **M1 网关与首批网关插件** | **7** | **0** | 7 | 覆盖双平面、KeyPool、网关插件、索引更新与回滚，以及三平台发版打包自测 |
| **M2 桌面端与首批 6 家 Agent** | **10** | **0** | 10 | 已覆盖 `zenpie-agent` + `zenpie-edit` `SyncPlan` 落盘与回滚、`daemonctl` 与能力中心三维矩阵双宿主同步、插件中心双宿主热更新与原生权限 Diff 确认、双进程纯 Rust OTA 原子替换与 3 次熔断对账，以及本地优先持久化与多层 SWR 缓存（`E2E-PERSIST-001`–`006`） |
| **M3 多实例与社区生态** | **4** | **0** | 4 | 已覆盖多实例对等单跳联邦与零黑盒直管（`E2E-FED-001`..`008`，含联邦 MCP 矩阵、安全域 Profile 与跨节点追踪）、社区多源与无索引单仓直装/独占切换/`pin`、`zenpie-plugin-test` 7 项合规套件与 `zenpie-preview` `1.x` 前向兼容降级 |
| **M4 生态深化** | **2** | **1** | 3 | 已完整覆盖多例 `middleware.*` 洋葱管线与异步只读 `observer.*` 扇出总线（`E2E-ECO-001` / `E2E-MW-001`–`003` / `E2E-OBS-001`–`002`），以及基于私有 Git 仓库的跨设备配置与四维 Profile 安全同步（`E2E-ECO-002` / `E2E-SYNC-001`–`005`）；脱敏接入本机识别模型（`E2E-ECO-003`）待 WIT `1.2.0` 落地 |
| **Post-1.0 Track B 可选扩展** | **0** | **1 (`deferred`)** | 1 | `E2E-LOADER-008`：`rust-dylib` / `abi_stable` 已由 [ADR-0006](../adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md) 移出 `1.0` 范围，仅作远期重查跟踪 |
| **合计** | **40** | **2** | 42 | — |

### 2.2 M0 加载器与布局原型

> 注：静态工作区零 C 依赖与分层红线已由 [`tests/deps`](../../tests/deps)（`zenpie-deps-guard`）与 CI `gateway-zero-c`（`CC=/bin/false`）常驻守护；下方 `E2E-LOADER-006` 专门追踪接入 `wasmi` 与纯 Rust `reqwest` 后的运行期与构建树回归。

| 场景 ID | 对应 M0 验收项 | 所属层 | 场景验收断言摘要 | 依赖的未落地能力 | 当前状态 |
| --- | --- | --- | --- | --- | --- |
| `E2E-LOADER-001` | Stage 0/1 扫描故障隔离与联合哈希确定性 | Layer A (`inproc`) | 同目录内损坏插件单独记入 `failures` 不阻断健康插件；跨目录不同写入顺序及 `data/` 运行期写入下 `digest_dir` 完全一致；`assets/` 任意字节变更立即改变摘要 | 无 | `runnable` |
| `E2E-LOADER-002` | Stage 2 同 ID 多目录冲突守门 | Layer A (`inproc`) | 两个子目录声明同一插件 `id` 时双双返回 `Rejected(DuplicatePluginId)`（`"duplicate_plugin_id"`），不影响其它正常插件进入 `Ready` | 无 | `runnable` |
| `E2E-LOADER-003` | Stage 2 宿主版本兼容与无头 `rust-dylib` 策略守门 | Layer A (`inproc`) | 无头策略 `HostPolicy::headless()` 在 Stage 0 拒绝 `rust-dylib`；宿主版本过旧返回 `HostTooOld`，非法版本串返回 `InvalidMinHostVersion`，宿主升级后转为 `Ready` | 无 | `runnable` |
| `E2E-LOADER-004` | Stage 2 独占槽位互斥守门与冲突消解 | Layer A (`inproc`) | 同一独占槽位同时启用多个候选包时全部返回 `ExclusiveSlotConflict`（`"exclusive_slot_conflict"`）并检出 `missing_active`；停用其一后唯一保留项进入 `Ready` | 无 | `runnable` |
| `E2E-LOADER-005` | Stage 2 信任账本持久化与全维度变更重确认 | Layer A (`inproc`) | 首次启用停在 `FirstInstall` → 确认后持久化至 `trust-ledger.toml` 并进入 `Ready` → 权限纯收窄不报扩张 → 文件篡改、跨源变更、权限扩张与升格 `rust-dylib` 一次性完整列出全部 `PendingReason` | 无 | `runnable` |
| `E2E-BUS-001` | 总线清单驱动 `use_slots` 授权、越权零泄露与停用撤权 | Layer A (`inproc`) | 按 Stage 2 `Ready` 清单自动授予 `use_slots`：`router -> mcp -> skills` 链式放行；未授权直调在触达目标前返回 `CapabilityDenied` 且不泄露目标激活态；停用插件后即时撤权 | 无 | `runnable` |
| `E2E-BUS-002` | 总线调用链防环、最大跳数上限与超时预算透传 | Layer A (`inproc`) | `A -> B -> A` 环路立即返回 `CycleDetected`；超出 `max_hops` 返回 `MaxHopsExceeded`；暂停时钟下预算耗尽精确返回 `BusError::Timeout` | 无 | `runnable` |
| `E2E-BUS-003` | 独占槽位 `ArcSwap` 无停机原子切换与旧代排空 | Layer A (`inproc`) | 旧代存在在途请求时原子切流至新独占插件：新请求即刻落入新代，旧代在途请求零丢包跑完后 `Retired::drain` 归零退役 | 无 | `runnable` |
| `E2E-BUS-004` | `lazy` 插件 `Dormant` 待命、Single-Flight 懒加载与失败重试 | Layer A (`inproc`) | `activate_lazy` 初始 `instantiated == false`；首次实例化失败不缓存错误；恢复后多并发同时命中严格只实例化 1 次（`init_count == 1`） | 无 | `runnable` |
| `E2E-BUS-005` | 多例槽位并存激活、实体 ID 冲突守门与卸载释放 | Layer A (`inproc`) | 多例插件同时通过 Stage 2 并存激活；跨插件抢注同一 `entity_id` 返回 `EntityError::Conflict`，同插件重放幂等，卸载释放后允许新插件接管 | 无 | `runnable` |
| `E2E-LOADER-006` | 网关全树（含 `wasmi` + 纯 Rust `reqwest`）`CC=/bin/false` 全绿与代理连通 | Layer A (`inproc`) + CI | 接入 `wasmi` 与 `rustls-graviola` 后，`CC=/bin/false CXX=/bin/false` 构建网关全树通过，且经本地 HTTP/SOCKS5 Fake 代理及自签 CA 完成 TLS 握手 | 无（`tests/e2e/tests/inproc_net.rs`；构建侧由 CI `gateway-zero-c` 与 `tests/deps` 三平台 `cargo tree` 守门） | `runnable` |
| `E2E-LOADER-007` | Stage 3/4 Core Wasm（`wasmi`）实例化、沙箱限额与异步桥接 | Layer A (`inproc`) | 加载真实 `plugin.wasm`（`1.0` SDK 产物），核验导出模块匹配 `plugin.toml`；已退役的 `0.1` 插件及跨代命名混用以 `abi_incompatible` / `abi_import_unknown` 拒绝；死循环被 Fuel 预算安全中止，内存暴涨被 `ResourceLimiter` 拦截，`ResumableCall` 正确挂起/恢复异步宿主调用 | 无（`inproc_wasm.rs`、`inproc_lifecycle.rs`） | `runnable` |
| `E2E-LOADER-009` | Stage 5 运行期越权能力拦截与 `lazy` 闲置自动回收 | Layer A (`inproc`) | 插件运行期访问未授权域名/私有 IP、未开启 `storage` 或符号链接逃逸 `agent_paths` 均被宿主拒绝；超过 `idle_reclaim_secs` 无调用自动释放 `StorePool` 实例并保留 `Arc<wasmi::Module>` | 无（`inproc_wasm.rs`） | `runnable` |
| `E2E-LOADER-010` | Stage 6 Wasm 热重载资源回收 | Layer A (`inproc`) | 热重载排空后 Wasm 释放全部实例池与模块内存，连续多代重载无悬空崩溃（`rust-dylib` 保留句柄部分按 [ADR-0006](../adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md) 随 §2.7 `E2E-LOADER-008` 跟踪） | 无（`inproc_lifecycle.rs`） | `runnable` |
| `E2E-LOADER-011` | Stage 7 单插件初始化崩溃探针隔离与 3 次/60s 全局 Safe Mode | Layer B (`daemon`) | 初始化崩溃残留 `loading-probe.json` 时下次启动自动将该 `(id, sha256)` 标为 `Quarantined` 跳过；60s 内连续 3 次异常退出后自动进入全局 Safe Mode 并支持 `safe-mode clear` 恢复 | 无（`inproc_lifecycle.rs` + `crates/zenpie/tests/cli.rs`；常驻进程启动恢复随 M1 `zenpie serve`） | `runnable` |
| `E2E-PERF-001` | `wasmi::Module` 加载 `< 5 ms`、流式代理附加开销 `< 1 ms` | Layer A/B (`bench` + `inproc`) | 结构不变量测试断言 `BodyHandle` 流式透传期 Wasm 线性内存零增长、`Arc<Module>` 编译次数为 1；配对差分基准（§3.7）验证 `Module::new` p95 `< 5 ms`、代理附加 $\Delta T$ p95 `< 1 ms` | 无（结构不变量在 `inproc_wasm.rs`，基准在 `tests/e2e/benches/wasm_proxy_perf.rs`；`zenpie serve` 数据面实测随 M1） | `runnable` |
| `E2E-DESKTOP-001` | `gpui-component` 主骨架与 4 套标准模板三平台实跑与截图 | Layer C (`desktop`) | 桌面端渲染三段式固定主骨架（仅独占进能力中心、多例聚合工作区）及 `MasterDetail`/`GridCards`/`FormSettings`/`Dashboard` 4 套模板，三平台无头/窗口冒烟产出截图 | 无（无头：`crates/zenpie-desktop/tests/layout.rs`；窗口：CI `desktop-smoke` 三平台截图） | `runnable` |

### 2.3 M1 网关与首批网关插件

| 场景 ID | 对应 M1 验收项 | 所属层 | 场景验收断言摘要 | 依赖的未落地能力 | 当前状态 |
| --- | --- | --- | --- | --- | --- |
| `E2E-GATEWAY-001` | `zenpied` 双平面端口隔离鉴权与 `enc:v1:` 加密存储 | Layer B (`daemon`) | 随机双端口启动 `zenpied`：推理面 API Key 与管理面 `X-Zenpie-Admin-Key` 常量时间鉴权隔离；凭据以 `enc:v1:` 落盘，主密钥缺失或密文损坏时 fail-closed 拒绝启动 | `zenpied serve` 双平面 HTTP/IPC 与纯 Rust `aes-gcm` 存储 | `runnable`（`daemon_gateway.rs`） |
| `E2E-GATEWAY-002` | 装入插件后模型流式推理全通 | Layer B (`daemon`) | 装入 `router-core` + `provider-std`（及订阅插件），对接本地 Fake LLM SSE 服务完成 `/v1/*` 流式推理与中途断连取消清理 | `zenpied` 数据面、`BodyHandle` 直通与 `zenpie-plugins` 首批模型插件 | `runnable`（`daemon_plugins.rs`） |
| `E2E-GATEWAY-003` | 多 Key 冷却回退与跨源容灾全通 | Layer B (`daemon`) | 本地 Fake 上游注入 `429 Retry-After`、`5xx` 与 `401`，验证网关按 `KeyPool` 自动冷却切 Key、跨源回退、半开探活恢复与失效 Key 立即摘除 | `zenpied` 将 `zenpie-core::KeyPool` 接入请求调度链 | `runnable`（`daemon_plugins.rs`） |
| `E2E-GATEWAY-004` | `mcp-hub` 联网搜索工具（`web_search` / `fetch`）与按 Agent 可见性过滤（细化锚点见 [07-websearch.md §8](07-websearch.md)） | Layer B (`daemon`) | 经 `mcp-hub` 对接本地 Fake Search API 完成多源搜索与 Key 池轮换；未勾选开放搜索工具的 Agent API Key 完全不可见且不可调用 | `zenpied` Agent 作用域过滤与 `mcp-hub` 搜索工具 | `runnable`（`daemon_plugins.rs`） |
| `E2E-GATEWAY-005` | 独占 `mcp-hub` 静态与动态渐进 MCP 全通 | Layer B (`daemon`) | `static` 模式直出完整工具 Schema；`dynamic` 模式仅暴露检索入口，检索命中后展开目标工具 Schema、懒启动本地 Fake stdio/HTTP MCP 服务并在闲置后回收 | `zenpied /mcp` 桥接与 `mcp-hub` 插件 | `runnable`（`daemon_plugins.rs`） |
| `E2E-DISCOVERY-001` | `registry.json` 索引自发现、权限 Diff 更新与原子回滚 | Layer B (`daemon`) | 对接本地 Fake Registry Server：验证 `ETag` `304` 缓存、`NewInRegistry` 新插件差集发现（零自动安装）、跨源防劫持、Stage 0 `UpdateDiff` 权限扩张拦截、保留 `data/` 热更新及失败回退 `.rollback/` | `zenpie-host::discovery` / `updater` 与 `zenpied plugins` CLI/API | `runnable`（`daemon_discovery.rs`） |
| `E2E-OTA-001` | `[release]` 发版流水线自测与三平台归档打包冒烟 | Layer E (`ota-release`) | `release-plan` / `advance-main` 在临时裸 Git 仓通过快进、三文件重放与空 `CHANGELOG` 拦截回归；打包脚本产出合规三平台归档、macOS ad-hoc `.dmg` 与 `.sha256` sidecar | `scripts/` 发版仲裁、主干推进与三平台打包脚本 | `runnable`（`tests/e2e/release_pipeline.py`） |

### 2.4 M2 桌面端与首批 6 家 Agent

| 场景 ID | 对应 M2 验收项 | 所属层 | 场景验收断言摘要 | 依赖的未落地能力 | 当前状态 |
| --- | --- | --- | --- | --- | --- |
| `E2E-DESKTOP-002` | 三维分配矩阵界面勾选与双宿主即时同步（含 MCP 内 WebSearch 工具，见 [07-websearch.md §8](07-websearch.md)） | Layer C (`desktop`) | 在桌面端勾选 MCP（含 WebSearch 工具）与 Skills 条目、目标 Agent 绑定与 `static`/`dynamic` 模式，`daemonctl` 托管的本机 `zenpied` 与内嵌 `zenpie-agent` 同步反映最新可见集 | `desktop` 能力中心交互、`daemonctl` 与管理 API SSE | `runnable`（`tests/e2e/tests/desktop_matrix.rs`） |
| `E2E-AGENT-001` | 首批 6 家 Agent `Plan-Only` Diff 预览落盘与一键回滚 | Layer C (`desktop` / `inproc`) | `skills-hub` 与 `agent-{opencode,claude,codex,pi,dsh,zed}` 在虚拟 `$HOME` 只读探测输出 `SyncPlan`；经宿主白名单复核、备份快照、`zenpie-edit`（保注释/缩进/CRLF）、受管 Markdown 区块（防漂移）与跨平台目录映射原子落盘，一键回滚后字节级还原 | `zenpie-agent`、`zenpie-edit` 完整引擎及 6 家 `agent.*` / `skills-hub` 插件 | `runnable`（`tests/e2e/tests/inproc_agent.rs`、`crates/zenpie-agent/tests/sync_executor.rs`） |
| `E2E-OTA-002` | 三平台双进程纯 Rust OTA 原子替换与崩溃熔断对账 | Layer E (`ota-release`) | 本地 Fake Releases 驱动 `v0.1.x -> v0.1.y`：拦截非法 URL/路径穿越/压缩炸弹；通过四重 SHA-256 暂存、排空本地 `zenpied`、Unix 新 inode `mv` / Windows 自拷贝脱离 helper + 持久化排他锁双二进制替换；验证 `MAX_PENDING_ATTEMPTS = 3` 熔断及本地 Agent 配置零触碰 | 无 | `runnable`（`tests/e2e/tests/ota_updater.rs`） |
| `E2E-DISCOVERY-002` | 桌面端插件中心索引更新弹窗与双宿主热更新（本地优先与 SWR 缓存细化锚点 `E2E-PERSIST-001`–`006` 见 [11-persistence-and-caching.md §8](11-persistence-and-caching.md)） | Layer C (`desktop`) | 插件中心首帧直显本地已装插件与缓存目录、素净展示 `新上架` 与更新计数；原生模态框展示双 SHA-256 与逐项权限 Diff（权限扩张/`rust-dylib` 升格琥珀色独立弹窗）；确认后 `zenpied` 与 `zenpie-agent` 不断流热更新并支持一键回退 | 无 | `runnable`（`tests/e2e/tests/desktop_discovery.rs`） |
| `E2E-PERSIST-001` | 本地优先零阻塞（[11-persistence-and-caching.md §8](11-persistence-and-caching.md)） | Layer B/C (`daemon` + `desktop`) | 远端 Fake Registry 挂起 5s 时，`GET /api/v1/plugins`、`GET /api/v1/plugins/catalog` 与 `PluginCenter::local_snapshot` / `cached_catalog` 零外网请求即时返回全部本地已装插件与上次缓存目录 | 无 | `runnable`（`tests/e2e/tests/persist_caching.rs`） |
| `E2E-PERSIST-002` | Fresh TTL + Single-Flight + 零回流风暴（[11-persistence-and-caching.md §8](11-persistence-and-caching.md)） | Layer B (`daemon`) | Fresh TTL 内连续 5 次同步触发 `0` 次外网请求；过期后并发 5 路同步严格合并为 `1` 次带 `If-None-Match` 的 `304` 请求并刷新 `fetched_at`，零 SSE 回流风暴 | 无 | `runnable`（`tests/e2e/tests/persist_caching.rs`） |
| `E2E-PERSIST-003` | 跨重启全量持久化（[11-persistence-and-caching.md §8](11-persistence-and-caching.md)） | Layer B/C (`daemon` + `desktop`) | 重启 `zenpied` 与桌面端后，`config/desktop.json`、`state/agent-sync-state.json`、`state/discovery-seen.json`、`state/keypool-health.json`（零明文）、JSONL 历史日志与索引缓存全部完整恢复 | 无 | `runnable`（`tests/e2e/tests/persist_caching.rs`） |
| `E2E-PERSIST-004` | L1 扫描快检不降级安全门禁（[11-persistence-and-caching.md §8](11-persistence-and-caching.md)） | Layer A/B (`inproc` + `daemon`) | 未改动插件命中 `cache/scan-index.json` 毫秒级完成扫描；任意篡改 `assets/` 或产物字节仍被全量 `digest_dir` 与 Stage 2 准确拦截为 `PendingConfirmation` | 无 | `runnable`（`tests/e2e/tests/persist_caching.rs`） |
| `E2E-PERSIST-005` | L3 内容寻址归档缓存与自愈（[11-persistence-and-caching.md §8](11-persistence-and-caching.md)） | Layer A/B (`inproc` + `daemon`) | 同 SHA-256 `.zenpie-plugin` 二次预览直接命中 `cache/packages/`（下载计数 `0`）；破坏缓存包字节后自动剔除并重新安全下载校验 | 无 | `runnable`（`tests/e2e/tests/persist_caching.rs`） |
| `E2E-PERSIST-006` | 分级损坏自愈与清理缓存安全性（[11-persistence-and-caching.md §8](11-persistence-and-caching.md)） | Layer A/C (`inproc` + `desktop`) | `cache/` 损坏静默重建；`config/desktop.json` 损坏备份 `.corrupt.<ts>` 并回退默认；`data/gateway.json` 密文损坏严格 fail-closed；`clear-cache` 仅清 `cache/`，已装插件、凭据与 `discovery-seen.json` 零丢失 | 无 | `runnable`（`tests/e2e/tests/persist_caching.rs`） |

### 2.5 M3 多实例与社区生态

| 场景 ID | 对应 M3 验收项 | 所属层 | 场景验收断言摘要 | 依赖的未落地能力 | 当前状态 |
| --- | --- | --- | --- | --- | --- |
| `E2E-GATEWAY-006` | 本机与远端无头 `zenpied` 多实例对等联邦与透明直管（细化锚点 `E2E-FED-001`–`008` 见 [08-multi-instance-federation.md §9](08-multi-instance-federation.md)） | Layer B/C (`daemon` + `desktop`) | 桌面端顶栏支持全局联邦视图与任意节点透明下钻（零黑盒查看/编辑远端 Provider、`KeyPool` 与插件）；多机平等节点支持无序双向互联（`A ↔ B`）与单跳非传递汇聚，验证 `instance_id` 纵深防环、安全域防外泄与双凭据隔离；远端无头节点继续默认 `--allow-dylib-plugins=false` 且零本机 Agent 路径探测 | 无 | `runnable`（`tests/e2e/tests/daemon_federation.rs`） |
| `E2E-DISCOVERY-003` | 社区仓库快速接入、多源订阅、`pin` 锁定与替代独占切换 | Layer B (`daemon`) | 添加第三方社区 `registry.json` 订阅源及无索引单插件仓 URL，验证官方源与社区源零特权差异；支持一键安装社区新供应商/Agent/替代独占插件、原子切换及 `pin` 版本锁定 | 无 | `runnable`（`tests/e2e/tests/daemon_community.rs`） |
| `E2E-PLUGIN-001` | `zenpie-plugin-test` 7 项合规套件与双宿主对齐回归（`1.0` 基线） | Layer D (`plugin-conformance`) | 跑通清单一致性、`CapabilityDenied`、独占互斥、Trap/Panic 围栏、`BodyHandle` 零泄漏、`dump_decl` 阈值快照、`1.x` 前向兼容及 `FakeHost == zenpie-host` Core Wasm 双宿主交叉对齐（Track B 已由 [ADR-0006](../adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md) 移出 `1.0` 范围） | 无 | `runnable`（`tests/e2e/tests/conformance_plugin.rs`） |
| `E2E-PLUGIN-002` | `zenpie-preview` 离线预览与 `1.x` 契约前向兼容降级 | Layer C/D (`desktop` + `plugin-conformance`) | `tools/zenpie-preview` 离线校验渲染声明式页面；携带新版未知 UI 节点的 `decl_version = "1.x"` 插件在旧宿主安全降级为 `Node::Unknown`，不崩溃、不阻断已知节点交互 | 无 | `runnable`（`tests/e2e/tests/conformance_plugin.rs`） |

### 2.6 M4 生态深化

> M4 规范与核心实现均已落地，细化设计见 [12-middleware-and-observer.md](12-middleware-and-observer.md) 与 [13-cross-device-sync.md](13-cross-device-sync.md)（[ADR-0007](../adr/0007-Use-a-private-Git-repo-via-system-git-CLI-for-de.md)）；`E2E-ECO-001` 与 `E2E-ECO-002` 已解锁为 `runnable`，`E2E-ECO-003` 的规范见 [local-detect-scope.md](../specs/local-detect-scope.md)。

| 场景 ID | 对应 M4 核心交付 | 所属层 | 场景验收断言摘要 | 依赖的未落地能力 | 当前状态 |
| --- | --- | --- | --- | --- | --- |
| `E2E-ECO-001` | 多例 `middleware.*` 洋葱管线与异步只读 `observer.*` 扇出总线（细化锚点 `E2E-MW-001`–`003`、`E2E-OBS-001`–`002` 见 [12-middleware-and-observer.md §8](12-middleware-and-observer.md)） | Layer B (`daemon`) | 同时挂载多个 `middleware.*` 与 `observer.*`：验证显式顺序确定性、洋葱短路对称、流式 `BodyHandle` 零拷贝与改写防泄漏、`fail_open`/`fail_closed` 策略隔离、防越权改头，以及观察者异步零热路径阻塞、强制宿主脱敏、熔断与优雅停机 `flush()` | 无 | `runnable`（`tests/e2e/tests/daemon_pipeline.rs`） |
| `E2E-ECO-002` | 基于私有 Git 仓库的跨设备配置与四维 Profile 安全同步（细化锚点 `E2E-SYNC-001`–`005` 见 [13-cross-device-sync.md §9](13-cross-device-sync.md)） | Layer B/C (`daemon` + `desktop`) | 基于 `TempDir` 本地 `git init --bare` 裸仓驱动双模拟设备：验证硬排除安全边界、可选 `enc:sync:v1:` E2EE 密钥校验与未变零 Diff、跨 OS 路径解耦（`$HOME` / `repo_match`）、三方哈希漂移冲突暂停裁决，以及 Git 钩子加固与原生 Agent `Plan-Only` 边界 | 无 | `runnable`（`tests/e2e/tests/daemon_sync.rs`） |
| `E2E-ECO-003` | 脱敏接入本机识别模型（细化锚点 `E2E-DETECT-001`–`005` 见 [local-detect-scope.md §7](../specs/local-detect-scope.md)） | Layer B (`daemon`) + Layer D (`plugin-conformance`) | 决策摘要只含脱敏后的内容；已发历史在后续请求中逐字节不变；`host-detect` 的能力与 world 守门；模型下载需确认并校验 SHA-256；未选后端零开销，停用后零残留进程 | WIT `zenpie:plugin@1.2.0`、`host-detect` 宿主实现、`zenpie-detect` 推理 crate、`FakeHost` 支持 `host-detect` | `blocked: 等 WIT 1.2.0 与 host-detect 落地` |

### 2.7 Post-1.0 可选扩展：Track B（`rust-dylib`）

> 按 [ADR-0006](../adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md)，Track B（`rust-dylib` / `abi_stable`）已正式移出 `1.0` ABI 范围，不阻塞 M3 `1.0` 定版与 M4 推进；此处继续透明登记该远期验收场景，待真实插件触发重查条件后再解锁。

| 场景 ID | 对应远期扩展项 | 所属层 | 场景验收断言摘要 | 依赖的未落地能力 | 当前状态 |
| --- | --- | --- | --- | --- | --- |
| `E2E-LOADER-008` | Stage 3/4 `rust-dylib` 独立 inode 副本加载、布局核验与不 `dlclose` 重载 | Layer A (`inproc`) | 动态库复制到 `<cache-dir>/dylib/<id>-<sha256>-<gen>.*` 后加载，原文件可安全覆盖/删除；`abi_stable` 拦截不兼容布局且捕获初始化 panic 不击穿宿主；热重载析构实例但保留 OS 句柄 | Post-1.0 独立 `zenpie-abi-sabi` 扩展包与 Stage 3–4 动态库加载器 | `deferred: Track B 已由 ADR-0006 移出 1.0 范围，待真实性能/原生调用需求触发后重评` |

---

## 3. 核心工程约定

### 3.1 Hermetic 原则（无外网、完全隔离、时间可控）

1. **严禁触碰公网**：所有 E2E 场景必须在完全断网环境下也能 100% 通过。上游 LLM SSE、搜索引擎、MCP Server、`raw.githubusercontent.com/registry.json` 与 `api.github.com/releases` 一律由进程内 `axum` 本地 Fake 服务承载。
2. **独立临时目录树**：每个场景通过 `tempfile::TempDir` 创建专属根目录（含 `plugins/`、`data/`、`cache/`、`state/` 及桌面层的沙箱 `home/`），测试间零共享磁盘状态，严禁读写开发者本机真实目录、系统钥匙串或注册表。
3. **内核分配随机端口与隔离 IPC**：所有网络监听统一绑定 `127.0.0.1:0` 取回实际端口，禁止硬编码 `3625`/`3626`；Unix Domain Socket 置于短临时路径内（规避 Unix `sun_path` 约 104 字节上限），Windows Named Pipe 附加进程 ID 与单调随机后缀。
4. **时钟与同步原语可注入**：退避冷却、闲置回收、超时预算与 60s 崩溃窗口统一通过 `zenpie_core::ManualClock` 或 `tokio::time::pause()` + `advance()` 控制；并发竞态场景（如排空与 single-flight）统一用 `tokio::sync::{Notify, Barrier, oneshot}` 确定性对齐，**严禁在测试中用 `sleep` 猜时序**。

### 3.2 目录布局与场景命名规则

```text
tests/e2e/
├── Cargo.toml
├── src/                        # 共享 Harness（只放基础设施，不耦合具体用例断言）
│   ├── lib.rs                  # 公共重导出与分层扩展锚点
│   ├── artifact.rs             # 失败诊断快照与临时工作区保留守卫
│   ├── fixture.rs              # 声明式夹具插件构建器（PluginSpec / ModuleSpec）
│   ├── world.rs                # 进程内 Given/When/Then 容器（E2eWorld）
│   └── (后续按层扩展 daemon.rs / desktop.rs / ota.rs / fakes/)
└── tests/                      # 按 "<layer>_<topic>.rs" 拆分的场景入口
    ├── inproc_loader.rs        # Layer A：Stage 0–2 扫描、摘要、守门与信任账本场景
    ├── inproc_bus.rs           # Layer A：Stage 0–2 衔接能力槽位总线场景
    └── (后续按里程碑新增 daemon_*.rs / desktop_*.rs / conformance_*.rs / ota_*.rs)
```

- **测试函数与场景 ID 双向绑定**：
  - 每个场景测试函数上方第一行文档注释固定写作：`/// E2E-<DOMAIN>-<NNN>: <一句话验收目标>`；
  - 函数名固定采用小写前缀：`e2e_<domain>_<nnn>_<snake_case_behavior>`（例如 `e2e_loader_001_scan_isolation_and_digest_determinism`）；
  - 构造 `E2eWorld::new("E2E-LOADER-001")` 时传入相同 ID，使单跑命令 `cargo test -p zenpie-e2e e2e_loader_001` 与失败诊断目录命名严格一一对应。

### 3.3 夹具（Fixture）与 Fake 的归属

| 资产类别 | 归属位置 | 维护原则 |
| --- | --- | --- |
| **结构化合成夹具**（`plugin.toml`、占位产物、`assets/`、`registry.json`） | `tests/e2e/src/fixture.rs` | **Builder 优先**：由 `PluginSpec` 在临时目录动态生成，让测试代码只突出当前场景关心的差异字段，不在仓库堆放冗余静态二进制文件 |
| **真实编译夹具插件**（Stage 3+ `wasmi` / `rust-dylib` 最小测试插件） | `tests/e2e/fixtures/plugins/<name>/`（Stage 3 落地时建立） | 依赖公开 `zenpie-plugin` SDK，按需编译为 `wasm32-unknown-unknown` 与当前平台动态库供双后端共用，`publish = false` 不污染发布包 |
| **插件侧宿主桩（`FakeHost`）** | [`crates/zenpie-plugin-test`](../../crates/zenpie-plugin-test) | 随契约 crate 独立发布至 crates.io，供 `ZenAppDev/zenpie-plugins` 与社区插件仓库直接复用（零宿主内部依赖） |
| **网关/OTA 侧本地 Fake 上游**（Fake LLM SSE / Search / MCP / GitHub Releases） | `tests/e2e/src/fakes.rs` | 仅服务主仓 `zenpied` 与 OTA 端到端验收，复用工作区已批准的纯 Rust `axum`，支持请求录制与确定性错误注入 |

### 3.4 断言与代码规范

- **结构化断言优先**：直接匹配结构化枚举、机器错误码（如 `GateRejection::code()`、`BusError::code()`、`ErrorCode::as_wit()`）与状态快照（`ActiveRoute`、`CapabilityDelta`），不把内部稳定性测试绑在易变的自然语言报错全文上。
- **严守工作区 Lint 红线**：`tests/e2e` 启用 `#![forbid(unsafe_code)]` 并继承工作区 `[lints]`（CI 全局开启 `RUSTFLAGS="-D warnings"`）：所有公开 Harness 类型必须实现 `Debug`，**全包禁止 `.unwrap()`**（统一使用带上下文说明的 `.expect("...")` 或 `?`）。

### 3.5 失败诊断产物保留（Diagnostics Retention）

- **默认成功即净**：正常通过时，`E2eWorld` 析构随 `TempDir` 自动清理全部临时文件。
- **失败自动转储 + 环境变量显式保留**：
  - 当测试线程发生 panic（`std::thread::panicking()`）且设置了 `ZENPIE_E2E_ARTIFACT_DIR=<dir>`（CI 默认注入），或本地排障显式开启 `ZENPIE_E2E_KEEP_ARTIFACTS=1` 时，`E2eWorld` 自动将该场景的临时工作区副本与结构化诊断快照 `diagnosis.json`（含场景 ID、插件目录树清单、最近一次 `ScanReport`、`GateReport` 与总线路由快照；后续追加 `zenpied` stdout/stderr 日志）写入 `<artifact_dir>/<scenario_id>-<timestamp>/`，并向 `stderr` 打印精确保留路径。

### 3.6 Flaky 测试处置规范

- **禁止静默重跑掩盖**：主干 CI 不开启“单测失败自动重试 N 次算绿”的掩盖策略；任何偶发失败一律按真实竞态或隔离泄漏处理。
- **24 小时闭环**：发现偶发用例后，优先排查是否误用了真实墙钟、共享固定端口或未等待后台任务排空，在 24 小时内改为确定性同步原语修复；若涉及特定 OS 内核/Runner 已知缺陷需跨日排查，必须关联跟踪 Issue 并在 PR 写明原因，严禁无 Issue 长期遗留 `#[ignore]`。

### 3.7 性能类验收的可复现基准规范（`< 5 ms` 与 `< 1 ms`）

[01-architecture.md §10](01-architecture.md) M0 要求 **`wasmi::Module` 加载 `< 5 ms`、流式代理附加开销 `< 1 ms`**（M0 Spike 探针基线数据见 [core-wasm-abi.md](../specs/core-wasm-abi.md) 与 [wasmi-spike-results.md](../knowledge/wasmi-spike-results.md)）。由于公共 CI 共享虚拟 Runner 存在宿主机调度抖动，直接把 `< 1 ms` 写成普通 `#[test]` 墙钟断言会导致严重假阳性，放宽阈值又会失去守门作用。待 `zenpie-host` 与 `zenpied` 正式接入后，统一采用**“常驻结构不变量测试 + 独立配对差分基准”**双轨验证：

1. **结构与复杂度不变量（进常驻 `tests/e2e`，零抖动）**：
   - 断言流式 `BodyHandle` 转发 1,000 个 SSE chunk 期间，Wasm 实例线性内存增长为 `0` 页，且跨边界控制面调用次数为常数 $O(1)$（不随 chunk 数量线性增长）；
   - 断言同一插件高并发请求下 `wasmi::Module::new` 编译次数恒为 `1`（后续请求 100% 复用 `Arc<wasmi::Module>`）。
2. **可复现统计基准（`tests/e2e/benches/` 或对应 crate `benches/`，纯 Rust 零 C 计时）**：
   - **`wasmi::Module` 加载基准**：以编译后的代表性控制面插件（如 `router-core.wasm`）为固定输入，预热后采样 `N >= 100` 次，分别记录冷字节码编译（`Module::new`）与热实例池借出（`StorePool`）的 **p50 / p95 / p99**；
   - **流式代理附加开销基准（同机配对差分 Paired Differential）**：在同一进程内使用本地回环 Fake SSE 上游，在每个采样周期交替测量直连耗时 $T_{\text{direct}}$ 与经 `zenpied` + Wasm 路由 + `BodyHandle` 直通耗时 $T_{\text{proxied}}$，计算配对差值中位数与分位数 $\Delta T = T_{\text{proxied}} - T_{\text{direct}}$，抵消 OS 网络栈与 Runner 基础主频波动；
   - **门禁判据**：在参考基线硬件（Apple Silicon M 系开发机 / 固定规格基准机）上以 `--release` 实测并归档报告，要求 `Module::new` **p95 `< 5 ms`**、流式代理附加 $\Delta T$ **p95 `< 1 ms`**；共享 CI Runner 执行快速基准冒烟并上传 JSON 结果至 Artifact，仅对相对历史基线严重退化（如 `> 3x`）或内存突破上限执行告警拦截。

---

## 4. BDD 立场与零 C 依赖实测评估

### 4.1 明确结论

**现阶段不引入 `cucumber` / Gherkin 外部框架；`zenpie-e2e` 统一采用纯 Rust 强类型 `World` + `Given / When / Then` 方法编排风格**（直接运行于标准 `cargo test` / `libtest` 之上），并在 `World` 抽象层预留未来零重写接入 Gherkin 的接缝。

### 4.2 实测依据：对零 C 红线与 `cargo deny` 的真实影响

2026-12-07 在 `rustc 1.100.1`（Apple Silicon macOS）上对最新稳定版 **`cucumber = "0.23.0"`**（默认 `macros` 特性）执行独立依赖树与许可证探针实测，结果如下：

1. **零 C 编译红线（[ADR-0012](../adr/0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md)）**：
   - `cucumber 0.23.0` 全树解析出 **130 个传递依赖包**（含 `gherkin 0.16.0`、`cucumber-codegen 0.23.0`、`cucumber-expressions 0.5.0`、`inventory 0.3.25` 等）；
   - 实测全树**不引入** `cc`、`cmake`、`bindgen`，也**不包含** [`deny.toml`](../../deny.toml) 封禁的 9 个 C 源码 crate（`ring`、`aws-lc-sys`、`openssl-sys`、`libz-sys` 等），本身不会破坏 `CC=/bin/false` 零 C 构建。
2. **`cargo deny` 与工作区依赖卫生实测（存在直接阻断与明显膨胀）**：
   - **许可证门禁直接失败**：`cucumber-codegen 0.23.0` 依赖 `synthez 0.4.0`、`synthez-core 0.4.0`、`synthez-codegen 0.4.0`，这三个包的唯一许可证声明为 **`BlueOak-1.0.0`**（非 `MIT OR Apache-2.0` 双许可），不在本仓 [`deny.toml`](../../deny.toml) 的 `[licenses].allow` 白名单内，引入即导致 CI `cargo deny check bans licenses sources` 报错阻断；
   - **双版本 `syn` 与编译面膨胀**：同时拉入 **`syn 2.0.119` 与 `syn 3.0.10`** 两个主版本（触发 `deny.toml` `[bans] multiple-versions = "warn"`），并额外带入 `peg`、`nom 8`、`icu_segmenter_data` / `icu_locale_fallback_data` 等约百个解析与国际化依赖，以及基于链接器段静态注册的 `inventory`。

### 4.3 工程取舍与未来接入接缝

| 评估维度 | 纯 Rust `World` + Given/When/Then（当前采用） | 引入 `cucumber` + `.feature` Gherkin（暂不采用） |
| --- | --- | --- |
| **类型与重构安全** | 步骤即普通 Rust 方法，增删 `GateOutcome` / `BusError` / `Manifest` 字段在编译期 100% 检出 | 依赖 `#[given(regex = "...")]` 字符串匹配，参数失配推迟到运行期暴露 |
| **新增依赖与 `cargo deny`** | **0 新增外部依赖**，100% 复用工作区既有纯 Rust 依赖，`cargo deny` 零改动全绿 | 新增 ~130 个包，触发 `BlueOak-1.0.0` 许可证拦截与 `syn` 2/3 双版本告警 |
| **测试运行器兼容性** | 原生 `#[test]` / `#[tokio::test]`，直接支持 `cargo test -p zenpie-e2e e2e_loader_001` 与 `cargo-nextest` | 需为每个测试目标声明 `harness = false` 编写独立 `main` 入口，与标准过滤参数割裂 |
| **非技术干系人可读性** | 通过场景目录表格（§2）+ 代码内 `given_*` / `when_*` / `then_*` 语义化方法保持高可读性 | 适合非 Rust 背景 QA 独立编写 `.feature` 文本 |

**预留的 Gherkin 接入接缝（Seam）**：
- `tests/e2e` 严格将**状态持有与底层驱动收拢在 `E2eWorld` 结构体**（如 `world.given_plugin(...)`、`world.when_boot_gate()`、`world.when_confirm_trust(...)`），禁止把零散局部变量与底层 I/O 混写进测试函数体。
- 若未来触发重评条件，只需在 `tests/e2e/` 新增 `features/*.feature`，为 `E2eWorld` 派生 `cucumber::World` 并用单行胶水宏委托给既有 `given_*` / `when_*` 方法，底层夹具与断言零重写。

**重评条件**：
1. 团队引入非 Rust 背景的产品 / QA 成员，需要直接编写或维护可执行 `.feature` 验收文本；或
2. `zenpie-plugin-test` 面向多语言插件作者发布跨语言共享的 `.feature` 标准合规套件（届时一并完成 `BlueOak-1.0.0` 许可证法务/开源合规审查或选用轻量解析器）。

---

## 5. 扩展指南（Step-by-Step 清单）

### 5.1 新增一个 E2E 场景

1. **登记/核对场景 ID**：在本文 §2 找到对应里程碑条目（若为新增验收点则按 `E2E-<DOMAIN>-<NNN>` 分配编号；若为解锁既有 `blocked` 条目，在同一 PR 内将其状态改为 `runnable` 并更新 §2.1 计数）。
2. **定位层文件**：按所属层放入 `tests/e2e/tests/<layer>_<topic>.rs`（如进程内加载器放 `inproc_loader.rs`，总线放 `inproc_bus.rs`）。
3. **按 Given/When/Then 编排**：
   - 顶部文档注释写 `/// E2E-<DOMAIN>-<NNN>: <验收摘要>`，函数名写 `e2e_<domain>_<nnn>_<behavior>`；
   - 初始化 `let mut world = E2eWorld::new("E2E-<DOMAIN>-<NNN>");`；
   - 依次调用 `given_*` 准备磁盘夹具与配置、`when_*` 触发真实流水线、对返回的结构化报告做精确断言。
4. **本地双态验证**：执行 `RUSTFLAGS="-D warnings" cargo test -p zenpie-e2e <函数前缀>`，并测试 `ZENPIE_E2E_KEEP_ARTIFACTS=1` 下诊断快照正常产出，最后跑 `npm run context:check`。

### 5.2 新增一个夹具插件

1. **声明式/清单级夹具（覆盖 Stage 0–2、信任账本、路由授权与更新比对）**：
   - 直接复用或扩展 `tests/e2e/src/fixture.rs` 中的 `PluginSpec` 构建器（链式指定 `slot`、`kind`、`activation`、`min_host_version`、`capabilities`、`ui`、`assets` 与运行期 `data` 文件），由 `world.given_plugin(spec)` 写入临时 `<plugins-dir>`。
2. **真实编译产物夹具（Stage 3+ 解锁 `wasmi` / `rust-dylib` 后）**：
   - 在 `tests/e2e/fixtures/plugins/<name>/` 下新建最小插件包（`publish = false`，仅依赖 `zenpie-plugin` 与 `zenpie-decl`）；
   - 在 `tests/e2e/src/fixture.rs` 增加受 `OnceLock` 缓存的构建辅助，编译出 `plugin.wasm`（`wasm32-unknown-unknown`）或原生动态库后拷入各场景独立的 `TempDir`，保证多场景并行互不污染。

### 5.3 新增一个本地 Fake 上游服务

1. **新建模块**：在 `tests/e2e/src/fakes/<name>.rs`（例如 `llm_sse.rs`、`search_api.rs`、`mcp_server.rs`、`github_registry.rs`）中使用工作区已有的 `axum` + `tokio::net::TcpListener::bind("127.0.0.1:0")` 启动本地服务。
2. **必备三项接口**：
   - `pub fn base_url(&self) -> String`：返回 `http://127.0.0.1:<port>` 供注入被测配置；
   - `pub fn recorded_requests(&self) -> Vec<RecordedRequest>`：记录请求路径、Header（核验鉴权/脱敏/`If-None-Match`）与载荷；
   - 确定性脚本化响应队列（如“第 1 次返回 `429` 带 `Retry-After: 1`，第 2 次返回正常 SSE 流”）。
3. **生命周期与依赖守门**：持有 `oneshot::Sender<()>` 在 `Drop` 时触发 `with_graceful_shutdown` 立即释放端口；**禁止**引入 `wiremock` / `mockito` 等未经审计的外部 mock 框架，除非先通过 `cargo deny`、`zenpie-deps-guard` 与零 C 审查。

### 5.4 新增一个测试层（如 M1 启用 `daemon` 层）

1. **校验架构依赖边**：核对 [`tests/deps/src/layers.rs`](../../tests/deps/src/layers.rs) 中 `zenpie-e2e` 的 `allows` 列表；若通过子进程驱动 `zenpied` 二进制，优先经构建产物路径拉起而非直接 `lib` 链接守护进程私有内部模块，确保 `cargo test -p zenpie-deps-guard` 全绿。
2. **封装层专属 World**：在 `tests/e2e/src/<layer>.rs` 实现该层的环境容器（如 `DaemonWorld`），统一处理随机端口就绪探活、环境变量隔离、超时强杀与失败时 stdout/stderr 转储至 `artifact.rs`。
3. **新增场景文件与解锁目录**：在 `tests/e2e/tests/<layer>_<topic>.rs` 落地真实可跑场景，同步将本文 §2 中对应场景从 `blocked` 更新为 `runnable`。
4. **更新 CI 拓扑**：按 §6 评估该层在三平台的运行耗时与系统依赖（如 Linux `xvfb`），接入 `.github/workflows/ci.yml` 并验证失败时 Artifact 上传生效。

---

## 6. CI 集成方案与分期排期

### 6.1 本 PR 已落地部分（M0 现阶段）

当前可运行的 Layer A（`inproc`）整层执行耗时 `< 1s`。若单独拆分新 GitHub Actions Job，三平台需额外冷启动 3 台 Runner 并重复编译整个依赖树（增加数分钟等待，零实际收益）。因此本 PR 在 [`.github/workflows/ci.yml`](../../.github/workflows/ci.yml) 采取**“复用三平台 `test` 矩阵缓存 + 独立具名 E2E 步骤 + 失败诊断 Artifact 自动归档”**：

1. **三平台全覆盖**：在 `ubuntu-latest`、`macos-latest`、`windows-latest` 原生矩阵上常驻执行（全局 `RUSTFLAGS: -D warnings`）。
2. **单测与 E2E 步骤物理分离（零重复编译）**：
   - `cargo clippy --workspace --all-targets`
   - `cargo test --workspace --exclude zenpie-e2e`（运行各 crate 单元/契约测试与 `zenpie-deps-guard`）
   - `cargo test -p zenpie-e2e`（独立具名步骤，注入 `ZENPIE_E2E_ARTIFACT_DIR: ${{ runner.temp }}/zenpie-e2e-artifacts`）
3. **失败诊断 Artifact 上传**：紧随其后配置 `actions/upload-artifact@v4`（`if: failure()`，`if-no-files-found: ignore`，保留 7 天），任一平台 E2E 失败时自动打包上传保留的临时工作区与 `diagnosis.json`。
4. **既有零 C 与契约门禁协同**：与 `deps`（`cargo-deny` + `zenpie-deps-guard`）、`gateway-zero-c`（`CC=/bin/false`）及 `publishable`（契约 crate 打包）并行把关。

### 6.2 后续里程碑 CI 排期（随能力落地逐步启用）

| 阶段 | CI 演进动作 | 平台与缓存策略 | 产出 Artifact |
| --- | --- | --- | --- |
| **M0 后期**<br>（`wasmi` + `gpui` 原型落地） | `gateway-zero-c` 覆盖含 `wasmi` 的网关全树；`test` 矩阵增跑无头布局快照与性能基准 `--quick` 冒烟 | 三平台共享 `Swatinem/rust-cache@v2`；Linux 安装 `gpui` 字体/Vulkan 依赖（严禁 `libssl-dev`，见 [04-cicd-ota.md §2.2](04-cicd-ota.md)） | 失败诊断包 + 基准 JSON 摘要 + M0 三平台主骨架截图 |
| **M1**<br>（`zenpied` 与发版流水线落地） | 启用 Layer B（`daemon`）与 `check-release`（发版脚本 `--self-test`）；若测试总数使单平台耗时 `> 60s`，引入 `cargo-nextest` 并补齐 `windows-11-arm` | 构建一次 `zenpied` 二进制直接供 `daemon_*.rs` 复用，避免重复 link | 失败时附带 `zenpied` 双平面日志与请求录制快照 |
| **M2–M3**<br>（桌面端 + 6 Agent + 双进程 OTA） | 启用 Layer C 图形冒烟（Linux `xvfb-run`、macOS/Windows 原生会话）与 Layer E 三平台双二进制跨进程 OTA 替换冒烟 | 常规无关文档/后端微调按路径过滤加速，更新器/桌面端变更 PR、`main` 与 `[release]` 全量必跑 | 三平台界面截图 + OTA 替换器脚本/helper 执行日志 |

---

## 7. PR 真实验证证据格式规范

对齐 [CONTRIBUTING.md §5](../../CONTRIBUTING.md)“提交代码 PR 必须附带真实运行的验证证据”，所有新增/修改功能或 E2E 场景的 PR，其描述中的 `## 验证证据` 章节须遵循以下可复核格式（**严禁编造输出，未在本地执行或工具缺失项必须如实标注**）：

````markdown
## 验证证据

**本地验证环境**：`<OS 与架构，如 macOS arm64>` · `<rustc --version 输出>`

1. **格式与静态检查**：
   - `cargo fmt --all --check` → `<通过 / 退出码 0>`
   - `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets` → `<通过，0 warnings>`
2. **E2E 场景与全工作区测试**：
   - `cargo test -p zenpie-e2e` → `<贴出真实 test result 行与本次涉及的 E2E-* 场景名>`
   - `cargo test --workspace` → `<贴出真实总通过数与 0 failed 摘要>`
3. **零 C 依赖与架构分层守门**：
   - `cargo test -p zenpie-deps-guard` → `<贴出真实 test result 行>`
   - `CC=/bin/false CXX=/bin/false cargo build -p zenpied -p zenpie-host -p zenpie-core` → `<Finished ... 退出码 0>`
   - `cargo deny check` → `<贴出本地输出摘要；若本地未安装则明确写“本地未安装 cargo-deny（未本地验证），以 PR CI deps 作业结果为准”>`
4. **文档与索引一致性**：
   - `npm run context:check` → `<docstrata check：N 条 ADR，没有问题>`
5. **跨平台 CI 实跑核验**：
   - `<说明哪些平台（如 ubuntu-latest / windows-latest）本地未覆盖，附上 PR CI checks 全绿链接或实际状态>`
````
