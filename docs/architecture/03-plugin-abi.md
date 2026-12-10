# zenpie 插件 ABI 契约与运行时加载器规范

> 状态：v1.0 定版（2026-12-08，`api` / `abi` / `decl` 冻结于 `1.0`，见 §8.1；Track B 移出 `1.0` 范围见 [ADR-0006](../adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md)，`0.1` 退役见 [ADR-0011](../adr/0011-Version-contract-crates-at-1-0-and-retire-ABI-0-1.md)）。
> 配套文档：总体架构见 [01-architecture.md](01-architecture.md)，Core Wasm 二进制协议见 [core-wasm-abi.md](../specs/core-wasm-abi.md)，索引发现与更新决策见 [ADR-0013](../adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)，端到端测试见 [06-e2e-testing.md](06-e2e-testing.md)，其余架构与 ADR 索引见 [docs/INDEX.md](../INDEX.md)。
> 适用范围：定义 `zenpie-abi`、`zenpie-plugin`、`zenpie-host`、`zenpie-agent` 与 `zenpie-plugin-test` 的契约边界、打包分发格式、能力隔离规则与加载器生命周期。

---

## 1. 设计原则与运行时边界

zenpie 采用“薄宿主安全原语 + 微内核插件底座”结构（[ADR-0018](../adr/0018-Decouple-MCP-and-Skills-hubs-into-standalone-plu.md)）：核心宿主内置模型路由与四协议兜底转换，并保留 MCP / Skills 所需的加密池、白名单与落盘执行器，同时运行独立独占插件（`router`、`mcp`、`protocol`、`skills`）与多例插件（`provider`、`agent`、`middleware`、`observer`）。插件体系遵守三条硬约束：

