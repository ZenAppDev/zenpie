# ZenPie 插件 ABI 契约、Core Wasm 二进制协议与加载器规范

> 状态：ABI `1.2`（当前代 `1.2`，向下兼容 `1.1` 与 `1.0`；预发布 `0.1` 已退役，见 [ADR-0011](../adr/0011-Version-contract-crates-at-1-0-and-retire-ABI-0-1.md)；Track B 移出 `1.0` 范围见 [ADR-0006](../adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md)）。
> 配套文档：[01-architecture.md](01-architecture.md)、[06-e2e-testing.md](06-e2e-testing.md)、[14-protocol-translation.md](14-protocol-translation.md)、[ADR-0002](../adr/0002-Use-wasmi-for-pure-Rust-zero-C-Wasm-plugins.md)、[ADR-0003](../adr/0003-Use-a-JSON-field-named-Core-Wasm-ABI-instead-of.md)、[ADR-0013](../adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)。
> 适用范围：定义 `zenpie-abi`、`zenpie-plugin`（含 `testing` 合规测试特性）、`zenpie-host` 与 `zenpie-agent` 的契约边界、9 类槽位、Core Wasm `1.2` 调用约定、打包分发格式与 7 阶段加载器生命周期。

---

## 1. 设计原则与三种插件形态

ZenPie 采用“薄宿主安全原语 + 独立插件”架构（[ADR-0023](../adr/0023-Pluginize-gateway-routing-and-protocol-codecs-wi.md)）：宿主仅保留动态协议路由表、同协议零拷贝透传、`{provider}/{model}` 直连、多密钥轮换、权限校验、配置落盘执行器与技能安全审阅原语；`router`、`protocol`、`mcp`、`skills` 四类核心独占槽位均不保留宿主内置业务回退，统一通过公开 ABI 运行独立插件。

