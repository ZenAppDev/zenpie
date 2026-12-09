# zenpie 插件 ABI 契约与运行时加载器规范

> 状态：草案 v5（2026-12-08，`api` / `abi` / `decl` 已定版 `1.0`，见 §8.1；Track B 移出 `1.0` 范围见 [ADR-0006](../adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md)），配套架构总览见 [01-architecture.md](01-architecture.md)，桌面端布局规范见 [02-layout.md](02-layout.md)，CI/CD 与 OTA 规范见 [04-cicd-ota.md](04-cicd-ota.md)，插件索引自发现与更新规范见 [05-plugin-discovery-update.md](05-plugin-discovery-update.md)，端到端测试规范见 [06-e2e-testing.md](06-e2e-testing.md)，WebSearch 规范见 [07-websearch.md](07-websearch.md)，多实例对等联邦规范见 [08-multi-instance-federation.md](08-multi-instance-federation.md)，MCP Hub 规范见 [09-mcp-hub.md](09-mcp-hub.md)，Skills Hub 规范见 [10-skills-hub.md](10-skills-hub.md)，本地优先持久化与多层缓存规范见 [11-persistence-and-caching.md](11-persistence-and-caching.md)，中间件与观察者管线规范见 [12-middleware-and-observer.md](12-middleware-and-observer.md)，跨设备同步规范见 [13-cross-device-sync.md](13-cross-device-sync.md)。
> 适用范围：定义 `zenpie-abi`、`zenpie-plugin`、`zenpie-host`、`zenpie-agent` 与 `zenpie-plugin-test` 的二进制契约、打包分发格式、能力隔离边界与加载器生命周期。

---

## 1. 设计原则与纯 Rust + Wasm 双运行时

zenpie 是微内核插件加载器，所有业务能力（路由、模型供应商、MCP 及其联网搜索工具、Skills、Agent 接入、中间件、观测器）全部以插件形态在运行期动态加载。整个插件体系坚持三条铁律：