1. **核心与宿主零 C ABI、零 C/C++ 编译依赖**：不使用 C 头文件或手写 `extern "C"` 裸指针结构体；`zenpie-core`、`zenpie-host` 与插件链路严禁引入需要 `cc` / `cmake` / NASM 的依赖（由 `deny.toml`、`tests/deps` 与 `gateway-zero-c` 守门，见 [ADR-0012](../adr/0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md)）。
2. **控制面与数据面分离**：元信息、声明式 UI（`zenpie-decl`）、配置、路由上下文、搜索参数、分配策略与 `SyncPlan` 一律以 UTF-8 JSON 字节过边界，确保字段演进不破坏二进制 ABI；流式 LLM 推理与大体积 HTTP 响应体经宿主 `BodyHandle`（`u32`）零拷贝直通。
3. **官方与社区同权**：官方插件位于独立仓库 [`ZenAppDev/zenpie-plugins`](https://github.com/ZenAppDev/zenpie-plugins)，与社区插件一样只依赖公开的 `zenpie-plugin` 与 `zenpie-decl`，没有任何内核特权通道。

### 1.1 三种插件形态对比

三种形态共用同一份 `plugin.toml` 清单与能力审批模型：

| 形态（`kind`） | 产物形式 | 运行引擎 | 跨平台与沙箱 | 适用场景与热卸载能力 |
| --- | --- | --- | --- | --- |
| `declarative` | 静态模板 / Skills / 规则文件（无代码） | 宿主静态解析 | 天然跨平台，零代码执行风险 | 纯技能包、指令片段、预设供应商模板；即时热换与完全卸载 |
| `wasm`（默认主力） | 单文件 `plugin.wasm`（Core Wasm `wasm32-unknown-unknown`） | `wasmi` 纯 Rust 解释器 + `wit/zenpie-plugin.wit` 接口真源（[ADR-0002](../adr/0002-Use-wasmi-for-pure-Rust-zero-C-Wasm-plugins.md)） | 单产物覆盖 macOS / Windows / Linux；零 C 编译、无 JIT；线性内存上限 + Fuel 计费 + 零隐式 IO | 绝大多数官方与社区插件首选；支持零重启热重载与 100% 内存卸载 |
| `rust-dylib`（Post-1.0） | 原生 `cdylib`（`.dylib` / `.dll` / `.so`） | 不在 `1.0` 基线内，见 [ADR-0006](../adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md) | 仅保留清单字段与 Stage 2 无头拦截守门 | 未来按需以独立扩展包增量引入；远端无头 `zenpied` 默认禁止 |

---

## 2. 槽位基数约束、能力总线与宿主 `KeyPool` 原语

### 2.1 槽位基数约束（`exclusive` vs `multi`）

标准槽位定义与宿主归属以 [`crates/zenpie-host/src/slot.rs`](../../crates/zenpie-host/src/slot.rs) 为准，并发基数由内核强制锁定，插件不可覆盖（WebSearch 反射为 MCP 工具由 `mcp` 承载，见 [07-websearch.md](07-websearch.md)；ABI `1.1` 新增独占 `protocol` 槽位演进见 [ADR-0010](../adr/0010-Add-exclusive-protocol-slot-with-ABI-1-1-for-MxN.md)）：

| 槽位（`slot`） | 基数（`cardinality`） | 运行宿主 | 并发与冲突规则 |
| --- | --- | --- | --- |
| `router` | `exclusive` | `zenpied` | 内置纯 Rust 路由引擎零插件可用；磁盘显式安装外部插件时优先接管，全局最多激活 1 个 |
| `mcp` | `exclusive` | `zenpied` | 内置 Streamable HTTP MCP + WebSearch Hub 零插件可用；外部插件优先接管，切换时先排空旧实例再激活新实例 |
| `protocol` | `exclusive` | `zenpied` | 内置四协议兜底转换零插件可用；外部 `1.1` 插件优先接管，全局最多激活 1 个（[ADR-0010](../adr/0010-Add-exclusive-protocol-slot-with-ABI-1-1-for-MxN.md)） |
| `skills` | `exclusive` | `zenpie-agent` | 内置本机 Skills Hub 零插件可用；外部插件优先接管，运行在桌面端本地加载器 |
| `provider` | `multi` | `zenpied` | 允许激活 `0..N` 个；单插件可注册多个 `provider_id` |
| `agent` | `multi` | `zenpie-agent` | 允许激活 `0..N` 个；一 Agent 一插件，注册唯一 `agent_id` |
| `middleware` | `multi` | `zenpied` | 允许激活 `0..N` 个；按用户配置顺序编排执行链 |
| `observer` | `multi` | `zenpied` | 允许激活 `0..N` 个；只读订阅事件与账本流 |

- **独占冲突守门**：持久化配置中同一 `exclusive` 槽位出现超过 1 个 `active` 插件时，Stage 2 直接拒绝启动该槽位并返回 `exclusive_slot_conflict`，等待用户显式指定唯一生效项。
- **多例标识冲突守门**：同一 `multi` 槽位下若两个插件注册了重复的实体 ID（如 `provider_id` 或 `agent_id`），后加载者注册失败并记录诊断错误，不影响已有插件运行。

### 2.2 能力槽位总线（Capability Slot Bus & `use_slots`）

插件之间禁止直接链接或跨库取函数指针，所有跨插件调用必须经宿主总线 `bus-invoke(slot, method, payload)`：

1. **白名单授权**：宿主在派发前校验调用方 `plugin.toml` 的 `[capabilities].use_slots`（例如 `mcp-hub` 声明 `use_slots = ["skills"]` 才可暴露渐进 Skills 工具）；未声明槽位一律返回 `ErrorCode::CapabilityDenied`。
2. **后端透明互通**：总线只认逻辑槽位与 JSON 载荷，调用方不感知目标插件的运行形态。
3. **防循环与超时透传**：宿主维护调用栈与剩余预算——检测到环路（如 `A -> B -> A`）或超过最大跳数（默认 `8`）时立即中止并返回 `ErrorCode::InvalidInput`；上游剩余超时逐跳透传，避免级联阻塞。

### 2.3 宿主通用 `KeyPool` 多凭据调度原语

宿主通过 `keypool-acquire` / `keypool-report` 提供统一的多凭据调度能力，避免供应商与搜索插件重复实现轮询与退避：

- **双层调度组合**：支持「跨源回退」与「单源多 API Key 池」两层独立策略组合。
- **内置调度策略**：
  - `random`：在健康 Key 集合内均匀或按权重随机抽取。
  - `round_robin`：无锁原子游标轮询（支持为单 Key 配置整数权重）。
  - `failover`：严格按优先级从高到低挑选首个健康 Key，仅在故障或冷却时顺延下一个。
- **自动冷却与健康状态机**：
  - `Healthy` → 插件回报 `429` / 额度耗尽 / `5xx` / 超时 → 进入 `Cooldown`（优先采用上游 `Retry-After`，否则按 `15s → 30s → 60s → 300s` 指数退避）。
  - 冷却到期后进入 `HalfOpen` 放行单次探活请求：成功回到 `Healthy`，失败继续退避。
  - 插件回报 `401` / `403`（凭证失效）→ 立即标为 `Invalid` 并从池中摘除，直至用户在 UI 修改或手工测活通过。
- **凭证保护**：所有 API Key 密文由宿主纯 Rust `aes-gcm` + `hkdf` 管理；宿主日志与观测事件流对当前活跃池中的明文 Key 自动做内存级脱敏打码。

---

## 3. Track A：纯 Rust WebAssembly 运行时契约（`wasmi` + Core Wasm）

依据 [ADR-0002](../adr/0002-Use-wasmi-for-pure-Rust-zero-C-Wasm-plugins.md) 与 [ADR-0003](../adr/0003-Use-a-JSON-field-named-Core-Wasm-ABI-instead-of.md)，默认插件运行时采用 100% 纯 Rust 的 `wasmi` 解释器执行 Core Wasm（`wasm32-unknown-unknown`）：

- **零 C 编译与无 JIT**：不依赖 `cc` / `cmake` 或 Cranelift JIT，macOS Hardened Runtime 公证无需 `com.apple.security.cs.allow-jit`。
- **内存字节码共享**：`wasmi::Module::new` 在毫秒级编译为紧凑寄存器字节码并常驻 `Arc<wasmi::Module>`，由 `StorePool` 复用，不维护与 CPU / 引擎版本绑定的 `.cwasm` 磁盘缓存。
- **强沙箱与异步挂起**：插件默认无任何文件系统、网络、环境变量或 WASI 权限；宿主启用 `Config::consume_fuel(true)` 与 `ResourceLimiter`（默认线性内存上限 `64 MiB`），经 `Func::call_resumable` 在插件调用 `http-send` / `bus-invoke` / `sleep-ms` 时挂起 Wasm 栈，待宿主 `tokio` 异步完成后恢复执行。

### 3.1 WIT 接口契约（`wit/zenpie-plugin.wit`）

语言无关的接口真源位于 [`wit/zenpie-plugin.wit`](../../wit/zenpie-plugin.wit)（当前为 `package zenpie:plugin@1.1.0;`，`1.2.0` 提案见 [local-detect-scope.md](../specs/local-detect-scope.md)），对应的 Core Wasm 函数名与签名常量表维护在 [`crates/zenpie-abi/src/core.rs`](../../crates/zenpie-abi/src/core.rs) 并由 [`crates/zenpie-abi/tests/core_table.rs`](../../crates/zenpie-abi/tests/core_table.rs) 通过 `wit-parser` 强制对齐。完整线性内存编码、收件箱机制与提前返回协议见 [core-wasm-abi.md](../specs/core-wasm-abi.md)。

接口层必须遵守以下非代码不变量：

- **载荷边界**：所有控制面参数与返回值走 UTF-8 `json-bytes`，接收方忽略未知字段以支持 `1.x` 字段追加；流式大载荷走 `body-handle` / `body-writer-handle`（`u32`）。
- **World 分层**：
  - `gateway-base`（`import host`、`export ui-decl`）承载 5 类网关插件：`provider-plugin`、`router-plugin`、`mcp-hub-plugin`、`middleware-plugin`、`observer-plugin`。
  - `local-base`（在 `gateway-base` 基础上追加只读 `import host-local-probe`）承载运行在 `zenpie-agent` 的 2 类本地插件：`skills-hub-plugin`、`agent-plugin`。远端无头 `zenpied` 永不挂载 `host-local-probe`。
  - `1.2` 起 `middleware-plugin` 在 `gateway-base` 之外再导入 `host-detect`（本机识别模型，只返回位置、类别和分数），其他 world 不导入它。
- **宿主导入守门**：`http-send` 强制校验 `http_allow_hosts`、系统代理与凭据脱敏；`bus-invoke` 强制校验 `use_slots`；`storage-*` 仅在 `capabilities.storage = true` 时开放；`host-local-probe` 只读且受 `agent_paths` 与 `probe_binaries` 白名单约束；`host-detect` 仅在 `capabilities.local_models` 含 `"text-detect"` 时开放。

### 3.2 `BodyHandle` 零拷贝流式直通语义

- 宿主为每次调用维护独立句柄表（默认上限 `64` 个活跃句柄）。
- **直通路径（零拷贝）**：`provider` 或 `middleware` 不改写响应体时，直接将 `http-send` 返回的 `body-handle` 放回 `http-response`，宿主直接把底层 `reqwest` 字节流桥接到 `axum` 响应，数据帧不进入 Wasm 线性内存。
- **改写路径（流式管道）**：需要改写 SSE 或响应体时，插件调用 `body-new-pipe` 获取 `(body-handle, body-writer-handle)`，先通过 `zenpie:abi@1.0#return` 交出响应头，再逐块 `body-read-chunk` / `body-write-chunk` 流式变换，最后调用 `body-finish`。
- **防泄漏兜底**：调用作用域结束、超时打断或发生 Wasm Trap 时，宿主自动回收该次调用创建的全部未释放句柄。

### 3.3 `provider.quota` 归一化配额契约与双凭据模型

宿主管理面通过 `GET /api/v1/providers/quota` 按需并发查询所有已激活的 `provider` 插件，并兼容两种凭据模型：

1. **同凭据 / OAuth 直查（默认）**：直接复用该 `provider-id` 对应的推理 KeyPool（宿主默认传入 `cred = {"pool": "<provider-id>"}`）或插件隔离存储中的 OAuth Token，无需用户额外配置管理 Key。
2. **独立管理 Key 池**：推理 KeyPool 与管理 KeyPool 物理隔离的供应商，在 `list-providers` 中声明 `quota_pool: "<pool-name>"`（不支持配额查询的供应商声明 `quota_supported: false` 跳过）。未配置管理 Key 时宿主归类为 `unconfigured`，不影响推理链路。

**归一化返回 JSON 语义**：

- 返回单个 UTF-8 JSON 对象，所有字段均可选，接收方忽略未知字段；额外字段保留在宿主响应的 `raw` 中供诊断。
- **通用元信息**：`plan`（与 `provider_id` 等价兼容）、`label`、`tier`、`unit`、`account_status`、`healthy`、`warning`、`expires_at`。
- **订阅 / 滚动周期模型**：填充 `windows[]`（每项含 `name`、`used`、`limit`、`usage_percent` 范围 `0.0..=100.0`、`resets_at`、`remaining_resets`；仅已知上限时 `used` / `usage_percent` 可空；窗口可覆盖外层 `unit` 或设 `aside: true` 标记附属额度）。
- **按量余额模型**：填充 `currency`、`balance`（允许负值表示透支）、`display`，可选 `top_up` / `bonus`。订阅窗口与按量余额可并存。

**宿主错误分类与单供应商隔离**：

- `unsupported` → `status = "unsupported"`（桌面端默认隐藏）。
- `invalid-input` / `needs-reauth` / `auth-expired`（或插件自定义的 `not-found` / `unconfigured` 语义，以及明确提示缺少 Key 的鉴权错误）→ `status = "unconfigured"`，展示已脱敏的配置提示。
- 其余上游失败、超时、无效凭据或插件 Trap → `status = "error"`，经宿主 `KeyPool` 与凭据词法双层脱敏后单条目隔离上报，不影响其他供应商查询。

---

## 4. Track B：纯 Rust 稳定 ABI 动态库契约（Post-1.0）

Track B（`rust-dylib` / `abi_stable` + `async_ffi`）已移出 `1.0` ABI 契约范围，仅保留 `plugin.toml` 的 `kind = "rust-dylib"` 与 Stage 2 无头拦截守门，详见 [ADR-0006](../adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md)。

---

## 5. 插件作者 SDK（`zenpie-plugin`）

`zenpie-plugin`（`1.0.0`）提供零 `unsafe` 样板的 Core Wasm 插件编写接口，完整 API 与宏定义见 [`crates/zenpie-plugin/src/lib.rs`](../../crates/zenpie-plugin/src/lib.rs) 与 [`crates/zenpie-plugin/src/guest.rs`](../../crates/zenpie-plugin/src/guest.rs)：

- `abi_section!(...)`：在 `wasm32` 目标下写入 `zenpie:abi` 自定义段，声明插件实现的 world 列表与 `SDK_ID`。
- `export!(iface, function, handler)`：将 `fn(Value) -> Option<Value>` 导出为 `zenpie:plugin/<iface>@1.0.0#<function>`；在非 `wasm32` 目标下同样校验处理函数签名，便于本地单测。
- `result` / `unwrap_result` / `PluginError`：统一封装 `{"ok"}` / `{"err"}` 信封与 WIT 错误码。
- `guest::host`：在 `wasm32` 目标下封装全部宿主导入（HTTP、BodyHandle、KeyPool、总线、隔离存储与本地只读探测）。

构建跨平台 Core Wasm 产物命令：

```sh
cargo build --target wasm32-unknown-unknown --release
```

---

## 6. 插件打包、GitHub 仓库分发与 `plugin.toml` 清单规范

### 6.1 插件包目录与 `.zenpie-plugin` 归档格式

`.zenpie-plugin` 是标准 `.tar.gz` 归档，由 `zenpied plugins pack <dir>` 使用纯 Rust `tar` + `flate2`（`miniz_oxide` / `zlib-rs` 后端）打包与解压，实现见 [`crates/zenpie-host/src/package.rs`](../../crates/zenpie-host/src/package.rs)。

解压安全守门（强制执行）：

- 拒绝包含 `..`、绝对路径、盘符前缀或越界符号链接的归档条目。
- 限制解压后总文件数（默认 `<= 512`）与总解压体积（默认 `<= 64 MiB`），防止压缩炸弹。

无论源仓库如何分目录组织，宿主安装后一律按全局唯一 `id` 平铺解压到 `<plugins-dir>/<id>/`：

- `plugin.toml`（必选）：静态清单，Stage 0 只读此文件，不执行任何代码。
- `icon.svg`（可选）：静态图标，上限 `32 KB`，经 `usvg` 清洗去除脚本与外链。
- `plugin.wasm`（`kind = "wasm"` 必选）：跨平台 Core Wasm 产物。
- `assets/`（可选）：声明包或混合包附带的静态模板、Skills 或规则文件。
- `data/`（运行期按需创建）：隔离 KV 存储目录，仅当 `capabilities.storage = true` 时开放。

> **`mem.*` 易失内存键约定**：当 `capabilities.storage = true` 时，键名以 `mem.` 开头的 `storage-read` / `storage-write` / `storage-delete` 调用直接读写宿主进程内存中的插件隔离键值表，绝不落盘至 `data/`；同一插件的多个并发 Wasm 实例实时共享该内存表且不受闲置实例回收影响，在宿主进程退出、插件停用（`deactivate`）或热重载切换（`reload`）时自动清空。`mem.*` 键同样遵守 1–128 字节 `[A-Za-z0-9._-]` 键名校验与宿主单插件内存配额上限（其中以 `\x00ZPCAS01` + 8 字节小端版本号封装的值按原子比较并交换写入，版本失配返回 `state-mismatch`）。

### 6.2 GitHub 仓库分发、索引自发现与无密钥签名信任模型

索引自发现、来源绑定校验与权限 Diff 热更新决策见 [ADR-0013](../adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)，实现以 [`crates/zenpie-host/src/discovery.rs`](../../crates/zenpie-host/src/discovery.rs) 为准。

zenpie 采用去中心化的 GitHub 仓库分发模式，官方与社区走同一套安装链路：

1. **官方插件集合仓库**：[`ZenAppDev/zenpie-plugins`](https://github.com/ZenAppDev/zenpie-plugins) 按 `core/`、`providers/`、`agents/` 分目录维护插件，并通过根目录 `registry.json` 的 `path` 字段把全局 `id` 映射到源码子目录与 Release 包。
2. **任意社区来源**：支持任意 GitHub 仓库（读取 `registry.json`、Release `.zenpie-plugin` 资产或仓库根目录 `plugin.toml`）、本地 `.zenpie-plugin` 包，以及开发者本地目录 `--dev <dir>`。
3. **无密钥签名透明信任模型**：不引入非对称密钥签名或中心化证书链，安全边界由三要素构成：
   - **可追溯来源**：固定记录来源 GitHub 仓库 URL 与 Release Tag。
   - **内容摘要校验**：安装与每次加载均核验整包确定性 SHA-256。
   - **权限清单人工确认**：桌面端通过系统级原生对话框列出 `(id, version, source, sha256, kind, capabilities)`，用户确认后写入本地信任账本。凡发生 **SHA-256 变化**、**能力范围扩大**（新增域名、总线槽位、存储、只读路径或本机模型）或 **`kind` 升级为 `rust-dylib`**，均自动降级为 `PendingConfirmation`，必须重新确认后方可执行。

### 6.3 `plugin.toml` 清单规范

完整的字段定义、类型、格式校验（如 `id` 字符集、长度上限、`repository` HTTPS 约束）以 [`crates/zenpie-host/src/manifest.rs`](../../crates/zenpie-host/src/manifest.rs) 为准，完整可解析样例见 [`crates/zenpie-host/tests/manifest.rs`](../../crates/zenpie-host/tests/manifest.rs)。清单必须满足以下契约不变量：

- **版本兼容**：`schema_version` 固定为 `1`；`abi_version` 与可选的 `decl_version` 仅支持 `1.x`（预发布 `0.1` 已退役，见 [ADR-0011](../adr/0011-Version-contract-crates-at-1-0-and-retire-ABI-0-1.md)）。
- **模块与基数一致**：`[[modules]]` 至少包含 1 项，模块名在插件内唯一，且 `cardinality` 必须与槽位内置基数一致（不得伪报）。
- **导航槽位限制**：`[ui].nav_slot = "capability"` 仅允许独占槽位使用；多例插件（如 `provider`、`agent`）必须设为 `"none"`，由宿主统一聚合展示。
- **最小权限默认拒绝**：`[capabilities]` 缺省全为空 / `false`，未声明能力一律拒绝；`storage = true` 同时开放持久化 `data/` 与进程内存易失 `mem.*` KV；`agent_paths` 与 `probe_binaries` 仅允许 `skills` / `agent` 本地槽位声明；`local_models`（`1.2` 起，取值 `"text-detect"`）仅允许 `middleware` 槽位声明。
- **provider 内网能力需要宿主 v0.4.3+**：`allow_private_network = true` 仅允许纯 provider 插件声明，放行白名单目标的 RFC1918 私网与 IPv6 ULA（包括 DNS 解析结果）；回环、链路本地、CGNAT 与云元数据地址仍拒绝。旧宿主会忽略该字段，因此依赖此能力的插件必须将 `min_host_version` 设为 `0.4.3` 或更高版本。
- **资源期望受宿主钳制**：`[limits]`（`max_memory_mb`、`call_timeout_ms`、`idle_reclaim_secs`）仅作期望值，运行期受宿主硬上限钳制。

---

## 7. 7 阶段加载器生命周期（`zenpie-host::loader`）

加载器实现以 [`crates/zenpie-host/src/loader.rs`](../../crates/zenpie-host/src/loader.rs) 为主入口，严格按以下 7 个阶段执行：

### Stage 0 / 1：静态扫描与确定性摘要

- 宿主扫描 `<plugins-dir>`，只读取 `plugin.toml` 并校验必需文件存在性，绝不执行任何插件代码。
- 按规范排序计算 `plugin.toml` + `plugin.wasm` + `assets/` 的确定性联合 SHA-256，确保大量未激活插件不拖慢启动。

### Stage 2：权限、哈希、策略与独占基数守门

- 校验 `schema_version`、`abi_version`、`decl_version` 与宿主兼容矩阵。
- 校验宿主策略：远端无头 `zenpied` 默认 `--allow-dylib-plugins=false`，直接拒绝 `rust-dylib`。
- 校验槽位基数：同一 `exclusive` 槽位检测到多个 `active` 标记时立即报 `exclusive_slot_conflict` 并保持未激活态。
- 比对本地信任账本 `(id, version, source, sha256, kind, capabilities)`：首次安装、哈希变更、权限扩张或 `kind` 升级均停在 `PendingConfirmation`，等待原生对话框或 CLI `zenpied plugins confirm` 放行。

### Stage 3：懒加载准备与字节码缓存

- **懒加载待命（`Dormant`）**：`activation = "lazy"` 的插件在启动期只注册元数据与路由/菜单声明，不分配运行时内存；首次命中时经 single-flight 锁触发实例化，防止并发重复初始化。
- **Wasm 内存字节码共享**：首次加载调用 `wasmi::Module::new` 编译为紧凑寄存器字节码并常驻 `Arc<wasmi::Module>` 供 `StorePool` 复用，无需跨版本 `.cwasm` 磁盘缓存。
- （Post-1.0 `rust-dylib` 若启用，须复制到独立 inode 路径后再加载以规避 macOS 签名失效与 Windows 文件锁，见 [ADR-0006](../adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md)。）

### Stage 4：模块核验与实例化

- 校验 `zenpie:abi` 自定义段（`abi`、`wit`、`worlds`）及导入白名单，拒绝任何 WASI / `wasm-bindgen` / 未知模块导入（详见 [core-wasm-abi.md §2–§3](../specs/core-wasm-abi.md)）。
- 构造带 `ResourceLimiter`（默认线性内存上限 `64 MiB`、表大小上限）与 `Config::consume_fuel(true)` 的 `StorePool` 实例池，经 `Func::call_resumable` 桥接异步宿主调用；world 内的导入全部链接，具体能力授权在调用期按 `[capabilities]` 逐次判定（[core-wasm-abi.md §7](../specs/core-wasm-abi.md)）。
- **声明一致性核验**：实例化后立即核对插件实际导出接口与 `plugin.toml` 的 `[[modules]]`，不匹配则拒绝上线。

### Stage 5：隔离执行与闲置回收

- 每次 `http-send`（核验 `http_allow_hosts` 与非私有 IP 策略；仅用户确认 `allow_private_network = true` 的纯 provider 插件可使用额外放行 RFC1918/ULA 的独立客户端，DNS 解析结果使用同一判断，回环和链路本地地址仍拒绝）、`bus-invoke`（核验 `use_slots`）、`storage-*`（核验 `storage = true` 与键名约束）、`host-local-probe`（核验规范化真实路径位于 `agent_paths` 白名单内，防符号链接逃逸）及 `host-detect`（核验 `local_models`，等待时间受剩余调用时间钳制）均在宿主侧强制守门。`--dev-allow-private-network` 是显式开发例外：不再单独确认内网能力，并允许所有插件访问 HTTP、回环和链路本地地址，不得用于生产。
- 每次调用同时受 Fuel 指令预算与宿主 `tokio::time::timeout` 约束，指令耗尽在解释器边界安全中止。
- **闲置回收**：`lazy` 插件连续 `idle_reclaim_secs` 无调用后自动释放 `StorePool` 实例（及 `mcp-hub` 懒启动的 stdio 子进程），保留内存中的 `Arc<wasmi::Module>` 以便下次瞬时恢复。

### Stage 6：无停机热重载与排空退役

- 触发 `reload`、升级或独占槽位切换时，加载器先在旁路为新版本（`gen + 1`）完整走完 Stage 1–4；任一步失败都不影响现有流量。
- 就绪后通过 `ArcSwap` 原子切换路由指针，新请求落入 `gen + 1`，旧代 `gen` 按在途请求计数等待排空（带排空上限超时）。
- 排空归零后直接 `drop` 旧代 `StorePool` 与 `Module`，100% 回收内存与句柄（Post-1.0 `rust-dylib` 若启用，析构实例但不调用 `dlclose` / `FreeLibrary`）。

### Stage 7：单插件初始化崩溃探针与 3 次全局安全模式

- **单插件崩溃探针隔离**：加载前宿主原子写入 `<state-dir>/loading-probe.json`（含 `plugin_id`、`version`、`sha256`、`timestamp`）并 `fsync`，实例化成功后立即删除。若初始化期间进程异常中止，下次启动检测到残留探针即自动将该 `(plugin_id, sha256)` 标为 `Quarantined` 并跳过加载。
- **3 次 / 60 秒全局安全模式（Safe Mode）**：宿主维护启动时间戳滚动窗口；60 秒内连续发生 3 次非正常退出时，下次启动自动进入全局 Safe Mode——跳过全部第三方插件，仅保留最小管理面、桌面端插件中心与 `zenpied safe-mode status|clear` 修复入口，由用户处理问题插件后手工退出。

---

## 8. ABI 版本演进与一致性测试（`zenpie-plugin-test`）

### 8.1 三维独立版本演进与 `1.0` 冻结约定

| 版本维度 | 控制范围 | 兼容演进策略 |
| --- | --- | --- |
| `schema_version` | `plugin.toml` 与 `registry.json` 格式 | 整数递增；未知可选字段忽略并告警，不破坏旧清单 |
| `abi_version` | `wit/zenpie-plugin.wit` 与 Core Wasm JSON ABI（[core-wasm-abi.md](../specs/core-wasm-abi.md)） | `1.0` 覆盖 Track A Core Wasm + `declarative`（[ADR-0006](../adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md)），按 SemVer 演进：次版本只允许新增可选接口/方法与 record 尾部可选字段，删改已有签名必须升主版本 |
| `decl_version` | `zenpie-decl` 声明式 UI、类型化配置/动作/状态 Schema（`1.1` 见 [`crates/zenpie-decl/src/schema.rs`](../../crates/zenpie-decl/src/schema.rs)）与 `SyncPlan` JSON | 经 JSON 过边界，`1.1`（`DECL_SCHEMA_VERSION = "1.1"`）以加法方式新增 `ConfigSchema`、`ActionSpec`、`StatusView` 且向后兼容 `1.0`；公开枚举均带 `#[non_exhaustive]`，未知字段/节点自动降级 |

- **契约 crate 独立 `1.0.0` 发版与 `0.1` 退役**（[ADR-0011](../adr/0011-Version-contract-crates-at-1-0-and-retire-ABI-0-1.md)）：`zenpie-abi`、`zenpie-decl`、`zenpie-api`、`zenpie-plugin`、`zenpie-plugin-test` 独立维护 `1.0.0` 版本号，不跟随宿主工作区版本；`zenpie-abi` 保持 `#![forbid(unsafe_code)]`；预发布 `0.1` 兼容代已退役，宿主通过 `GENERATIONS` 支持后续 `1.x` 次版本（如 `1.1` 见 [ADR-0010](../adr/0010-Add-exclusive-protocol-slot-with-ABI-1-1-for-MxN.md)，`1.2` 新增 `host-detect` 见 [ADR-0017](../adr/0017-Redact-then-restore-with-host-local-detection.md)）向下兼容。
- **Rust 结构体演进约定（`1.x` 源码兼容）**：契约 crate 的公开结构体全部实现 `Default`，`1.x` 只追加带 `#[serde(default)]` 的字段，不删除、不改名、不改类型；下游构造结构体时统一写 `..Default::default()`，对 `#[non_exhaustive]` 枚举保留通配分支。

### 8.2 插件一致性测试套件（`zenpie-plugin-test`）

独立发布的 [`crates/zenpie-plugin-test/src/lib.rs`](../../crates/zenpie-plugin-test/src/lib.rs) 提供零宿主内部依赖的 `FakeHost` 与 7 项标准合规套件，供官方与社区插件仓库在 CI 中复用：

1. **清单与导出一致性校验**：验证 `plugin.toml` 的 `[[modules]]`、`slot`、`cardinality`、`[ui].nav_slot` 与插件实际注册模块一致。
2. **越权能力拦截测试**：在 `FakeHost` 中关闭某项能力（如移除 `http_allow_hosts` 域名或 `use_slots` 槽位），断言插件正确处理 `CapabilityDenied` 而不 panic 或死循环。
3. **独占槽位互斥测试**：校验双独占插件并存激活时返回 `exclusive_slot_conflict`，且原子切换不丢失在途请求。
4. **错误与 Panic 边界围栏测试**：注入畸形 JSON、上游超时或主动 panic，断言 Wasm Trap 与异常均转为 `PluginError`，不击穿宿主进程。
5. **流式 `BodyHandle` 泄漏与取消测试**：在流式中途取消或报错，断言所有申请的 `BodyHandle` / `BodyWriterHandle` 在调用结束后计数归零。
6. **声明式 UI 与图标规范快照测试（`dump_decl`）**：调用 `describe` / `render_view` 生成 `insta` 快照，校验单页节点数 `<= 300`、树深度 `<= 6`、`icon.svg <= 32 KB` 且无脚本标签，可配合 `tools/zenpie-preview` 离线预览。
7. **双宿主同构回归测试（`1.0` 基线）**：同一份 `plugin.wasm` / `declarative` 夹具在 `FakeHost` 与真实 `zenpie-host` Core Wasm 运行时上执行，确保权限拦截、错误码、槽位互斥与降级语义一致（Post-1.0 Track B 双产物回归见 [ADR-0006](../adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md)）。