1. **核心、宿主与网关库零 C 编译**：不使用 C 头文件或手写 `extern "C"` 裸指针结构体；`zenpie-core`、`zenpie-host`、`zenpie-gateway` 与插件链路不引入 `cc` / `cmake` / NASM 依赖（由 `deny.toml`、`tests/deps` 与 `gateway-zero-c` 守门，见 [ADR-0021](../adr/0021-Use-CPUI-with-zero-C-guard.md)）。
2. **控制面与数据面分离**：元信息、声明式 UI（`zenpie-decl`）、配置、路由上下文、搜索参数、分配策略与 `SyncPlan` 一律以 UTF-8 JSON 字节过边界，字段演进不破坏二进制 ABI；流式 LLM 推理与大体积 HTTP 响应体经宿主 `BodyHandle`（`u32`）零拷贝直通。
3. **官方与社区同权**：官方插件位于独立仓库 [`ZenAppDev/zenpie-plugins`](https://github.com/ZenAppDev/zenpie-plugins)，与社区插件一样只依赖公开的 `zenpie-plugin` 与 `zenpie-decl`，无内核特权通道。

三种插件形态共用同一份 `plugin.toml` 清单与权限确认模型：

| 形态（`kind`） | 产物形式 | 运行引擎 | 沙箱与生命周期 |
| --- | --- | --- | --- |
| `declarative` | 静态模板 / 技能 / 规则文件（无代码） | 宿主静态解析 | 跨平台，零代码执行，即时热换与卸载 |
| `wasm`（默认主力） | 单文件 `plugin.wasm`（`wasm32-unknown-unknown`） | `wasmi` 纯 Rust 解释器 + [`wit/zenpie-plugin.wit`](../../wit/zenpie-plugin.wit) 真源（[ADR-0002](../adr/0002-Use-wasmi-for-pure-Rust-zero-C-Wasm-plugins.md)） | 单产物跨全平台；零 C 编译、无 JIT；线性内存上限 + Fuel 分片 + 零隐式 IO；支持零重启重载与内存完整回收 |
| `rust-dylib`（Post-1.0） | 原生 `cdylib`（`.dylib` / `.dll` / `.so`） | 移出 `1.0` 基线（[ADR-0006](../adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md)） | 仅保留清单字段与 Stage 2 无头拦截；无头 `zenpie serve` 默认拒绝 |

---

## 2. 9 类槽位、能力总线与多密钥调度原语

### 2.1 槽位基数约束（`exclusive` vs `multi`）

全部 9 类槽位定义与宿主归属以 [`crates/zenpie-host/src/slot.rs`](../../crates/zenpie-host/src/slot.rs) 为唯一真源，基数由宿主锁定，插件清单不得伪报。下表只记与插件作者直接相关的接管规则；联网搜索（`web_search` / `fetch`）由 `mcp` 承载，见 [07-websearch.md](07-websearch.md)：

| 槽位（`slot`） | 基数 | 运行宿主 | 运行与接管规则 |
| --- | --- | --- | --- |
| `router` | `exclusive` | `zenpie serve` | 无宿主内置路由引擎（[ADR-0023](../adr/0023-Pluginize-gateway-routing-and-protocol-codecs-wi.md)）；直连 `{provider}/{model}` 与 `{peer}/{model}` 始终可用，路线选路委派给 `router-core`（缺插件返回 `503 router_plugin_required`） |
| `mcp` | `exclusive` | `zenpie serve` | 无宿主内置运行时回退（[ADR-0023](../adr/0023-Pluginize-gateway-routing-and-protocol-codecs-wi.md)）；由 `mcp-hub`（或替代插件）提供远程 MCP、4 源发现黄页与远程服务器工具 |
| `protocol` | `exclusive` | `zenpie serve` | 无宿主内置编解码器（[ADR-0023](../adr/0023-Pluginize-gateway-routing-and-protocol-codecs-wi.md)）；宿主保留动态协议路由表与同协议零拷贝透传，跨协议转换与控制操作委派给 `1.1` 插件（如 `protocol-bridge`，[ADR-0010](../adr/0010-Add-exclusive-protocol-slot-with-ABI-1-1-for-MxN.md)） |
| `skills` | `exclusive` | `zenpie-agent` | 无宿主内置运行时回退；由桌面端内嵌 `zenpie-agent` 运行 `skills-hub`（或替代插件） |
| `provider` | `multi` | `zenpie serve` | 允许同时激活 `0..N` 个；单插件可注册多个 `provider_id` |
| `agent` | `multi` | `zenpie-agent` | 允许同时激活 `0..N` 个；一 AI 工具一插件，注册唯一 `agent_id` |
| `tools` | `multi` | `zenpie serve` | 实用工具插件（如联网搜索、媒体生成、浏览器控制、清理批处理），支持动态反射到 `/mcp` 并按需渲染 `ui-decl`；ABI `1.2` 下可申请 `capabilities.browser_relay = true` |
| `middleware` | `multi` | `zenpie serve` | 允许同时激活 `0..N` 个；按 `gateway.json` 显式顺序执行请求/响应拦截链 |
| `observer` | `multi` | `zenpie serve` | 允许同时激活 `0..N` 个；异步只读订阅脱敏后的请求与用量事件 |

- **独占冲突守门**：同一 `exclusive` 槽位出现超过 1 个启用项时，Stage 2 拒绝启动该槽位并返回 `exclusive_slot_conflict`。
- **多例实体防撞**：同一 `multi` 槽位下重复注册相同 `provider_id` 或 `agent_id` 时，后加载者注册失败并记录诊断，不影响已运行插件。

### 2.2 能力槽位总线（`SlotBus` 与 `use_slots`）

插件之间禁止直接链接，跨插件调用统一经宿主 `bus-invoke(slot, method, payload)`：

1. **白名单授权**：派发前核验调用方 `[capabilities].use_slots`，未声明槽位立即返回 `ErrorCode::CapabilityDenied`。
2. **防环与预算透传**：宿主跟踪调用栈与剩余超时——检测到环路（`A -> B -> A`）或超过最大跳数（默认 `8`）时中止报错；若路由回同一插件，宿主派发到另一个空闲实例，无空闲实例时返回 `refused` 避免自锁。

### 2.3 多密钥轮换与配额查询原语

- **多密钥调度（`keypool-acquire` / `keypool-report`）**：实现见 [`crates/zenpie-core/src/pool.rs`](../../crates/zenpie-core/src/pool.rs)。支持跨源备用与单源多密钥组合，提供 `random`、`round_robin`（可加权）与 `failover` 策略；`429` / `5xx` / 超时按 `Retry-After` 或 `15s → 30s → 60s → 300s` 指数退避进入冷却并半开探活，`401` / `403` 立即标为失效跳过；密钥密文以 `enc:v1:` 存储并在日志与事件流中自动脱敏。
- **配额查询（`provider.quota`）**：管理接口 `GET /api/v1/providers/quota` 按需并发查询已激活的 `provider` 插件，支持直接复用调用密钥/OAuth 令牌，或通过 `list-providers` 的 `quota_pool` 读取独立管理密钥。返回归一化可选字段（通用元信息、周期 `windows[]` 或按量 `currency`/`balance`）；`unsupported` 隐藏，`invalid-input` / `needs-reauth` / `auth-expired` 归为 `unconfigured`，其余错误脱敏后单条隔离为 `error`。

---

## 3. WIT 接口契约与 `BodyHandle` 流式直通

语言无关的接口真源位于 [`wit/zenpie-plugin.wit`](../../wit/zenpie-plugin.wit)（当前 `package zenpie:plugin@1.2.0;`），对应的 Core Wasm 常量表位于 [`crates/zenpie-abi/src/core.rs`](../../crates/zenpie-abi/src/core.rs)，由 [`crates/zenpie-abi/tests/core_table.rs`](../../crates/zenpie-abi/tests/core_table.rs) 经 `wit-parser` 逐函数强制核对：

- **World 分层**：
  - `gateway-base`（`import host; export ui-decl;`）：派生 7 个网关插件 world：`provider-plugin`、`router-plugin`、`mcp-hub-plugin`、`protocol-plugin`、`tools-plugin`、`middleware-plugin`、`observer-plugin`。
  - `local-base`（在 `gateway-base` 上追加只读 `import host-local-probe;`）：承载桌面端 `zenpie-agent` 内的 `skills-hub-plugin` 与 `agent-plugin`；无头 `zenpie serve` 永不挂载 `host-local-probe`。
- **`BodyHandle` 流式语义**：
  - 宿主为单次调用维护独立句柄表（默认上限 `64` 个活跃句柄），调用结束、超时或 Trap 时自动回收全部未释放句柄。
  - **直通路径（零拷贝）**：不改写响应体时原样回传 `http-send` 的 `body-handle`，宿主直接将底层 HTTP 字节流桥接到响应，字节帧不进入 Wasm 内存。
  - **改写路径（流式管道）**：调用 `body-new-pipe` 获取 `(read_handle, write_handle)`，先经 `zenpie:abi@1.2#return` 提前交出响应头，再循环 `body-read-chunk` / `body-write-chunk`，结束时调用 `body-finish`。

---

## 4. Core Wasm ABI `1.2` 二进制规范（`wasmi` 调用约定）

`wasmi` 执行标准 Core Wasm（`wasm32-unknown-unknown`），不启用 Component Model、Canonical ABI 或 WASI（[ADR-0002](../adr/0002-Use-wasmi-for-pure-Rust-zero-C-Wasm-plugins.md)、[ADR-0003](../adr/0003-Use-a-JSON-field-named-Core-Wasm-ABI-instead-of.md)）。本节规定 WIT 函数在 Core Wasm 层的模块形态、编码与挂起协议。

### 4.1 模块形态与必选导出

- **编译目标与特性**：`wasm32-unknown-unknown` 单文件 `plugin.wasm`；宿主 `wasmi::Config` 关闭 `simd` 与 `memory64`，不提供 WASI（P1/P2）或多线程共享内存。
- **导入与初始化限制**：只允许函数导入（禁止导入 `memory` / `table` / `global`）；**禁止 `start` 段**（宿主用 `wasmparser` 预扫拦截，实例化阶段零插件代码执行，初始化由 SDK 在首次导出调用时惰性完成）。
- **必选导出**（故意不使用 `cabi_realloc` 命名，避免外部工具误判为 Component Model 核心模块）：

| 导出名 | Core 签名 | 说明 |
| --- | --- | --- |
| `memory` | `memory`（32 位） | 唯一线性内存；上限受宿主 `ResourceLimiter` 约束（默认 `64 MiB`） |
| `zenpie_alloc` | `(size: i32, align: i32) -> i32` | 在插件线性内存中分配 `size` 字节；失败返回 `0` |
| `zenpie_free` | `(ptr: i32, size: i32, align: i32)` | 释放 `zenpie_alloc` 或导出返回值分配的内存 |

### 4.2 自定义段 `zenpie:abi` 与命名约定

模块必须且只能包含一个名为 `zenpie:abi` 的自定义段，载荷为 UTF-8 JSON（宿主只解析模块字节，不执行代码）：

```json
{"abi":"1.2","wit":"zenpie:plugin@1.2.0","worlds":["tools-plugin"],"sdk":"zenpie-plugin/0.0.5"}
```

- `abi`：与 `plugin.toml` 的 `abi_version` 一致，且属于宿主 `GENERATIONS`。
- `wit`：对应的 WIT 包标识，与 `abi` 精确归属同一代。
- `worlds`：覆盖 `plugin.toml` 全部 `[[modules]]` 的槽位（额外实现未声明的 world 不算违规；缺少已声明槽位以 `abi_world_missing` 拒绝）。
- `sdk`：生成该模块的 SDK 标识，仅用于诊断。

导入与导出沿用 Component Model Core 命名约定，**只允许以下三类导入模块**（出现 `env`、`wasi_snapshot_preview1`、`__wbindgen_placeholder__` 等其他模块时，Stage 4 以 `abi_import_unknown` 拒绝）：

| 方向 | 模块名 / 导出名格式 | `1.2` 示例 |
| --- | --- | --- |
| 宿主导入（WIT `import`） | 模块 `zenpie:plugin/<interface>@<version>`，函数名 kebab-case | `("zenpie:plugin/host@1.2.0", "browser-call")` |
| 插件导出（WIT `export`） | `zenpie:plugin/<interface>@<version>#<function>` | `zenpie:plugin/tools@1.2.0#call-tool` |
| ABI 运行时导入（非 WIT） | 模块 `zenpie:abi@<abi>`：`take`（§4.4.2）、`return`（§4.4.5） | `("zenpie:abi@1.2", "take")` |

### 4.3 值编码（WIT 类型 → UTF-8 JSON）

控制面调用的全部参数编码为**单个 UTF-8 JSON 对象**（无 BOM，键为 WIT kebab-case 参数名），单条消息默认上限 **16 MiB**：

| WIT 类型 | JSON 编码 | 约束与兼容规则 |
| --- | --- | --- |
| `bool` / `string` | `true` / `"..."` | 标准 JSON 布尔与 UTF-8 字符串 |
| `u8` `u16` `u32` `s32` | number | 精确整数 |
| `u64` `s64` | number | 绝对值必须 `<= 2^53 - 1`，超出按 ABI 违规陷阱处理 |
| `json-bytes`（`list<u8>` 别名） | 原样内联的 JSON 值 | 宿主在出入口校验合法 JSON |
| 其他 `list<u8>` | 标准 Base64 字符串（带填充） | 仅用于请求头字节、小静态资源等小载荷；大载荷走 §4.4.3 |
| `list<T>` / `tuple<...>` | array | 按元素顺序排列 |
| `option<T>` | `T` 或 `null` | 禁止嵌套 `option<option<T>>`（由契约测试拦截） |
| `record` | object（kebab-case 字段名） | **接收方必须忽略未知字段**；缺失的 `option` 字段视为 `null` |
| `enum` | string（kebab-case case 名） | 未知 case 按 `internal` 处理并记告警 |
| `result<T, E>` | `{"ok": T}` 或 `{"err": E}` | `result<_, E>` 成功时为 `{"ok": null}` |
| `body-handle` / `body-writer-handle` | number（`u32`） | 仅在当次导出调用作用域内有效 |

WIT 中出现上表以外的类型（`variant`、`flags`、`resource`、`stream`、`future`、`char`、浮点）时，`zenpie-abi` 契约测试直接失败。

### 4.4 调用约定、收件箱与提前返回

#### 1. 插件导出（宿主 → 插件）

每个 WIT 导出函数的 Core 签名固定为 **`(args_ptr: i32, args_len: i32) -> i64`**：

```text
宿主                                                   插件
 │ 1. 序列化参数对象为 n 字节 JSON                        │
 │ 2. ptr = zenpie_alloc(n, 1) 并写入参数       ───────▶  │
 │ 3. r = <export>(ptr, n)                     ───────▶  │ 参数缓冲区所有权转交插件释放
 │ 4. r == 0 表示无返回值或已提前调用 return     ◀───────  │ 否则高 32 位为 ptr、低 32 位为 len
 │ 5. 复制 [ptr, ptr+len) 后调用 zenpie_free(ptr, len, 1) │
```

#### 2. 宿主导入：默认 JSON 约定与实例收件箱

除下表 9 个数据面函数外，所有宿主导入的 Core 签名固定为 **`(args_ptr: i32, args_len: i32) -> i64`**：

1. 插件在自身内存准备好参数对象并传入 `(ptr, len)`，宿主只读且不跨挂起点保留切片；调用返回后由插件自行释放。
2. 宿主执行（可能经 resumable host trap 挂起并由 `tokio` 异步恢复），将完整 WIT 返回值 JSON（含 `result` 信封）放入该实例唯一的**收件箱**，返回字节长度 `n`（无返回值函数返回 `0`）。
3. `n > 0` 时，插件分配 `n` 字节并调用 `("zenpie:abi@1.2", "take")(ptr: i32, len: i32)`（旧代为 `zenpie:abi@1.1` / `zenpie:abi@1.0`）取回；`len` 必须等于 `n`，取回或导出结束时收件箱清空。

采用收件箱而非宿主回调 `zenpie_alloc` 写回，可保持“插件挂起期间宿主不执行任何插件代码”的不变量（见 [ADR-0003](../adr/0003-Use-a-JSON-field-named-Core-Wasm-ABI-instead-of.md)）。

#### 3. 宿主导入：数据面原始字节约定

以下 9 个函数直接传递原始字节，返回 **`i64` 状态字**——`OK(n)` 为 `r >= 0`，`NONE` 为 `r == i64::MIN`，`ERR(n)` 为其他负数（收件箱中有 `n = -r` 字节的 `plugin-error` JSON，经 `take` 取回）：

| WIT 函数 | Core 签名 | 返回值与缓冲区语义 |
| --- | --- | --- |
| `body-from-bytes(data)` | `(ptr: i32, len: i32) -> i32` | 返回新 `body-handle` |
| `body-read-chunk(body, max-bytes)` | `(body: i32, buf_ptr: i32, buf_cap: i32) -> i64` | 写入插件提供的缓冲区；`OK(n)` 为实际字节数（`n >= 1`），`NONE` 为流结束 |
| `body-new-pipe()` | `() -> i64` | 高 32 位为读句柄，低 32 位为写句柄 |
| `body-write-chunk(writer, chunk)` | `(writer: i32, ptr: i32, len: i32) -> i64` | `OK(0)` 或 `ERR(n)`（管道满时挂起形成背压） |
| `body-finish(writer, err)` | `(writer: i32, err_ptr: i32, err_len: i32)` | `err_len == 0` 正常结束，否则传入 `plugin-error` JSON |
| `body-drop(body)` | `(body: i32)` | 显式释放读句柄 |
| `storage-read(key)` | `(key_ptr: i32, key_len: i32) -> i64` | `OK(n)` 值在收件箱（`n == 0` 为空值无需 `take`），`NONE` 为键不存在 |
| `storage-write(key, data)` | `(key_ptr: i32, key_len: i32, data_ptr: i32, data_len: i32) -> i64` | `OK(0)` 或 `ERR(n)` |
| `storage-delete(key)` | `(key_ptr: i32, key_len: i32) -> i64` | `OK(0)` 或 `ERR(n)` |

#### 4. 实例池、Fuel 分片与陷阱作废

- **无状态实例池**：单个实例同一时刻最多执行一次导出调用且不可重入；每次调用从 `StorePool` 借出独占实例，用完归还，并发上限由 `max_instances` 控制（常规槽位默认 `8`，`protocol` 槽位默认 `32`）。跨调用状态必须经 `storage-*` 保存。
- **1M Fuel 分片 + 墙钟超时**：宿主每次进入或恢复执行前注入 `1_000_000` fuel 分片；分片耗尽触发可恢复 `OutOfFuel` 时核对墙钟超时并让出 `tokio` 工作线程。
- **陷阱即作废**：越界指针、非法 UTF-8/JSON、`take` 长度不符、重复 `return`、`unreachable`、栈溢出或超时中止一律转为 `plugin-error`（超时为 `timeout`，其余为 `internal`），**该实例立即丢弃不再复用**；SDK 在 `wasm32` 上安装 panic hook，触发 `abort` 前先经 `host::log` 上报诊断。

#### 5. 提前返回（`return`）与流式改写

流式响应改写（`provider.call`、`middleware.on-response`、`protocol.translate-response`）需在交出响应头后继续推送分片，因此提供 `("zenpie:abi@1.2", "return")(ptr: i32, len: i32)`（语义同 Component Model `task.return`）：

1. 插件在导出中途调用 `return` 交付完整 WIT 返回值 JSON，宿主复制后立即向调用方返回响应头，插件继续占用当前实例执行 `body-read-chunk` → 转换 → `body-write-chunk` → `body-finish`。
2. 调用过 `return` 的导出函数结束时必须返回 `0`。
3. `return` 之前适用 `call_timeout_ms`；`return` 之后切换为流式无进展超时（默认 `stream_idle_timeout = 60s`），若中途发生陷阱则宿主按错误关闭管道并作废实例。

#### 6. 内存所有权汇总

| 缓冲区 | 分配方 | 释放方 |
| --- | --- | --- |
| 导出参数 | 宿主调用 `zenpie_alloc` | 插件（SDK） |
| 导出返回值 | 插件 | 宿主复制后调用 `zenpie_free` |
| 导入参数 / `body-read-chunk` 缓冲区 / `return` 载荷 | 插件 | 插件（导入返回后） |
| 导入返回值（收件箱） | 宿主内存 | `take` 复制进插件缓冲区后由宿主清空 |

---

## 5. 插件作者 SDK（`zenpie-plugin`）

`zenpie-plugin` 封装全部线性内存分配、收件箱读取与提前返回细节，源码见 [`crates/zenpie-plugin/src/lib.rs`](../../crates/zenpie-plugin/src/lib.rs) 与 [`crates/zenpie-plugin/src/guest.rs`](../../crates/zenpie-plugin/src/guest.rs)：

- **按代显式宏（避免同工作区 Cargo 特性合并）**：
  - ABI `1.2` 插件（含声明 `browser_relay` 的 `tools-plugin`）：使用 `abi_section_1_2!(...)`、`export_1_2!(iface, fn, handler)` 与 `guest::v1_2::host`（提供 `browser_list` / `browser_call` / `browser_ext_control`）。
  - ABI `1.1` 插件（含 `protocol-plugin`）：使用 `abi_section_1_1!(...)`、`export_1_1!(iface, fn, handler)` 与 `guest::v1_1::host`。
  - ABI `1.0` 插件：使用 `abi_section!(...)`、`export!(iface, fn, handler)` 与 `guest::host`。
- **结果信封与阻塞语义**：`result` / `unwrap_result` / `PluginError` 统一封装 `{"ok"}` / `{"err"}`；在 Wasm 端所有宿主导入均为顺序阻塞调用（由宿主侧 `call_resumable` 异步驱动）。

构建命令：

```sh
cargo build --target wasm32-unknown-unknown --release
```

---

## 6. 插件打包、GitHub 仓库分发与 `plugin.toml`

### 6.1 `.zenpie-plugin` 归档与隔离存储

`.zenpie-plugin` 为标准 `.tar.gz` 归档，由 `zenpie plugins pack <dir>` 使用纯 Rust `tar` + `flate2` 打包与校验（[`crates/zenpie-host/src/package.rs`](../../crates/zenpie-host/src/package.rs)）：

- **解压安全守门**：拒绝含 `..`、绝对路径、盘符前缀或越界符号链接的条目；限制总文件数（默认 `<= 512`）与总解压体积（默认 `<= 64 MiB`）。
- **平铺目录**：安装至 `<plugins-dir>/<id>/`，包含 `plugin.toml`（必选）、`plugin.wasm`（`wasm` 必选）、可选 `icon.svg`（`<= 32 KB`，校验不含脚本与外链）、可选 `assets/` 与运行期按需创建的 `data/`。
- **`mem.*` 易失内存存储**：当 `capabilities.storage = true` 时，键名以 `mem.` 开头的 `storage-*` 调用直接读写宿主进程内该插件隔离的内存表（不落盘、同插件多实例共享、停用或重载时清空；`\x00ZPCAS01` + 8 字节小端版本号前缀支持原子 CAS，版本失配返回 `state-mismatch`）。

### 6.2 `registry.json` 分发与 `plugin.toml` 约束

索引发现、来源绑定 SHA-256 与安装前权限变更确认见 [ADR-0013](../adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)（实现见 [`crates/zenpie-host/src/discovery.rs`](../../crates/zenpie-host/src/discovery.rs)）。`plugin.toml` 全字段以 [`crates/zenpie-host/src/manifest.rs`](../../crates/zenpie-host/src/manifest.rs) 与其测试为准，本文只列作者最常改错的约束：

- `schema_version` 固定为 `1`；`abi_version` 与可选 `decl_version` 仅支持 `1.x`（`0.1` 已退役）。
- `[[modules]]` 至少 1 项，`cardinality` 必须与宿主槽位内置基数一致；`[ui].nav_slot = "capability"` 仅允许独占槽位声明，多例插件必须为 `"none"`。
- `[capabilities]` 默认全关：`storage = true` 开放 `data/` 与 `mem.*`；`agent_paths` 与 `probe_binaries` 仅限 `skills` / `agent` 本地槽位；`allow_private_network = true` 仅限纯 `provider` 插件访问白名单主机解析出的局域网地址（如 RFC1918 / IPv6 ULA，回环、链路本地与云元数据地址仍拒绝）；`browser_relay = true` 仅限 `tools` 槽位插件使用，用于放行 ABI `1.2` 新增的 `browser-list` / `browser-call` / `browser-ext-control` 受控浏览器扩展通道原语，首次启用或扩张均须用户重新确认。

---

## 7. 7 阶段加载器生命周期（`zenpie-host::loader`）

加载器主入口见 [`crates/zenpie-host/src/loader.rs`](../../crates/zenpie-host/src/loader.rs)：

1. **Stage 0 / 1（静态扫描与确定性摘要）**：只读 `plugin.toml` 并按固定顺序计算 `plugin.toml` + `plugin.wasm` + `assets/` 联合 SHA-256，零代码执行。
2. **Stage 2（版本、策略、基数与已授权权限核验）**：校验版本矩阵、无头拒绝 `rust-dylib`、独占槽位唯一性，并比对本地权限账本 `(id, version, source, sha256, kind, capabilities)`；首次安装、摘要变更或新增权限均进入 `PendingConfirmation`，等待桌面端确认对话框或 `zenpie plugins confirm` 放行。
3. **Stage 3（懒加载与字节码共享）**：`activation = "lazy"` 插件启动期保持 `Dormant`，首次命中经 single-flight 锁编译为 `Arc<wasmi::Module>`（`CompilationMode::LazyTranslation`）供 `StorePool` 共享。
4. **Stage 4（静态校验与实例化）**：实例化前按序核验：① `zenpie:abi` 段唯一且 `abi`/`wit` 匹配已登记的代、`worlds` 覆盖全部声明槽位且属于本代允许范围（如 `protocol-plugin` 仅 `1.1+` 允许）；② 导入模块仅属 §4.2 三类、函数位于本代允许白名单（如 `browser-list` / `browser-call` / `browser-ext-control` 仅 `1.2+` 允许，旧代导入以 `abi_import_unknown` 拒绝）且签名完全一致（`host-local-probe` 仅对 `local-base` 开放）；③ 导出包含 `memory`、`zenpie_alloc`、`zenpie_free` 与全部声明 world 导出（`ui-decl` 仅在声明了 `[ui]` 或 `decl_version` 时强制要求，含 `Slot::Tools`）；④ 无 `start` 段与非函数导入；⑤ world 内导入全部链接，具体权限在调用期按 `[capabilities]` 逐次判定（未授权返回 `capability-denied`）。
5. **Stage 5（运行期隔离与闲置回收）**：强制执行域名/局域网策略、总线槽位白名单、真实路径防符号链接逃逸、1M Fuel 分片 + 墙钟超时；`lazy` 插件超过 `idle_reclaim_secs` 无调用自动回收实例池。
6. **Stage 6（无停机重载与排空）**：旁路预热新代（`gen + 1`）通过 Stage 1–4 后经 `ArcSwap` 原子切流，旧代按在途租约排空归零后完整释放内存。
7. **Stage 7（崩溃探针与全局安全模式）**：实例化前写入 `<state-dir>/loading-probe.json`，成功后立即删除；残留探针自动将该 `(plugin_id, sha256)` 标为 `Quarantined`（异常停用）跳过。60 秒内连续 3 次非正常退出自动进入全局安全模式，跳过第三方插件并保留桌面端插件管理与 `zenpie safe-mode status|clear` 恢复入口。

---

## 8. 版本代兼容矩阵与合规测试套件

### 8.1 按代兼容演进（`GENERATIONS`）与契约版本冻结

宿主按 `zenpie:abi` 段的 `(abi, wit)` 精确匹配所属代（[`crates/zenpie-abi/src/core.rs`](../../crates/zenpie-abi/src/core.rs) `GENERATIONS`），并用 `wasmi::Linker::alias_module` 将同一套宿主导入实现并行挂到各代模块名下，使旧次版本插件免重编运行：

| 代标识 | `abi` / `wit` | 允许的导入模块 | 导出名模板 | 说明 |
| --- | --- | --- | --- | --- |
| `CURRENT` | `1.2` / `zenpie:plugin@1.2.0` | `zenpie:plugin/host@1.2.0`、`zenpie:plugin/host-local-probe@1.2.0`、`zenpie:abi@1.2` | `zenpie:plugin/<iface>@1.2.0#<fn>` | 当前默认代，新增受控浏览器扩展通道原语（`browser-list` / `browser-call` / `browser-ext-control`） |
| `LEGACY_1_1` | `1.1` / `zenpie:plugin@1.1.0` | `zenpie:plugin/host@1.1.0`、`zenpie:plugin/host-local-probe@1.1.0`、`zenpie:abi@1.1` | `zenpie:plugin/<iface>@1.1.0#<fn>` | `1.1` 稳定代（含独占 `protocol` 槽位，[ADR-0010](../adr/0010-Add-exclusive-protocol-slot-with-ABI-1-1-for-MxN.md)），不含 `1.2` `browser-*` 导入 |
| `LEGACY_1_0` | `1.0` / `zenpie:plugin@1.0.0` | `zenpie:plugin/host@1.0.0`、`zenpie:plugin/host-local-probe@1.0.0`、`zenpie:abi@1.0` | `zenpie:plugin/<iface>@1.0.0#<fn>` | `1.0` 稳定代插件免重编兼容，不含 `protocol-plugin` 与 `browser-*` 导入 |
- **严格同代一致性**：同一模块不得混用不同代的导入/导出命名；未登记的代（含已退役的 `0.1`）或与 `plugin.toml` `abi_version` 不一致的模块均以 `abi_incompatible` 拒绝。后续若引入本机识别模型宿主导入（如 `host-detect`，见 [ADR-0017](../adr/0017-Redact-then-restore-with-host-local-detection.md)），同样按 `1.x` 新代加法扩展。
- **4 个公开契约 crate 统一跟随工作区版本**：`zenpie-decl`（`DECL_SCHEMA_VERSION = "1.1"` 加法扩展类型化 `ConfigSchema`/`ActionSpec`/`StatusView`）、`zenpie-abi`、`zenpie-api`、`zenpie-plugin`（含可选 `testing` 合规测试特性）自 `0.0.3` 起与宿主工作区共享统一版本号（`version.workspace = true`），公开结构体实现 `Default` 且只追加 `#[serde(default)]` 字段（[ADR-0011](../adr/0011-Version-contract-crates-at-1-0-and-retire-ABI-0-1.md)）。

### 8.2 插件一致性测试套件（`zenpie-plugin::testing`）

[`crates/zenpie-plugin/src/testing.rs`](../../crates/zenpie-plugin/src/testing.rs)（经 `zenpie-plugin` 的 `testing` 特性启用）提供零宿主内部依赖的 `FakeHost` 与 7 项标准合规断言，供官方与社区插件仓在 CI 直接调用：

1. 清单 `[[modules]]`、基数、`nav_slot` 与实际导出一致性；
2. 关闭单向权限时的 `CapabilityDenied` 错误处理；
3. 独占槽位冲突拒绝与原子切换零丢包；
4. 畸形 JSON、超时与主动 panic 转为 `PluginError` 的边界围栏；
5. 流式中途取消/报错后的 `BodyHandle` 零泄漏；
6. `dump_decl` 声明树阈值（单页节点 `<= 300`、深度 `<= 6`、`icon.svg <= 32 KB` 且无脚本）快照校验，可配合 `tools/zenpie-preview` 离线预览；
7. `FakeHost` 与真实 `zenpie-host` Core Wasm 运行时的双宿主同构回归。