1. **零 C ABI、零 C/C++ 编译依赖**：不使用 C 头文件或手写 `extern "C"` 裸指针结构体；宿主与插件全链路严禁引入需要 `cc` / `cmake` / NASM 的依赖（封禁 `zstd-sys`、`libz-sys`、`ring`、`aws-lc-sys`、`openssl-sys`、`libsqlite3-sys`，由 `cargo-deny` 与 `tests/deps` 强制拦截）。
2. **控制面与数据面分离**：元信息、声明式 UI（`zenpie-decl`）、配置、路由上下文、搜索参数、分配策略与 `SyncPlan` 统一以 **UTF-8 JSON 字节** 过边界，确保字段演进不破坏二进制 ABI；流式 LLM 推理与大体积 HTTP 响应体走宿主 **`BodyHandle`（`u32`）零拷贝句柄直通**。
3. **官方与社区完全同权**：官方插件放在独立仓库 [`ZenAppDev/zenpie-plugins`](https://github.com/ZenAppDev/zenpie-plugins)，与任意社区插件一样仅依赖公开的 `zenpie-plugin` 与 `zenpie-decl`，无任何内核特权通道。

### 1.1 三种插件形态对比

所有形态共用同一份 `plugin.toml` 清单与同一套能力审批模型：

| 形态（`kind`） | 产物形式 | 运行引擎 | 跨平台与沙箱 | 适用场景与热卸载能力 |
| --- | --- | --- | --- | --- |
| **`declarative`** | 静态模板 / Skills / 规则文件（无代码） | 宿主静态解析 | 天然跨平台，零代码执行风险 | 纯技能包、指令片段、预设供应商模板；即时热换与完全卸载 |
| **`wasm`**（默认主力） | 单文件 `plugin.wasm`（Core Wasm `wasm32-unknown-unknown`） | **`wasmi`** 纯 Rust 解释器 + `wit/zenpie-plugin.wit` 接口真源（ADR-0002） | 一份产物通吃 macOS / Windows / Linux；100% 零 C 编译与无 JIT；线性内存上限 + Fuel 指令计费 + 零隐式 IO | 绝大多数社区与官方插件首选；支持零重启热重载与 100% 内存卸载 |
| **`rust-dylib`**（Post-1.0 可选扩展，见 [ADR-0006](../adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md)） | 原生 `cdylib`（`.dylib` / `.dll` / `.so`） | `abi_stable` + `async_ffi` + `libloading`（不在 `1.0` 基线内） | 按 target triple 分发；加载期自动递归核验 Rust 布局；与宿主同进程共享地址空间 | 仅在未来真实插件突破 `wasmi` 吞吐上限或需原生系统调用时以独立扩展包增量引入；远端无头模式默认关闭 |

---

## 2. 槽位基数约束、能力总线与宿主 `KeyPool` 原语

### 2.1 槽位基数约束（`exclusive` vs `multi`）

加载器在内核层写死 7 类标准能力槽位的并发基数，插件不能自行突破（WebSearch 反射为 MCP 工具由 `mcp` 统一承载，见 [07-websearch.md](07-websearch.md)）：

| 槽位（`slot`） | 基数（`cardinality`） | 运行宿主 | 并发与冲突规则 |
| --- | --- | --- | --- |
| `router` | **`exclusive`** | `zenpied` | 全局严格最多激活 **1 个**；磁盘允许装多个候选包 |
| `mcp` | **`exclusive`** | `zenpied` | 全局严格最多激活 **1 个**；对外提供统一 MCP（含 `web_search` / `fetch` 工具）入口，切换时原子停用旧插件并排空后再激活新插件 |
| `skills` | **`exclusive`** | `zenpie-agent` | 全局严格最多激活 **1 个**；运行在桌面端本地加载器 |
| `provider` | **`multi`** | `zenpied` | 允许同时激活 **0..N 个**；单个插件可注册多个 `provider_id` |
| `agent` | **`multi`** | `zenpie-agent` | 允许同时激活 **0..N 个**；一 Agent 一插件，注册唯一 `agent_id` |
| `middleware` | **`multi`** | `zenpied` | 允许同时激活 **0..N 个**；按用户配置顺序编排执行链 |
| `observer` | **`multi`** | `zenpied` | 允许同时激活 **0..N 个**；只读订阅事件与账本流 |

- **独占冲突守门**：若持久化配置中同一 `exclusive` 槽位出现超过 1 个 `active` 插件，加载器在 Stage 2 直接拒绝启动该槽位并报 `exclusive_slot_conflict`，由用户显式指定唯一生效项。
- **多例标识冲突守门**：同一 `multi` 槽位下若两个插件注册了相同的实体 ID（如重名 `provider_id` 或 `agent_id`），后加载者注册失败并记录诊断错误，不影响已有插件运行。

### 2.2 能力槽位总线（Capability Slot Bus & `use_slots`）

插件之间严禁直接相互链接或跨库取函数指针，一切跨插件协作必须经由宿主总线 `bus-invoke(slot, method, payload)`：

1. **白名单授权**：调用前宿主先检查调用方 `plugin.toml` 的 `[capabilities].use_slots`。例如 `mcp-hub` 声明 `use_slots = ["skills"]` 才能把渐进 Skills 暴露为 MCP 工具；未声明槽位一律返回 `ErrorCode::CapabilityDenied`。
2. **后端透明互通**：总线只认逻辑槽位与 JSON 载荷，`wasm` 插件与 `rust-dylib` 插件可透明互调，调用方不感知目标后端形态。
3. **防循环与超时透传**：宿主在调用上下文维护调用栈与剩余预算——检测到环路（如 `A -> B -> A`）或超过最大跳数（默认 `8`）立刻中止并返回 `ErrorCode::InvalidInput`；上游剩余超时预算逐跳透传，避免雪崩阻塞。

### 2.3 宿主通用 `KeyPool` 多凭据调度原语

为避免模型供应商插件与联网搜索插件重复实现多 Key 池与退避逻辑，宿主底座统一提供 `KeyPool` 原语（经 `keypool-acquire` / `keypool-report` 暴露）：

- **双层调度组合**：支持「跨供应商/搜索源回退」与「单源多 API Key 池」两层独立策略组合。
- **三种内置调度策略**：
  - `random`：在健康 Key 集合内均匀或按权重随机抽取。
  - `round_robin`：无锁原子游标轮询（支持为单 Key 配置整数权重）。
  - `failover`：严格按优先级从高到低挑选首个健康 Key，仅在故障或冷却时顺延下一个。
- **自动冷却与健康状态机**：
  - `Healthy` → 插件回报 `429` / 额度耗尽 / `5xx` / 超时 → 进入 `Cooldown`（优先采用响应 `Retry-After`，否则按指数退避 `15s → 30s → 60s → 300s`）。
  - 冷却到期后进入 `HalfOpen` 放行单次探活请求：成功回到 `Healthy`，失败继续退避。
  - 插件回报 `401` / `403`（凭证失效）→ 立即标为 `Invalid` 并从池中摘除跳过，直至用户在 UI 修改或手工测活通过。
- **凭证保护**：所有 API Key 密文由宿主纯 Rust `aes-gcm` + `hkdf` 管理；宿主日志与观测事件流对当前活跃池中的 Key 明文自动做内存级脱敏打码。

---

## 3. Track A：纯 Rust WebAssembly 运行时契约（`wasmi` + Core Wasm）

为坚守核心与宿主库真·零 C 编译红线（[ADR-0012](../adr/0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md)、ADR-0002）并规避 macOS JIT 权限与平台相关 AOT 缓存复杂度，zenpie 选用 **100% 纯 Rust 的 `wasmi` 解释器**作为跨平台默认 Wasm 执行引擎：

- **纯 Rust 零 C 编译与无 JIT**：`wasmi` 不依赖 `cc`/`cmake` 或 Cranelift JIT，`CC=/bin/false` 在三平台全通过，且 macOS 公证无需 `com.apple.security.cs.allow-jit`。
- **Core Wasm 承载 + WIT 接口真源**：`wit/zenpie-plugin.wit` 作为语言无关的逻辑接口真源（定义全部宿主导入、槽位导出与错误码）；因 `wasmi` 执行 Core WebAssembly 模块（`wasm32-unknown-unknown`），`zenpie-plugin::export_plugin!` 宏将作者的一套纯 Rust 异步代码编译为标准 Core Wasm 模块，按线性内存 `(ptr, len)` 传递 UTF-8 JSON 控制载荷与 `u32` `BodyHandle` 数据流句柄，作者无需手写任何指针或 ABI 胶水。
- **内存字节码复用（免 `.cwasm` 平台序列化）**：`wasmi::Module::new` 在毫秒级将 `.wasm` 编译为紧凑的寄存器字节码并常驻 `Arc<wasmi::Module>`，由 `StorePool` 多实例复用，彻底省去与 CPU/引擎版本强绑定的磁盘 `.cwasm` 缓存失效问题。
- **强沙箱、Fuel 计费与 `ResumableCall` 异步桥接**：组件默认无任何文件系统、网络、环境变量或 WASI 权限；宿主启用 `Config::consume_fuel(true)` 与 `ResourceLimiter`（默认线性内存上限 `64 MiB`），通过 `Func::call_resumable` 在插件调用 `http-send` / `bus-invoke` / `sleep-ms` 时挂起 Wasm 栈、交由宿主 `tokio` 异步完成后 `.resume()` 恢复，不阻塞工作线程。

### 3.1 完整 WIT 契约（`wit/zenpie-plugin.wit`）

```wit
package zenpie:plugin@1.0.0;

interface types {
    type json-bytes = list<u8>;
    type body-handle = u32;
    type body-writer-handle = u32;

    enum error-code {
        needs-reauth,
        quota-exhausted,
        refused,
        device-unavailable,
        state-mismatch,
        auth-expired,
        invalid-input,
        unauthorized,
        capability-denied,
        timeout,
        unsupported,
        internal,
    }

    record plugin-error {
        code: error-code,
        message: string,
        retry-after-ms: option<u64>,
    }

    record http-header {
        name: string,
        value: list<u8>,
    }

    record http-request {
        method: string,
        url: string,
        headers: list<http-header>,
        body: option<body-handle>,
        timeout-ms: option<u32>,
    }

    record http-response {
        status: u16,
        headers: list<http-header>,
        body: body-handle,
    }
}

interface host {
    use types.{
        json-bytes, body-handle, body-writer-handle,
        http-request, http-response, plugin-error,
    };

    // 基础诊断、配置读取、事件发布与受控休眠
    log:      func(level: u8, target: string, message: string, fields: json-bytes);
    settings: func(module-id: string, scope-id: option<string>) -> result<json-bytes, plugin-error>;
    emit:     func(module-id: string, event: json-bytes);
    sleep-ms: func(ms: u64);

    // 经宿主纯 Rust reqwest 发送，强制校验 http_allow_hosts 白名单、代理与凭据打码
    http-send:        func(req: http-request) -> result<http-response, plugin-error>;
    body-from-bytes:  func(data: list<u8>) -> body-handle;
    body-read-chunk:  func(body: body-handle, max-bytes: u32) -> result<option<list<u8>>, plugin-error>;
    body-new-pipe:    func() -> tuple<body-handle, body-writer-handle>;
    body-write-chunk: func(writer: body-writer-handle, chunk: list<u8>) -> result<_, plugin-error>;
    body-finish:      func(writer: body-writer-handle, err: option<plugin-error>);
    body-drop:        func(body: body-handle);

    // 宿主通用 KeyPool 调度原语（random / round_robin / failover + 自动冷却）
    keypool-acquire: func(pool-id: string) -> result<json-bytes, plugin-error>;
    keypool-report:  func(pool-id: string, key-id: string, outcome: json-bytes);

    // 跨插件能力总线（仅允许调用 [capabilities].use_slots 中声明并获批的槽位）
    bus-invoke: func(slot: string, method: string, payload: json-bytes) -> result<json-bytes, plugin-error>;

    // 插件专属隔离 KV 存储（仅 capabilities.storage = true 时开放）
    storage-read:   func(key: string) -> result<option<list<u8>>, plugin-error>;
    storage-write:  func(key: string, data: list<u8>) -> result<_, plugin-error>;
    storage-delete: func(key: string) -> result<_, plugin-error>;
}

// 仅 zenpie-agent 本地加载器向 local 槽位插件提供；无写入能力，受 agent_paths / probe_binaries 严格白名单约束
interface host-local-probe {
    use types.{json-bytes, plugin-error};

    path-exists:    func(virtual-path: string) -> result<bool, plugin-error>;
    read-text-file: func(virtual-path: string, max-bytes: u32) -> result<option<string>, plugin-error>;
    list-dir:       func(virtual-path: string) -> result<list<string>, plugin-error>;
    probe-binary:   func(binary-name: string) -> result<option<json-bytes>, plugin-error>;
}

// 声明式 UI 契约（所有具 UI 插件共用，载荷遵循 zenpie-decl JSON Schema）
interface ui-decl {
    use types.{json-bytes, plugin-error};

    describe:      func(module: string) -> result<json-bytes, plugin-error>;
    render-view:   func(module: string, query: json-bytes) -> result<json-bytes, plugin-error>;
    invoke-action: func(module: string, call: json-bytes) -> result<json-bytes, plugin-error>;
}

interface provider {
    use types.{json-bytes, http-request, http-response, plugin-error};

    list-providers: func() -> result<json-bytes, plugin-error>;
    authorize:      func(provider-id: string, method: string) -> result<json-bytes, plugin-error>;
    finish:         func(provider-id: string, auth-id: string, input: string) -> result<json-bytes, plugin-error>;
    refresh:        func(provider-id: string, cred: json-bytes) -> result<json-bytes, plugin-error>;
    models:         func(provider-id: string, cred: json-bytes) -> result<json-bytes, plugin-error>;
    call:           func(provider-id: string, cred: json-bytes, req: http-request) -> result<http-response, plugin-error>;
    quota:          func(provider-id: string, cred: json-bytes) -> result<json-bytes, plugin-error>;
}

interface router {
    use types.{json-bytes, plugin-error};

    select-candidates: func(route-ctx: json-bytes) -> result<json-bytes, plugin-error>;
    on-outcome:        func(outcome: json-bytes);
}

interface mcp-hub {
    use types.{json-bytes, plugin-error};

    // 按目标 Agent 与用户在界面勾选的静态/动态模式返回对应目录视图（含 web_search / fetch 等反射工具）
    discover-catalog: func(ctx: json-bytes) -> result<json-bytes, plugin-error>;
    load-tool-schema: func(ctx: json-bytes, tool-id: string) -> result<json-bytes, plugin-error>;
    call-tool:        func(ctx: json-bytes, tool-id: string, args: json-bytes) -> result<json-bytes, plugin-error>;
}

interface skills-hub {
    use types.{json-bytes, plugin-error};

    // 按目标 Agent 与静/动态模式返回 L1 轻索引、L2 正文与 L3 附属资产
    list-index: func(scope: json-bytes) -> result<json-bytes, plugin-error>;
    load-skill: func(skill-id: string) -> result<json-bytes, plugin-error>;
    load-asset: func(skill-id: string, rel-path: string) -> result<list<u8>, plugin-error>;
}

interface agent {
    use types.{json-bytes, plugin-error};

    list-agents: func() -> result<json-bytes, plugin-error>;
    detect:      func(agent-id: string) -> result<json-bytes, plugin-error>;
    plan-sync:   func(agent-id: string, input: json-bytes) -> result<json-bytes, plugin-error>;
    plan-unsync: func(agent-id: string, input: json-bytes) -> result<json-bytes, plugin-error>;
}

interface middleware {
    use types.{json-bytes, http-request, http-response, plugin-error};

    record request-outcome {
        req: option<http-request>,
        short-circuit: option<http-response>,
        meta: option<json-bytes>,
    }

    on-request:  func(ctx: json-bytes, req: http-request) -> result<request-outcome, plugin-error>;
    on-response: func(ctx: json-bytes, resp: http-response) -> result<http-response, plugin-error>;
}

interface observer {
    use types.{json-bytes, plugin-error};

    on-event: func(event-type: string, payload: json-bytes) -> result<_, plugin-error>;
    flush:    func() -> result<_, plugin-error>;
}

// ---------- Worlds 声明 ----------

world gateway-base {
    import host;
    export ui-decl;
}

world local-base {
    import host;
    import host-local-probe;
    export ui-decl;
}

world provider-plugin   { include gateway-base; export provider; }
world router-plugin     { include gateway-base; export router; }
world mcp-hub-plugin    { include gateway-base; export mcp-hub; }
world middleware-plugin { include gateway-base; export middleware; }
world observer-plugin   { include gateway-base; export observer; }
world skills-hub-plugin { include local-base;   export skills-hub; }
world agent-plugin      { include local-base;   export agent; }
```

### 3.2 `BodyHandle` 零拷贝流式直通语义

- 宿主为每次请求维护独立的句柄表（上限默认 `64` 个活跃句柄）。
- **直通路径（零拷贝）**：若 `provider` 或 `middleware` 不需要改写 SSE 响应体，直接将 `http-send` 返回的 `body-handle` 原样塞入返回的 `http-response`，宿主直接把底层的 `reqwest` 字节流桥接到 `axum` 响应，数据帧完全不进入 Wasm 线性内存。
- **改写路径（流式管道）**：需转换 SSE 协议方言时，插件调用 `body-new-pipe` 拿到 `(read-handle, write-handle)`，逐块 `body-read-chunk` / `body-write-chunk` 流式变换，最后调用 `body-finish`。
- **防泄漏兜底**：请求作用域结束或 Wasm 实例超时打断时，宿主自动回收该次调用创建的全部未释放句柄。

### 3.3 `provider.quota` 归一化配额契约与双凭据模型

WIT `1.0` 已在 `interface provider` 中声明 `quota: func(provider-id: string, cred: json-bytes) -> result<json-bytes, plugin-error>`（零 ABI 破坏）。宿主管理面通过 `GET /api/v1/providers/quota` 按需并发查询全部已激活的 `provider` 插件，并兼容两种凭据模型：

1. **同凭据 / OAuth 直查（默认）**：如 MiniMax、GLM、OpenDesign 等，直接复用该 `provider-id` 对应的推理 KeyPool（宿主默认传入 `cred = {"pool": "<provider-id>"}`）或插件隔离存储中的 OAuth Token 查询额度，无需用户额外配置管理 Key。
2. **独立管理 Key 池**：如 ZenMux，推理 KeyPool（`zenmux-builder` / `zenmux-payg`）与管理 KeyPool（`zenmux-management`）物理隔离；插件可在 `list-providers` 中可选声明 `quota_pool: "<pool-name>"`（以及可选的 `quota_supported: false` 跳过不支持的供应商）。未配置管理 Key 时返回清晰提示，宿主归类为 `unconfigured` 且完全不影响推理。

#### 归一化返回 JSON 契约

`provider.quota` 成功时返回 UTF-8 JSON 对象，所有字段均为可选、接收方忽略未知字段（与 `providers/zenmux` 及后续官方/社区插件一致）：

```json
{
  "plan": "zenmux-builder",
  "label": "ZenMux Builder Plan",
  "tier": "pro",
  "unit": "Flows",
  "account_status": "healthy",
  "healthy": true,
  "warning": null,
  "expires_at": "2027-01-01T00:00:00Z",
  "currency": "usd",
  "balance": 12.3456,
  "display": "$12.3456",
  "top_up": 10.0,
  "bonus": 2.3456,
  "windows": [
    {
      "name": "5 小时",
      "used": 18,
      "limit": 100,
      "usage_percent": 18.0,
      "resets_at": "2026-12-09T12:00:00Z",
      "remaining_resets": 2
    }
  ]
}
```

- 订阅 / 滚动周期模型填充 `windows`（`usage_percent` 为百分比数值 `0.0..=100.0`；仅已知上限时 `used` / `usage_percent` 可为空；每个窗口可选覆盖外层 `unit` 或设置 `aside: true` 标识视频/图像等附属额度）；按量余额模型填充 `currency` / `balance`（允许负值表示透支）/ `display`（可选 `top_up` / `bonus`）；二者也可并存。
- `plan` 与 `provider_id` 等价兼容；额外字段会保存在宿主响应的 `raw` 中以备诊断。

#### 宿主错误分类与单供应商隔离

- `unsupported` → `status = "unsupported"`（桌面端默认隐藏，避免噪音）。
- `invalid-input` / `needs-reauth` / `auth-expired`（或插件自定义的 `not-found` / `unconfigured` 语义，以及明确提示「未配置/缺少 Key」的鉴权错）→ `status = "unconfigured"`，原样展示已脱敏的配置提示。
- 其余上游失败、超时、无效凭据或插件陷阱 → `status = "error"`，经宿主 `KeyPool` + 凭据词法双层脱敏后单条目隔离上报，绝不拖垮其它供应商的配额查询。

---

## 4. Track B：纯 Rust 稳定 ABI 动态库契约（`rust-dylib`，Post-1.0 可选扩展）

> **范围说明（[ADR-0006](../adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md)）**：本节为 Track B 远期设计蓝图，**不纳入 `zenpie-abi 1.0` 契约冻结范围**。`1.0` 稳定基线仅覆盖 Track A（Core Wasm JSON ABI）与 `declarative`；`zenpie-abi 1.0` 保持 `#![forbid(unsafe_code)]` 且不强绑 `abi_stable` / `async-ffi`。`plugin.toml` 继续保留 `kind = "rust-dylib"` 与 Stage 2 无头拦截守门，未来触发重查条件时再以独立增量扩展 crate（如 `zenpie-abi-sabi`）落地，不破坏 `1.0` 兼容性。

面向需要原生性能或深度平台调用的插件，zenpie 预留基于 **`abi_stable` + `async_ffi` + `libloading`** 的纯 Rust 稳定 ABI 动态库后端，与 Track A 保持 1:1 语义同构：

1. **加载期自动递归布局校验**：所有跨边界类型派生 `#[derive(StableAbi)]`。加载瞬间 `abi_stable` 递归核对宿主与插件两侧每个结构体字段偏移、对齐、枚举判别式、虚表签名与泛型参数，发现任何不匹配立刻返回结构化错误，绝不产生未定义行为（UB）。
2. **`RootModule` + `PrefixRef` 可演进入口**：动态库只导出一个 `ZenpieRootModule` 前缀结构；次版本新增函数指针追加在 `#[sabi(last_prefix_field)]` 之后，旧插件依然可被新宿主无损加载。
3. **`#[sabi_trait]` 跨库 trait 对象**：宿主（`SabiHost_TO`、`SabiLocalProbe_TO`）与插件实例（`SabiPluginInstance_TO`）均通过 `#[sabi_trait]` 传递，自动生成布局受检的虚表。
4. **`#[sabi_extern_fn]` + `catch_unwind` Panic 围栏**：所有跨 FFI 导出函数均用 `#[sabi_extern_fn]` 阻止未捕获 unwind 穿越边界导致 UB；`zenpie-plugin` 宏在内部再包一层 `std::panic::catch_unwind`，把插件逻辑 panic 转为 `RResult::RErr(RPluginError { code: Internal, .. })` 安全回报宿主。
5. **分配器安全类型**：边界禁止裸传 `String` / `Vec` / `Box` / `Result`，统一使用 `RString`、`RVec`、`RBox`、`RArc`、`RResult`、`ROption`、`RStr`、`RSlice`。每个拥有所有权的类型自带创建侧释放虚表，彻底消除 Windows 多 CRT 堆或不同全局分配器下跨库释放崩溃。
6. **无双运行时异步桥接（`async_ffi`）**：异步方法返回 `BorrowingFfiFuture`，由宿主直接在其 `tokio` 线程池上 `poll`，插件无需也不应在内部再拉起独立 `tokio` 运行时。

### 4.1 `zenpie-abi::sabi` 核心骨架（100% 纯 Rust）

```rust
// crates/zenpie-abi/src/sabi.rs
use abi_stable::{
    library::RootModule,
    sabi_trait,
    sabi_types::VersionStrings,
    std_types::{RArc, RBox, ROption, RResult, RSlice, RStr, RString, RVec, Tuple2},
    StableAbi,
};
use async_ffi::BorrowingFfiFuture;

pub type BodyHandle = u32;
pub type BodyWriterHandle = u32;

#[repr(u16)]
#[derive(StableAbi, Clone, Copy, Debug, PartialEq, Eq)]
pub enum RErrorCode {
    NeedsReauth = 1,
    QuotaExhausted = 2,
    Refused = 3,
    DeviceUnavailable = 4,
    StateMismatch = 5,
    AuthExpired = 6,
    InvalidInput = 7,
    Unauthorized = 8,
    CapabilityDenied = 9,
    Timeout = 10,
    Unsupported = 11,
    Internal = 12,
}

#[repr(C)]
#[derive(StableAbi, Clone, Debug)]
pub struct RPluginError {
    pub code: RErrorCode,
    pub message: RString,
    pub retry_after_ms: ROption<u64>,
}

#[repr(C)]
#[derive(StableAbi, Clone, Debug)]
pub struct RHttpHeader {
    pub name: RString,
    pub value: RVec<u8>,
}

#[repr(C)]
#[derive(StableAbi, Clone, Debug)]
pub struct RHttpRequest {
    pub method: RString,
    pub url: RString,
    pub headers: RVec<RHttpHeader>,
    pub body: ROption<BodyHandle>,
    pub timeout_ms: ROption<u32>,
}

#[repr(C)]
#[derive(StableAbi, Clone, Debug)]
pub struct RHttpResponse {
    pub status: u16,
    pub headers: RVec<RHttpHeader>,
    pub body: BodyHandle,
}

#[repr(C)]
#[derive(StableAbi, Clone, Debug)]
pub struct RRequestOutcome {
    pub req: ROption<RHttpRequest>,
    pub short_circuit: ROption<RHttpResponse>,
    pub meta_json: ROption<RVec<u8>>,
}

#[sabi_trait]
pub trait SabiLocalProbe: Send + Sync + 'static {
    fn path_exists(&self, virtual_path: RStr<'_>) -> RResult<bool, RPluginError>;
    fn read_text_file(&self, virtual_path: RStr<'_>, max_bytes: u32)
        -> RResult<ROption<RString>, RPluginError>;
    fn list_dir(&self, virtual_path: RStr<'_>) -> RResult<RVec<RString>, RPluginError>;
    fn probe_binary(&self, binary_name: RStr<'_>) -> RResult<ROption<RVec<u8>>, RPluginError>;
}

#[sabi_trait]
pub trait SabiHost: Send + Sync + 'static {
    fn log(&self, level: u8, target: RStr<'_>, message: RStr<'_>, fields_json: RSlice<'_, u8>);
    fn settings(&self, module_id: RStr<'_>, scope_id: ROption<RStr<'_>>)
        -> RResult<RVec<u8>, RPluginError>;
    fn emit(&self, module_id: RStr<'_>, event_json: RSlice<'_, u8>);
    fn sleep_ms<'a>(&'a self, ms: u64) -> BorrowingFfiFuture<'a, ()>;

    // 纯 Rust reqwest 受控请求与 BodyHandle 流原语
    fn http_send<'a>(&'a self, req: RHttpRequest)
        -> BorrowingFfiFuture<'a, RResult<RHttpResponse, RPluginError>>;
    fn body_from_bytes(&self, data: RSlice<'_, u8>) -> BodyHandle;
    fn body_read_chunk<'a>(&'a self, body: BodyHandle, max_bytes: u32)
        -> BorrowingFfiFuture<'a, RResult<ROption<RVec<u8>>, RPluginError>>;
    fn body_new_pipe(&self) -> Tuple2<BodyHandle, BodyWriterHandle>;
    fn body_write_chunk<'a>(&'a self, writer: BodyWriterHandle, chunk: RSlice<'a, u8>)
        -> BorrowingFfiFuture<'a, RResult<(), RPluginError>>;
    fn body_finish(&self, writer: BodyWriterHandle, err: ROption<RPluginError>);
    fn body_drop(&self, body: BodyHandle);

    // 宿主 KeyPool 与能力槽位总线
    fn keypool_acquire(&self, pool_id: RStr<'_>) -> RResult<RVec<u8>, RPluginError>;
    fn keypool_report(&self, pool_id: RStr<'_>, key_id: RStr<'_>, outcome_json: RSlice<'_, u8>);
    fn bus_invoke<'a>(&'a self, slot: RStr<'a>, method: RStr<'a>, payload: RSlice<'a, u8>)
        -> BorrowingFfiFuture<'a, RResult<RVec<u8>, RPluginError>>;

    // 插件隔离存储
    fn storage_read(&self, key: RStr<'_>) -> RResult<ROption<RVec<u8>>, RPluginError>;
    fn storage_write(&self, key: RStr<'_>, data: RSlice<'_, u8>) -> RResult<(), RPluginError>;
    fn storage_delete(&self, key: RStr<'_>) -> RResult<(), RPluginError>;

    // 仅 zenpie-agent 传入 Some；zenpied 网关宿主固定返回 RNone
    fn local_probe(&self) -> ROption<SabiLocalProbe_TO<'static, RArc<()>>>;
}

#[sabi_trait]
pub trait SabiPluginInstance: Send + Sync + 'static {
    /// 返回实际注册的模块清单 JSON，供加载器核对与 plugin.toml 一致
    fn declared_modules(&self) -> RResult<RVec<u8>, RPluginError>;

    /// 统一控制面派发：覆盖 ui_decl / router / mcp / skills / agent / observer 等 JSON 方法
    fn invoke<'a>(
        &'a self,
        slot: RStr<'a>,
        method: RStr<'a>,
        payload: RSlice<'a, u8>,
    ) -> BorrowingFfiFuture<'a, RResult<RVec<u8>, RPluginError>>;

    /// 数据面流式调用（provider.call）
    fn call_stream<'a>(
        &'a self,
        provider_id: RStr<'a>,
        cred_json: RSlice<'a, u8>,
        req: RHttpRequest,
    ) -> BorrowingFfiFuture<'a, RResult<RHttpResponse, RPluginError>>;

    /// 中间件流式钩子（middleware.on_request / on_response）
    fn intercept_request<'a>(
        &'a self,
        ctx_json: RSlice<'a, u8>,
        req: RHttpRequest,
    ) -> BorrowingFfiFuture<'a, RResult<RRequestOutcome, RPluginError>>;
    fn intercept_response<'a>(
        &'a self,
        ctx_json: RSlice<'a, u8>,
        resp: RHttpResponse,
    ) -> BorrowingFfiFuture<'a, RResult<RHttpResponse, RPluginError>>;
}

#[repr(C)]
#[derive(StableAbi)]
#[sabi(kind(Prefix(prefix_ref = ZenpieRootModule_Ref)))]
#[sabi(missing_field(panic))]
pub struct ZenpieRootModule {
    #[sabi(last_prefix_field)]
    pub instantiate: extern "C" fn(
        host: SabiHost_TO<'static, RArc<()>>,
    ) -> RResult<SabiPluginInstance_TO<'static, RBox<()>>, RPluginError>,
}

impl RootModule for ZenpieRootModule_Ref {
    abi_stable::declare_root_module_statics! { ZenpieRootModule_Ref }
    const BASE_NAME: &'static str = "zenpie_plugin";
    const NAME: &'static str = "zenpie_plugin";
    const VERSION_STRINGS: VersionStrings = abi_stable::package_version_strings!();
}
```

插件侧由 `zenpie-plugin` 宏自动生成 `#[abi_stable::export_root_module]` 与 `#[sabi_extern_fn]` 包装函数，作者无需手写任何 `unsafe` 或 `R*` 转换代码。

---

## 5. 统一作者 SDK（`zenpie-plugin`）：一套源码，双端编译

插件作者只写一套惯用纯 Rust 异步代码，不直接感知 WIT 绑定或 `abi_stable` 细节：

```text
         插件业务代码（实现 McpHubPlugin / AgentPlugin / ProviderPlugin 等纯 Rust trait）
                                              │
                                 zenpie_plugin::export_plugin!
                         ┌────────────────────┴────────────────────┐
        cfg(target_arch = "wasm32")                       cfg(not(target_arch = "wasm32"))
        Core Wasm (wasmi) 桥接胶水（对齐 WIT）             abi_stable RootModule + async_ffi 胶水
                         │                                         │
                         ▼                                         ▼
           plugin.wasm（跨三平台）                     lib/<triple>/*.{dylib,dll,so}
```

### 5.1 示例：MCP Hub 插件提供 `web_search` 工具（一套源码同时编出 Wasm 与 `rust-dylib`）

以下示例展示如何在 `mcp-hub` 中借助 `zenpie-plugin` 复用宿主 `KeyPool` 与受控 `http` 客户端，将联网搜索反射为标准 MCP 工具（`agent-codex` 等本地插件只需把 `McpHubPlugin` 替换为 `AgentPlugin` 并调用 `host.local_probe()`，同样一行宏导出双端产物）：

```rust
use serde::{Deserialize, Serialize};
use zenpie_plugin::prelude::*;

#[derive(Default)]
pub struct SearchMcpHubPlugin;

#[derive(Deserialize)]
struct SearchQuery {
    query: String,
    max_results: Option<u8>,
}

#[derive(Serialize, Deserialize)]
struct SearchOutput {
    items: Vec<serde_json::Value>,
}

#[async_trait]
impl McpHubPlugin for SearchMcpHubPlugin {
    async fn call_tool(
        &self,
        host: &Host,
        _ctx: serde_json::Value,
        tool_id: &str,
        args: serde_json::Value,
    ) -> PluginResult<serde_json::Value> {
        if tool_id != "web_search" {
            return Err(PluginError::invalid_input(format!("unknown tool: {tool_id}")));
        }
        let q: SearchQuery = serde_json::from_value(args).map_err(PluginError::invalid_input)?;
        // 1. 从宿主 KeyPool 领取健康 Key（遵循用户配置的 random / round_robin / failover）
        let lease = host.keypool().acquire("tavily-main")?;

        let body = serde_json::json!({
            "api_key": lease.secret,
            "query": q.query,
            "max_results": q.max_results.unwrap_or(5),
        });
        let req = HttpRequest::post("https://api.tavily.com/search").json(&body)?;

        // 2. 经宿主纯 Rust reqwest 发送（自动核验 http_allow_hosts 与系统代理）
        match host.http().send(req).await {
            Ok(resp) if resp.status() == 200 => {
                host.keypool().report("tavily-main", &lease.key_id, KeyOutcome::ok());
                let out: SearchOutput = resp.into_json().await?;
                Ok(serde_json::to_value(out)?)
            }
            Ok(resp) if resp.status() == 429 => {
                let retry_ms = resp.retry_after_ms();
                host.keypool().report("tavily-main", &lease.key_id, KeyOutcome::rate_limited(retry_ms));
                Err(PluginError::quota_exhausted("tavily rate limited", retry_ms))
            }
            Ok(resp) if resp.status() == 401 => {
                host.keypool().report("tavily-main", &lease.key_id, KeyOutcome::unauthorized());
                Err(PluginError::unauthorized("invalid tavily api key"))
            }
            Ok(resp) => Err(PluginError::internal(format!("upstream status {}", resp.status()))),
            Err(err) => {
                host.keypool().report("tavily-main", &lease.key_id, KeyOutcome::transient_error());
                Err(err)
            }
        }
    }
}

zenpie_plugin::export_plugin!(
    plugin = SearchMcpHubPlugin,
    slots = [mcp],
);
```

同一份源码的双端构建命令：

```powershell
# 1. 编译跨平台 Core WebAssembly 模块（默认推荐分发形态，由 wasmi 执行）
cargo build --target wasm32-unknown-unknown --release

# 2. 按需编译当前平台纯 Rust 稳定 ABI 动态库
cargo build --release
```

---

## 6. 插件打包、GitHub 仓库分发与 `plugin.toml` 清单规范

### 6.1 插件包目录与 `.zenpie-plugin` 归档格式

`.zenpie-plugin` 实质为标准 **`.tar.gz`** 归档，由 `zenpied plugins pack <dir>` 使用纯 Rust **`tar` + `flate2`（`miniz_oxide` / `zlib-rs` 后端）** 生成与解压，零 C 压缩库依赖。

解压安全守门（强制执行）：
- 拒绝包含 `..`、绝对路径、盘符前缀或越界符号链接的归档条目。
- 限制解压后总文件数（默认 `<= 512`）与总解压体积（默认 `<= 64 MiB`），防范压缩炸弹。

无论源 GitHub 仓库采用何种目录分类，安装到本地后宿主一律按全局唯一 `id` 平铺解压至 `<plugins-dir>/<id>/`：

```text
<plugins-dir>/<id>/
├── plugin.toml              # 必选：静态清单，Stage 0 宿主只读此文件（零代码执行）
├── icon.svg                 # 可选：静态图标（<= 32 KB，usvg 清洗去脚本与外链）
├── plugin.wasm              # kind = "wasm" 时的跨平台组件产物
├── lib/                     # kind = "rust-dylib" 时按 target triple 存放动态库
│   ├── aarch64-apple-darwin/lib<name>.dylib
│   ├── x86_64-pc-windows-msvc/<name>.dll
│   └── x86_64-unknown-linux-gnu/lib<name>.so
├── assets/                  # 可选：声明包/混合包附带的静态模板、Skills 或规则文件
└── data/                    # 运行期由宿主按需创建的隔离数据目录（仅 storage = true）
```

### 6.2 GitHub 仓库分发、索引自发现与无密钥签名信任模型

> 完整的 `registry.json` 自动生成流水线、客户端新插件自发现、已装插件版本比对、权限 Diff 审批与秒级回滚流程详见 **[05-plugin-discovery-update.md](05-plugin-discovery-update.md)**。

zenpie 采用去中心化的 **GitHub 仓库分发模式**，官方与社区使用完全相同的安装路径：

1. **官方插件集合仓库**：[`https://github.com/ZenAppDev/zenpie-plugins`](https://github.com/ZenAppDev/zenpie-plugins) 按能力类别分目录维护首批插件（`core/`、`providers/`、`agents/`），并通过根目录 **`registry.json`** 的 `path` 字段将每个插件的全局 `id` 映射到源码子目录与对应 Release 包；桌面端插件中心默认拉取该索引提供一键浏览与安装，安装后仍在本地统一解压到 `<plugins-dir>/<id>/`：

```text
ZenAppDev/zenpie-plugins/
├── core/                           # router-core/ · mcp-hub/ · skills-hub/
├── providers/                      # std/（id: provider-std）
├── agents/                         # opencode/ · claude/ · codex/ · pi/ · dsh/ · zed/（id: agent-opencode .. agent-zed）
└── registry.json                   # 目录索引（记录每个插件的 id、path、slots、download_url 与 sha256）
```

2. **任意社区 GitHub 仓库**：用户可直接粘贴 `https://github.com/<owner>/<repo>`（读取其 `registry.json` 按 `path` 索引的多插件集合、Release `.zenpie-plugin` 资产或仓库根目录 `plugin.toml`）、本地 `.zenpie-plugin` 包，或开发者本机目录 `--dev <dir>`。
3. **无复杂签名体系的透明信任模型**：zenpie **不引入非对称密钥签名或中心化证书链**，避免社区发版门槛与吊销维护成本。安全边界完全由三要素构成：
   - **可追溯来源**：固定记录来源 GitHub 仓库 URL 与 Release Tag。
   - **内容摘要校验**：安装与每次加载均校验整包确定性 **SHA-256**（对应 `registry.json` 或安装确认快照）。
   - **权限清单人工确认**：桌面端以系统级原生对话框（插件无法仿造）清晰列出 `(id, version, source, sha256, kind, capabilities)`；用户确认后写入本地信任账本。凡发生 **SHA-256 变化**、**能力范围扩大**（新增域名、总线槽位、存储或只读路径）或 **`kind` 升级为 `rust-dylib`**，均自动降级为待确认态，必须重新人工确认后方可执行。

`registry.json` 最小结构示例（通过 `path` 对应 `core/`、`providers/`、`agents/` 源码目录）：

```json
{
  "schema_version": 1,
  "updated_at": "2026-12-07T00:00:00Z",
  "plugins": [
    {
      "id": "mcp-hub",
      "name": "MCP Hub",
      "path": "core/mcp-hub",
      "version": "0.1.0",
      "abi_version": "1.0",
      "kind": "wasm",
      "slots": [{ "slot": "mcp", "cardinality": "exclusive" }],
      "repository": "https://github.com/ZenAppDev/zenpie-plugins",
      "download_url": "https://github.com/ZenAppDev/zenpie-plugins/releases/download/mcp-hub-v0.1.0/mcp-hub-0.1.0.zenpie-plugin",
      "sha256": "<64-hex-sha256>"
    },
    {
      "id": "provider-std",
      "name": "Standard Providers",
      "path": "providers/std",
      "version": "0.1.0",
      "abi_version": "1.0",
      "kind": "wasm",
      "slots": [{ "slot": "provider", "cardinality": "multi" }],
      "repository": "https://github.com/ZenAppDev/zenpie-plugins",
      "download_url": "https://github.com/ZenAppDev/zenpie-plugins/releases/download/provider-std-v0.1.0/provider-std-0.1.0.zenpie-plugin",
      "sha256": "<64-hex-sha256>"
    },
    {
      "id": "agent-codex",
      "name": "Codex Agent",
      "path": "agents/codex",
      "version": "0.1.0",
      "abi_version": "1.0",
      "kind": "wasm",
      "slots": [{ "slot": "agent", "cardinality": "multi" }],
      "repository": "https://github.com/ZenAppDev/zenpie-plugins",
      "download_url": "https://github.com/ZenAppDev/zenpie-plugins/releases/download/agent-codex-v0.1.0/agent-codex-0.1.0.zenpie-plugin",
      "sha256": "<64-hex-sha256>"
    }
  ]
}
```

### 6.3 `plugin.toml` 完整 Schema 规范

| 字段 / 表 | 类型 | 必填 | 说明与约束 |
| --- | --- | --- | --- |
| `schema_version` | `u32` | 是 | 清单格式版本，当前固定为 `1` |
| `id` | `string` | 是 | 全局唯一插件标识，正则 `^[a-z0-9][a-z0-9-]{1,62}$` |
| `name` | `string` | 是 | 展示名称（1–64 字符） |
| `version` | `string` | 是 | 语义化版本号（SemVer，如 `"1.0.0"`） |
| `abi_version` | `string` | 是 | 兼容的 `zenpie-abi` 主次版本（当前仅支持 `"1.0"` 及后续 `1.x`，预发布 `"0.1"` 已退役，见 [core-wasm-abi.md §11](../specs/core-wasm-abi.md)） |
| `decl_version` | `string` | 否 | 声明式 UI 协议版本（当前仅支持 `"1.0"` 及后续 `1.x`；无 UI 插件可省略） |
| `kind` | `string` | 是 | `"declarative"` \| `"wasm"` \| `"rust-dylib"` |
| `activation` | `string` | 是 | `"eager"`（随宿主即刻实例化）\| `"lazy"`（首次命中才实例化；可被用户在界面按静/动态策略覆盖） |
| `repository` | `string` | 是 | 来源 GitHub 仓库 HTTPS URL |
| `description` | `string` | 是 | 一句话功能说明（<= 200 字符） |
| `license` | `string` | 否 | SPDX 许可证标识（如 `"MIT"`、`"Apache-2.0"`） |
| `min_host_version` | `string` | 否 | 最低要求的 `zenpie` 宿主版本 |
| `[[modules]]` | array | 是 | 至少 1 项：`slot`（7 类槽位之一）、`name`（模块名）、`cardinality`（`"exclusive"` \| `"multi"`，必须匹配该槽位内置约束） |
| `[ui]` | table | 否 | `nav_slot`（`"capability"` 仅独占槽位可用 \| `"none"`）、`layout`（`master_detail` \| `grid_cards` \| `form_settings` \| `dashboard`）、`label`、`icon`（默认 `"icon.svg"`） |
| `[capabilities]` | table | 是 | 最小权限声明（缺省全部为空/`false`，未声明项一律拒绝）：`http_allow_hosts`（HTTPS 主机白名单）、`use_slots`（可调用的能力总线槽位）、`storage`（是否开放 `data/` 隔离 KV）、`agent_paths`（本地只读探测路径白名单，仅 `skills`/`agent` 可用）、`probe_binaries`（允许探测版本的 CLI 二进制名，仅本地槽位可用） |
| `[limits]` | table | 否 | 插件自声明资源期望（`max_memory_mb`、`call_timeout_ms`、`idle_reclaim_secs`），受宿主硬上限钳制 |

**清单结构与完整样例**：完整字段定义以 [`crates/zenpie-host/src/manifest.rs`](../../crates/zenpie-host/src/manifest.rs) 为准，完整可解析样例见 [`crates/zenpie-host/tests/manifest.rs`](../../crates/zenpie-host/tests/manifest.rs)（`mcp-hub` 网关独占 Wasm 插件清单）。一份合规 `1.0` 清单由顶层元信息（`schema_version = 1`、`abi_version = "1.0"`、`decl_version = "1.0"`、`kind`、`activation` 等）与以下四个区块组成：

- `[[modules]]`：至少一条 `{ slot, name, cardinality }`，且 `cardinality` 必须与槽位基数一致。
- `[ui]`：声明 `nav_slot`（仅独占槽位可用 `"capability"`）、`layout`、`label` 与 `icon`。
- `[capabilities]`：最小权限白名单（`http_allow_hosts`、`use_slots`、`storage`、`agent_paths`、`probe_binaries`）。
- `[limits]`：期望的 `max_memory_mb`、`call_timeout_ms`、`idle_reclaim_secs`（运行时受宿主硬上限钳制）。

> 本地 Agent 插件（如 `agent-codex`）示例差异：`[[modules]]` 为 `slot = "agent"`、`cardinality = "multi"`；`[ui]` 必须设 `nav_slot = "none"`（自动聚合进「Agent 接入」卡片页）；`[capabilities]` 声明 `agent_paths = ["$HOME/.codex/**"]`、`probe_binaries = ["codex"]`、`http_allow_hosts = []`。

---

## 7. 7 阶段加载器生命周期（`zenpie-host::loader`）

```text
[Stage 0/1: 静态扫描] ──▶ [Stage 2: 权限/哈希/基数守门] ──▶ [Stage 3: 懒准备与平台缓存]
  只读 plugin.toml          校验 ABI/独占冲突/宿主策略        lazy 停在 Dormant 待命态
  计算联合 SHA-256          比对信任账本，未确认则停在         Wasm: wasmi::Module 内存字节码
  零代码执行！              PendingConfirmation               Dylib: 独立 inode 副本拷贝
                                                                         │
      ┌──────────────────────────────────────────────────────────────────┘
      ▼
[Stage 4: 布局核验与实例化] ──▶ [Stage 5: 隔离执行与闲置回收] ──▶ [Stage 6: 热重载与排空退役]
  Wasm: StorePool + Fuel/内存     逐次拦截越权网络/总线/探测         侧建 gen+1，原子切流
  Dylib: abi_stable 布局核验      lazy 实例闲置超时自动休眠          Wasm: 排空后 100% 释放
  校验实际模块 == plugin.toml                                        Dylib: 析构实例，不 dlclose
                                                                         │
      ┌──────────────────────────────────────────────────────────────────┘
      ▼
[Stage 7: 单插件崩溃探针隔离与 3 次全局安全模式]
  加载前 fsync loading-probe.json：初始化崩溃精准隔离该插件（Quarantined）
  60s 内连续崩溃 3 次：自动进入全局 Safe Mode，停用第三方插件并保留修复入口
```

### Stage 0 / 1：静态扫描与确定性摘要
- 宿主扫描 `<plugins-dir>`，**只读取 `plugin.toml` 并校验必需文件存在性**，绝不执行任何插件代码。
- 按规范排序计算 `plugin.toml` + `plugin.wasm`（或当前平台动态库）+ `assets/` 的确定性联合 **SHA-256**，耗时毫秒级，确保数百个未激活插件也不拖慢启动。

### Stage 2：权限、哈希、策略与独占基数守门
- 校验 `schema_version`、`abi_version`、`decl_version` 与宿主兼容矩阵。
- 校验宿主策略：例如远端无头 `zenpied` 默认 `--allow-dylib-plugins=false`，直接拒绝 `rust-dylib`。
- 校验槽位基数：同一 `exclusive` 槽位若检测到多个 `active` 标记，立即报错 `exclusive_slot_conflict` 并保持未激活态。
- 比对本地信任账本 `(id, version, source, sha256, kind, capabilities)`：首次安装、哈希变更或权限扩张均进入 `PendingConfirmation`，等待用户经原生对话框或 CLI `zenpied plugins confirm` 放行。

### Stage 3：懒加载准备与三平台缓存
- **懒加载待命（`Dormant`）**：`activation = "lazy"` 的插件在启动期只注册元数据与路由/菜单声明，不分配运行时内存；首次命中时通过 single-flight 锁触发实例化，防止并发请求重复初始化。
- **Wasm `wasmi::Module` 字节码共享缓存**：首次加载时调用 `wasmi::Module::new` 在毫秒级编译为紧凑寄存器字节码并常驻 `Arc<Module>` 供 `StorePool` 复用（冷启 `< 5 ms`，零磁盘平台指纹序列化）。
- **动态库独立 inode 副本加载**：加载 `rust-dylib` 前复核 SHA-256，并将二进制复制到全新文件路径 `<cache-dir>/dylib/<id>-<sha256>-<gen>.{dylib,dll,so}` 后再调用 `libloading` 加载：
  - **macOS Apple Silicon**：彻底避免原地覆写已映射的 `.dylib` 触发内核代码签名页失效导致进程直接被 `SIGKILL` / `SIGBUS` 强杀。
  - **Windows**：彻底避免正在运行的 `.dll` 文件锁死导致无法覆盖升级或卸载源目录文件。
  - 旧代缓存文件在下次进程冷启动时自动清扫。

### Stage 4：布局核验与实例化
- **Wasm 路径**：按 `[capabilities]` 仅绑定已授权的宿主导入函数，构造带 `ResourceLimiter`（默认线性内存上限 `64 MiB`、表大小上限）与 `Config::consume_fuel(true)` 计费预算的 `StorePool` 实例池，经 `Func::call_resumable` 桥接异步宿主调用。
- **`rust-dylib` 路径**：调用 `abi_stable::library::lib_header_from_path` 执行整棵 Rust 类型树递归布局核验 → 取出 `ZenpieRootModule_Ref` → 在 panic 围栏内调用 `instantiate(host)` 拿到 `SabiPluginInstance_TO`。
- **声明一致性核验**：实例化后立即比对插件导出的接口/模块列表与 `plugin.toml` 的 `[[modules]]`，不匹配则拒绝上线，防止清单伪报。

### Stage 5：隔离执行与闲置回收
- 每次 `http-send`（核验 `http_allow_hosts` 与非私有 IP 策略）、`bus-invoke`（核验 `use_slots`）、`storage-*`（核验 `storage = true` 与键名约束）及 `host-local-probe`（核验规范化后的真实路径在 `agent_paths` 白名单内，防符号链接逃逸）均由宿主侧守门。
- 每次调用受资源与超时约束：Wasm 靠 Fuel 指令预算耗尽在解释器指令边界安全中止，并在宿主异步挂起期间叠加 `tokio::time::timeout`；`rust-dylib` 靠宿主 `tokio::time::timeout` 包裹 `BorrowingFfiFuture`。
- **闲置回收**：`lazy` 插件在连续 `idle_reclaim_secs` 无调用后自动释放 `StorePool` 实例（及 `mcp-hub` 懒启动的 stdio 子进程），保留内存中的 `Arc<wasmi::Module>` 以便下次瞬时实例化。

### Stage 6：无停机热重载与排空退役
- 触发 `reload`、升级或独占槽位切换时，加载器先在旁路完整走完新版本（`gen + 1`）的 Stage 1–4；任何一步失败均不切换现有流量。
- 就绪后通过 `ArcSwap` 原子切换路由指针，新请求落入 `gen + 1`，旧代 `gen` 依据在途请求计数器等待排空（带排空上限超时）。
- **排空后清理**：
  - **Wasm**：在途归零后直接 `drop` 整个 `StorePool` 与 `Module`，100% 回收内存与句柄。
  - **`rust-dylib`**：在途归零后 `drop(SabiPluginInstance_TO)` 释放业务状态，**刻意保留操作系统动态库句柄直至宿主进程退出，绝不在运行期调用 `dlclose` / `FreeLibrary`**（规避线程局部存储析构、异步任务悬空函数指针与已卸载代码页崩溃）；若同一会话累计重载代数过多（如 `>= 8`），在界面温和提示适时重启宿主。

### Stage 7：单插件初始化崩溃探针与 3 次全局安全模式
- **单插件崩溃探针隔离**：在加载原生 `rust-dylib`（或首次编译执行）前，宿主先原子写入 `<state-dir>/loading-probe.json`（含 `plugin_id`、`version`、`sha256`、`timestamp`）并 `fsync`；实例化成功后立刻删除该探针文件。若进程在初始化期发生段错误或强制中止，下次启动检测到残留探针即自动将该 `(plugin_id, sha256)` 标为 **`Quarantined`（已隔离）** 并跳过加载，仅隔离故障插件而不拖垮全局。
- **3 次 / 60 秒全局安全模式（Safe Mode）**：宿主在运行期维护滚动启动时间戳窗口；若 **60 秒内发生连续 3 次非正常退出**（例如原生动态库在运行期偶发崩溃），下次启动自动进入 **全局 Safe Mode**——跳过全部第三方插件，仅拉起最小管理面、桌面端插件中心与 `zenpied safe-mode status|clear` 修复指令，供用户查看诊断、禁用/移除问题插件后手工退出安全模式。

---

## 8. ABI 版本演进与一致性测试（`zenpie-plugin-test`）

### 8.1 三维独立版本演进与 `1.0` 冻结清单

| 版本维度 | 控制范围 | 兼容演进策略 |
| --- | --- | --- |
| **`schema_version`** | `plugin.toml` 与 `registry.json` 格式 | 整数递增；未知可选字段忽略并告警，不破坏旧清单 |
| **`abi_version`** | `wit/zenpie-plugin.wit` 与 Core Wasm JSON ABI（[core-wasm-abi.md](../specs/core-wasm-abi.md)） | `0.x` 允许次版本调整；`1.0` 定版范围限定为 Track A Core Wasm + `declarative`（[ADR-0006](../adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md)），此后采用 SemVer：次版本仅允许 WIT 新增可选接口/方法与 record 尾部可选字段，主版本变更方可删改已有签名 |
| **`decl_version`** | `zenpie-decl` 声明式 UI 节点与 `SyncPlan` JSON | 经 JSON 过边界，全部枚举带 `#[non_exhaustive]`，桌面端对未知节点自动降级为 `Node::Unknown`，新插件可安全跑在旧版桌面端上 |

**`api` / `abi` / `decl` 定版 `1.0` 代码冻结清单（遵循 [ADR-0006](../adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md)，已于宿主 v0.3.0 落地）**：
- `wit/zenpie-plugin.wit` 升级至 `package zenpie:plugin@1.0.0;`；
- `zenpie-abi::core` 冻结 `ABI_VERSION = "1.0"`、`WIT_PACKAGE = "zenpie:plugin@1.0.0"`、`ABI_MODULE = "zenpie:abi@1.0"`，保持 `#![forbid(unsafe_code)]` 且不引入 `abi_stable` / `async-ffi`；
- `zenpie-decl` 冻结 `DECL_VERSION = "1.0"`，全部枚举保留 `#[non_exhaustive]` + `Unknown` 降级路径；
- `zenpie-api` 冻结 `1.0` 管理面数据契约与宽容反序列化约定；
- `zenpie-abi`、`zenpie-decl`、`zenpie-api`、`zenpie-plugin`、`zenpie-plugin-test` 的 crate 版本独立为 `1.0.0`，不再跟随宿主工作区版本（发版脚本只改写与工作区同版本的内部 crate）；CI `publishable` 对五者执行 `cargo package`，不再被 Track B 阻塞。

**版本代演进**（[ADR-0011](../adr/0011-Version-contract-crates-at-1-0-and-retire-ABI-0-1.md)）：预发布 `0.1` 兼容代已退役，宿主当前仅登记 `1.0` 代（[core-wasm-abi.md §11](../specs/core-wasm-abi.md)）；`abi_version = "0.1"` 与 `decl_version = "0.1"` 的旧插件不再加载，后续 `1.x` 次版本演进继续通过 `GENERATIONS` 保持同主版本向下兼容。

**Rust 侧结构体演进约定（`1.x` 内不破坏下游编译）**：
- 契约 crate 的公开结构体全部实现 `Default`；`1.x` 只追加带 `#[serde(default)]` 的字段，不删除、不改名、不改类型；
- 下游（插件、桌面端、社区工具）构造这些结构体时写 `..Default::default()`，追加字段不会导致编译失败；
- 公开枚举全部 `#[non_exhaustive]`，`1.x` 只追加变体；下游 `match` 必须保留通配分支。

### 8.2 插件一致性测试套件（`zenpie-plugin-test`）

独立发布的 `zenpie-plugin-test` crate 为官方与社区插件作者提供开箱即用的 `FakeHost` 与标准化合规测试套件，插件仓库只需在 `tests/` 与 CI 中引入即可自动覆盖：

1. **清单与导出一致性校验**：验证 `plugin.toml` 的 `[[modules]]`、`slot`、`cardinality`、`[ui].nav_slot` 与插件实际注册模块完全一致。
2. **越权能力拦截测试**：在 `FakeHost` 中关闭某项能力（如移除 `http_allow_hosts` 目标域名或 `use_slots` 槽位），断言插件正确处理 `CapabilityDenied` 而不 panic 或死循环。
3. **独占槽位互斥测试**：校验双独占插件并存激活时精确返回 `exclusive_slot_conflict`，且原子切换不丢在途请求。
4. **错误与 Panic 边界围栏测试**：向插件注入畸形 JSON / 上游超时 / 主动触发 panic，断言 Wasm Trap 与异常均被安全捕获并转为 `PluginError`，绝不击穿宿主进程。
5. **流式 `BodyHandle` 泄漏与取消测试**：在流式中途取消或返回错误，断言所有申请的 `BodyHandle` / `BodyWriterHandle` 在调用结束后计数归零。
6. **声明式 UI 与图标规范快照测试（`dump_decl`）**：调用 `describe` / `render_view` 生成 `insta` 快照，自动校检单页节点数 `<= 300`、树深度 `<= 6`、`icon.svg <= 32 KB` 且无脚本标签，可配合 `tools/zenpie-preview` 离线预览布局。
7. **双宿主同构回归测试（`1.0` 基线）**：同一份 `plugin.wasm` / `declarative` 夹具在 `FakeHost` 与真实 `zenpie-host` Core Wasm 运行时上执行，确保权限拦截、错误码、槽位互斥与降级语义 100% 一致（`plugin.wasm` 与 `rust-dylib` 双产物回归仅适用于未来显式开启 Post-1.0 Track B 扩展的插件与宿主，见 [ADR-0006](../adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md)）。
