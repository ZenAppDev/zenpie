# Core Wasm ABI 规范（`zenpie:plugin@1.0.0` on `wasmi`）

> 状态：**v1.0 定版**（2026-12-08，[ADR-0006](../adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md) 范围：Track A Core Wasm + `declarative`），变更档位 **L2（公共 ABI）**。
> 自 v1.0 起按 SemVer 演进（[03-plugin-abi.md §8.1](../architecture/03-plugin-abi.md)）；预发布 `0.1` 兼容代已退役，见 §11。
> 上位约束：[ADR-0002](../adr/0002-Use-wasmi-for-pure-Rust-zero-C-Wasm-plugins.md)、[03-plugin-abi.md §3 / §7](../architecture/03-plugin-abi.md)。
> 实测依据：[wasmi spike 实测报告](../knowledge/wasmi-spike-results.md)（`spikes/wasmi/`）。

ADR-0002 定案用 `wasmi` 执行 Core Wasm（`wasm32-unknown-unknown`），并规定「WIT 是接口真源、控制面走线性内存 JSON」。
但 `wasmi` 没有 Component Model，也就没有现成的 Canonical ABI 把 WIT 落到 Core Wasm。
本规范补上这一层：**`wit/zenpie-plugin.wit` 里的每个函数，在 Core Wasm 上长什么样、参数怎么编码、内存归谁、何时挂起**。
宿主（`zenpie-host`）与插件 SDK（`zenpie-plugin::export_plugin!`）都以本文为准。

## 0. 设计目标与非目标

| 目标 | 落到本规范的做法 |
| --- | --- |
| **机械映射**：WIT 新增函数不需要逐个手写 ABI | 全部函数默认走同一种 JSON 调用约定（§5），仅 §5.3 列出的数据面函数例外 |
| **兼容 `call_resumable` 挂起**：宿主 IO 异步完成期间不回调插件 | 导入函数的返回数据放在宿主侧「收件箱」，由插件主动取回（§5.2），宿主从不在插件挂起时调用插件导出 |
| **零代码执行识别**：Stage 4 实例化前就能判定 ABI 版本与 world | 插件携带 `zenpie:abi` 自定义段（§2），宿主只解析不执行 |
| **可演进**：次版本给 record 追加可选字段不破坏旧插件 | JSON 对象按字段名编码，接收方忽略未知字段（§4） |
| **语言无关**：非 Rust 语言也能写插件 | 只依赖 Core Wasm + 线性内存 + UTF-8 JSON，无 Rust 专属布局 |
| **给 Component Model 留路**：`wasmi` 将来支持 CM 时迁移成本低 | 导入/导出命名沿用 CM 的 Core 命名约定（§3） |

**非目标**：Canonical ABI、WASI（P1/P2 均不提供）、多线程与共享内存、`memory64`、SIMD。

## 1. 模块形态

- **编译目标**：`wasm32-unknown-unknown`，产物为单个 Core Wasm 模块 `plugin.wasm`。
- **特性基线**：以仓库工具链（`rust-toolchain.toml`，`nightly` 渠道）下该目标的默认特性为准；宿主 `wasmi::Config` 不开启 `simd` 与 `memory64`，越界特性在 `Module::new` 校验阶段直接拒绝。实测 Rust 1.100.1 默认产物可直接通过校验（见实测报告）。
- **只允许函数导入**：不得导入 memory / table / global。
- **禁止 `start` 段**：实例化不得执行任何插件代码；初始化逻辑放在第一次导出调用里（SDK 惰性完成）。
- **必须导出**：

| 导出名 | Core 签名 | 说明 |
| --- | --- | --- |
| `memory` | `memory`（32 位） | 唯一线性内存；上限受宿主 `ResourceLimiter` 约束（默认 `max_memory_mb = 64`） |
| `zenpie_alloc` | `(size: i32, align: i32) -> i32` | 在插件内存中分配 `size` 字节；失败返回 `0` |
| `zenpie_free` | `(ptr: i32, size: i32, align: i32)` | 释放 `zenpie_alloc` 或导出返回值分配的内存 |

> 有意不用 Canonical ABI 的 `cabi_realloc` 名字：避免 `wasm-tools component new` 之类工具把本模块误认成 CM 核心模块。

## 2. 自定义段 `zenpie:abi`（零代码执行识别）

模块必须且只能包含一个名为 `zenpie:abi` 的自定义段，载荷为 UTF-8 JSON：

```json
{"abi":"1.0","wit":"zenpie:plugin@1.0.0","worlds":["mcp-hub-plugin"],"sdk":"zenpie-plugin/1.0.0"}
```

| 字段 | 含义 | 宿主校验 |
| --- | --- | --- |
| `abi` | 本规范版本（`major.minor`） | 与 `plugin.toml` 的 `abi_version` 一致，且在宿主兼容矩阵内（[03-plugin-abi.md §8.1](../architecture/03-plugin-abi.md)） |
| `wit` | 对应的 WIT 包标识 | 宿主已注册该版本的导入实现 |
| `worlds` | 插件实现的 world 列表 | 覆盖 `plugin.toml` 全部 `[[modules]]` 的槽位 |
| `sdk` | 生成该模块的 SDK 与版本 | 仅用于诊断，不参与判定 |

SDK 通过 `#[unsafe(link_section = "zenpie:abi")]` 静态数组写入该段。宿主读取时只解析模块字节，不实例化。

## 3. 命名约定

与 Component Model 的 Core 模块命名约定保持一致，便于将来迁移：

| 方向 | 模块名 / 导出名 | 示例 |
| --- | --- | --- |
| 宿主导入（WIT `import` 接口） | 模块 `zenpie:plugin/<interface>@<version>`，字段为 WIT 函数名（kebab-case） | `("zenpie:plugin/host@1.0.0", "http-send")` |
| 插件导出（WIT `export` 接口） | `zenpie:plugin/<interface>@<version>#<function>` | `zenpie:plugin/mcp-hub@1.0.0#call-tool` |
| ABI 运行时导入（不在 WIT 内） | 模块 `zenpie:abi@1.0`：`take`（§5.2）、`return`（§5.6） | `("zenpie:abi@1.0", "take")` |

**只允许上述三类导入模块**。出现 `env`、`wasi_snapshot_preview1`、`__wbindgen_placeholder__` 等任何其他模块，Stage 4 以 `abi_import_unknown` 拒绝，并在诊断中提示「插件依赖了 WASI / wasm-bindgen，请改用 `zenpie-plugin` 提供的宿主能力」。

## 4. 值编码：WIT 类型 → JSON

控制面载荷统一为 UTF-8 JSON（无 BOM）。一次调用的全部参数编码为**一个 JSON 对象**，键为 WIT 参数名（kebab-case）。

| WIT 类型 | JSON 编码 | 备注 |
| --- | --- | --- |
| `bool` / `string` | `true` / `"..."` | |
| `u8` `u16` `u32` `s32` | number | |
| `u64` `s64` | number | 绝对值必须 `<= 2^53 - 1`，超出视为 ABI 违规 |
| `json-bytes`（`list<u8>` 别名） | **原样内联的 JSON 值** | 必须是合法 JSON；宿主在出入口校验 |
| 其他 `list<u8>` | 标准 Base64 字符串（带填充） | 仅出现在 `http-header.value`、`load-asset` 返回值等小载荷；大块字节走 §5.3 |
| `list<T>` / `tuple<...>` | array | |
| `option<T>` | `T` 或 `null` | 禁止嵌套 `option<option<T>>`（契约测试拦截） |
| `record` | object，键为字段名（kebab-case） | **接收方必须忽略未知字段**；缺失的 `option` 字段视为 `null` |
| `enum` | 字符串，取 case 名（kebab-case） | 未知 case 按 `internal` 处理并记录告警 |
| `result<T, E>` | `{"ok": T}` 或 `{"err": E}` | `result<_, E>` 成功时为 `{"ok": null}` |
| 无返回值 | 无载荷 | 见 §5.1 返回值 `0` |
| `body-handle` / `body-writer-handle` | number（`u32`） | 句柄仅在当次调用作用域内有效（[03-plugin-abi.md §3.2](../architecture/03-plugin-abi.md)） |

单条消息默认上限 **16 MiB**（宿主可配）。WIT 中出现上表以外的类型（`variant`、`flags`、`resource`、`stream`、`future`、`char`、浮点）时，`zenpie-abi` 的契约测试直接失败——先扩展本表，再改 WIT。

## 5. 调用约定

### 5.1 插件导出（宿主 → 插件）

每个 WIT 导出函数的 Core 签名固定为 **`(args_ptr: i32, args_len: i32) -> i64`**。

```text
宿主                                                   插件
 │ 1. 序列化参数对象 → n 字节                              │
 │ 2. ptr = zenpie_alloc(n, 1)；写入参数         ───────▶  │
 │ 3. r = <export>(ptr, n)                       ───────▶  │ 参数缓冲区所有权转交插件，由插件释放
 │                                                        │ 期间可多次调用宿主导入（每次都可能挂起）
 │ 4. r == 0：无返回值（仅限 WIT 无返回类型的函数）   ◀──── │
 │    否则 ptr = r >> 32，len = r & 0xFFFF_FFFF            │
 │ 5. 复制 [ptr, ptr+len) 后调用 zenpie_free(ptr, len, 1)   │
```

返回载荷是该函数 WIT 返回类型的 JSON 编码；`result<..>` 返回值即 `{"ok"}` / `{"err"}` 信封。

### 5.2 宿主导入：JSON 约定（默认）

除 §5.3 列出的数据面函数外，所有宿主导入的 Core 签名固定为 **`(args_ptr: i32, args_len: i32) -> i64`**：

1. 插件把参数对象写入自己的内存，传入 `(ptr, len)`。宿主只读、不保留指针；调用返回后插件自行释放。
2. 宿主完成调用（可能先挂起、异步完成后再恢复），把**完整的 WIT 返回值 JSON**（含 `result` 信封）放入该实例唯一的**收件箱**，返回其字节长度 `n`；无返回值的函数返回 `0`。
3. `n > 0` 时，插件分配 `n` 字节并调用 `("zenpie:abi@1.0", "take")(ptr: i32, len: i32)` 取回；`len` 必须等于 `n`，取回后收件箱清空。
4. 插件在取回前又发起下一次导入调用时，宿主丢弃未取回的内容；导出调用结束时收件箱一并清空。

**为什么用收件箱而不让宿主直接写插件内存**：宿主要写插件内存，就得先调用插件的 `zenpie_alloc`，而此时插件正挂起在导入调用里。实测 `wasmi` 允许这种重入（[实测报告 M10](../knowledge/wasmi-spike-results.md)），但两种方案都要多一次边界穿越与一次拷贝，开销相同。收件箱换来「插件挂起期间宿主不执行任何插件代码」这条不变量：fuel 计量与陷阱归属都只对应一次导出调用，也不要求非 Rust 语言的插件运行时保证分配器在挂起点可重入。

### 5.3 宿主导入：数据面原始字节约定

以下函数的载荷是不透明字节，Base64 + JSON 会让流式改写路径多出编解码与拷贝，因此单独规定 Core 签名。返回值统一使用 **i64 状态字**：

| 状态 | 编码 | 含义 |
| --- | --- | --- |
| `OK(n)` | `r >= 0` | 成功；`n` 的含义见各函数 |
| `NONE` | `r == i64::MIN` | `option` 为空（如流结束、键不存在） |
| `ERR(n)` | `r < 0` 且 `r != i64::MIN` | 失败；收件箱中有 `n = -r` 字节的 `plugin-error` JSON，用 `take` 取回 |

| WIT 函数 | Core 签名 | 语义 |
| --- | --- | --- |
| `body-from-bytes(data) -> body-handle` | `(ptr, len) -> i32` | 返回新句柄 |
| `body-read-chunk(body, max-bytes)` | `(body, buf_ptr, buf_cap) -> i64` | 插件提供 `buf_cap = max-bytes` 的缓冲区；`OK(n)` 为写入字节数（`n >= 1`），`NONE` 为流结束 |
| `body-new-pipe()` | `() -> i64` | 高 32 位读句柄，低 32 位写句柄 |
| `body-write-chunk(writer, chunk)` | `(writer, ptr, len) -> i64` | `OK(0)` 或 `ERR(n)` |
| `body-finish(writer, err)` | `(writer, err_ptr, err_len) -> ()` | `err_len == 0` 表示正常结束，否则为 `plugin-error` JSON |
| `body-drop(body)` | `(body) -> ()` | |
| `storage-read(key)` | `(key_ptr, key_len) -> i64` | `OK(n)` 值在收件箱（`n = 0` 为空值，无需 `take`）；`NONE` 键不存在 |
| `storage-write(key, data)` | `(key_ptr, key_len, data_ptr, data_len) -> i64` | `OK(0)` 或 `ERR(n)` |
| `storage-delete(key)` | `(key_ptr, key_len) -> i64` | `OK(0)` 或 `ERR(n)` |

所有指针参数都是插件内存中的 UTF-8 字符串或字节，宿主只读。除上表外的函数一律走 §5.2；往该表增删函数属于 ABI 变更。

### 5.4 挂起、重入与并发

- **任何导入都可能挂起**：宿主以 `wasmi` 的 resumable host trap 实现异步 IO；对插件而言所有导入都是同步阻塞调用。
- **实例不可重入**：一个实例同一时刻最多执行一个导出调用；挂起期间宿主不得调用该实例的任何导出（含 `zenpie_alloc`）。并发度等于实例数，实例池策略不在本规范内（见 §9）。
- **`bus-invoke` 回环**：总线调用若路由回同一插件，宿主必须派发到另一个空闲实例，没有空闲实例时返回 `refused`，不得等待当前实例（会死锁）。
- **SDK 异步语义**：`zenpie-plugin` 在 Wasm 端对作者仍暴露 `async fn`，由单线程轮询器驱动；因为导入都是阻塞调用，`join!` 之类组合子实际顺序执行。SDK 文档必须写明这一点。

### 5.5 Fuel、陷阱与实例作废

- **fuel 只当分片计数器，超时一律看墙钟**：宿主每次进入或恢复插件执行前设置 **1 M fuel** 的分片；分片用尽时 `wasmi` 产生可恢复的 `OutOfFuel`，宿主核对墙钟超时，未超时则让出 tokio 线程后续上下一片。实测 fuel 与墙钟的换算随负载变化约 2 倍（6–11 M fuel/ms），用总 fuel 表达超时并不可靠；而 1 M 分片下同线程其他任务的调度延迟与空载基线无差别，分片开销可以忽略（[实测报告 M7 / M8](../knowledge/wasmi-spike-results.md)）。
- 超时在分片边界与挂起点判定，超出量不超过一个分片（约 0.1–0.2 ms）。
- 插件陷阱（`unreachable`、越界访问、栈溢出、超时中止）一律转为 `plugin-error`：超时类为 `timeout`，其余为 `internal`。**发生陷阱的实例立即作废，不再复用**，下次调用从 `Arc<wasmi::Module>` 重新实例化。
- Rust 插件在 `wasm32-unknown-unknown` 上 `panic = abort`，panic 即陷阱。SDK 安装 panic hook，在陷阱前经 `log` 导入把 panic 信息交给宿主，保证诊断不丢。
- **ABI 违规**（越界指针、非 UTF-8、非法 JSON、`take` 长度不符、未知导入模块）一律按陷阱处理，不尝试容错。

### 5.6 提前返回与流式改写

WIT 中 `provider.call`、`middleware.on-response` 等函数返回 `http-response`，而流式改写需要在**返回响应头之后继续写响应体**。如果插件只能在导出函数结束时返回，响应头就要等整条流处理完才能发出，流式输出退化成整体返回。

为此提供 ABI 运行时导入 **`("zenpie:abi@1.0", "return")(ptr: i32, len: i32)`**，语义与 Component Model 的 `task.return` 一致：

1. 插件在导出执行中途调用 `return`，把该函数完整的 WIT 返回值 JSON（与 §5.1 的返回载荷格式相同）交给宿主。宿主复制后即可把结果交给调用方（例如立刻向客户端发出响应头），插件继续执行。
2. 调用过 `return` 的导出，函数本身必须返回 `0`；同一次导出调用内第二次调用 `return`，或调用过 `return` 后又返回非 `0`，都属于 ABI 违规。
3. `return` 之后实例仍被本次调用占用，直到导出函数真正返回；典型用法是继续 `body-read-chunk` → 转换 → `body-write-chunk`，最后 `body-finish`。管道写满时 `body-write-chunk` 挂起插件，形成背压。
4. **超时语义**：调用 `return` 之前适用 `call_timeout_ms`。之后进入流式阶段，改为「无进展超时」：连续一段时间既没有读到上游分片、也没有写出分片才判定超时（默认值随第 5 项一并确定）。流式阶段整体时长不设上限，由上游或客户端断开来结束。
5. 插件在 `return` 之后发生陷阱时，宿主以该次调用的 `body-finish(err)` 语义结束管道（下游收到带错误的流结尾），实例照常作废。

实测：2000 个 SSE 事件的改写中，响应头 70 µs 即交还宿主，每个事件附加约 15 µs（[实测报告 M6](../knowledge/wasmi-spike-results.md)）。

## 6. 内存所有权总表

| 缓冲区 | 分配方 | 释放方 |
| --- | --- | --- |
| 导出参数 | 宿主经 `zenpie_alloc` 分配在插件内存 | 插件（SDK） |
| 导出返回值 | 插件 | 宿主复制后调用 `zenpie_free` |
| 导入参数 | 插件 | 插件，在导入返回后 |
| 导入返回值（收件箱） | 宿主（宿主内存） | `take` 复制进插件缓冲区后由宿主清空 |
| `body-read-chunk` 缓冲区 | 插件 | 插件 |
| `return` 载荷（§5.6） | 插件 | 插件，在 `return` 返回后（宿主已复制） |

宿主不得跨挂起点持有插件内存的切片：恢复执行后线性内存可能已增长，必须重新借用。

## 7. 宿主加载校验（Stage 4，实例化之前）

按顺序执行，任一失败即拒绝上线并给出结构化诊断：

1. `zenpie:abi` 段存在且唯一、JSON 合法、`abi` 兼容、`worlds` 覆盖 `plugin.toml` 的全部槽位（§2）。
2. 导入模块只属于 §3 的三类；每个导入都在所声明 world 的导入集合内，Core 签名与 §5 完全一致。`zenpie:plugin/host-local-probe` 只对 `local-base` 系列 world 开放，网关插件导入它直接拒绝。`zenpie:plugin/host-detect`（`1.2` 起）只对 `middleware-plugin` 开放，其他 world 导入它以 `abi_import_unknown` 拒绝；它的 `detect` 函数走 §5.2 的 JSON 约定，不进 §5.3。
3. 导出包含 `memory`、`zenpie_alloc`、`zenpie_free`，以及所声明 world 的全部导出函数，签名一致。
   `ui-decl` 的三个导出只在清单声明了 `[ui]` 或 `decl_version` 时强制要求：多数无界面插件（`provider` / `observer`）不必为凑 world 导出空实现。
   模块额外实现了清单没声明的 world 不算违规（那些导出永远不会被调用）；反过来清单声明了模块没实现的槽位，以 `abi_world_missing` 拒绝。
4. 无 `start` 段，无 memory / table / global 导入，内存初始页数不超过宿主上限。`wasmi` 不暴露 `start` 段信息，用 `wasmparser`（`wasmi` 已依赖）预扫一遍。
5. **能力授权在调用时判定**：world 内的导入全部链接；未在 `[capabilities]` 授权的调用返回 `capability-denied`（JSON 约定放进 `err` 信封，数据面返回 `ERR`）。这细化了 [03-plugin-abi.md §7 Stage 4](../architecture/03-plugin-abi.md) 中「仅绑定已授权导入」的表述：链接期拒绝会让权限调整变成「插件无法加载」，调用期拒绝则与 `zenpie-plugin-test` 越权用例（§8.2 第 2 条）的预期一致。
6. 引擎固定用 `CompilationMode::LazyTranslation`：加载时完整校验字节码，函数首次调用时才翻译；不用连校验都推迟的 `Lazy` 模式（[实测报告 M1](../knowledge/wasmi-spike-results.md)）。

## 8. WIT ↔ ABI 一致性守门

`wit/zenpie-plugin.wit` 是唯一真源，以下检查进 CI，防止规范、WIT 与实现三方漂移：

1. **类型白名单**：`zenpie-abi` 用 `wit-parser` 遍历全部接口，出现 §4 未覆盖的类型即失败。
2. **签名推导**：由 WIT 机械推导每个函数的 Core 名称与签名（§5.3 的数据面函数查表），生成 `zenpie-abi` 内的常量表，宿主链接器与 SDK 宏都只读这张表。
3. **宿主完备性**：`zenpie-host` 测试断言每个 WIT 导入函数都已注册实现，签名与常量表一致。
4. **版本联动**：WIT 包版本变化时 Core 模块名随之变化（§3），旧插件导入校验自然失败；需要兼容旧版本时，宿主并行链接多个版本的导入模块（`zenpie_abi::core::GENERATIONS`，§11）。

## 9. 本规范之外的待决项

| 待决项 | 关联 | 说明 |
| --- | --- | --- |
| ~~实例池与插件状态模型~~ | §5.4 | **已定（M0 实现）**：多实例、实例不承诺状态，每次导出调用独占一个实例、用完归还池，陷阱即作废；并发度受宿主 `max_instances`（默认 8）约束；需要跨调用状态的插件用 `storage-*`。见 `crates/zenpie-host/src/wasm/mod.rs` |
| 时钟 / 随机数宿主导入 | §1 | `wasm32-unknown-unknown` 无时钟与随机源，`getrandom` 默认无法编译 |
| 性能指标口径、流式无进展超时默认值 | §5.5、§5.6 | 口径已按 06-e2e-testing.md §3.7 落地为 `tests/e2e/benches/wasm_proxy_perf.rs`；无进展超时暂取 60 s（`RuntimeConfig::stream_idle_timeout`），待 M1 真实上游数据校准 |

## 10. 否决的方案

- **`wasm_component_layer` + `wasmi_runtime_layer` 跑 Canonical ABI**：依赖 `wit-parser` 0.13 / `wasmtime-environ` 18（仓库当前为 `wit-parser` 0.264），单人维护；且 Canonical ABI 的 record 按位置编码，次版本追加字段即破坏兼容，与 [03-plugin-abi.md §8.1](../architecture/03-plugin-abi.md) 的演进策略冲突。
- **宿主自实现 Canonical ABI、插件用 `wit-bindgen`**：宿主要实现展平规则、返回区与 post-return，且 `cabi_realloc` 写回路径同样需要重入挂起中的实例（§5.2）。
- **宿主直接调用插件分配器写回结果**：重入挂起实例，见 §5.2。
- **允许 WASI P1 或 wasm-bindgen 导入**：引入隐式 IO 与 JS 胶水，违反 [03-plugin-abi.md §3](../architecture/03-plugin-abi.md) 的「零隐式 IO」。

## 11. 版本代与演进策略（v1.0）

> 决策与否决方案见 [ADR-0011](../adr/0011-Version-contract-crates-at-1-0-and-retire-ABI-0-1.md)。

宿主按 `zenpie:abi` 段的 `abi` + `wit` **精确**选出插件所属的「代」（`zenpie_abi::core::GENERATIONS`），其后的导入白名单、导出名核对与运行期导出调用全部使用这一代的命名。当前登记 `1.1`（`CURRENT`）与 `1.0` 两代，`1.2` 是提案（预发布 `0.1` 兼容代已退役）：

| 代 | `abi` / `wit` | 导入模块 | 导出名 | 适用插件 |
| --- | --- | --- | --- | --- |
| 提案 | `1.2` / `zenpie:plugin@1.2.0` | `1.1` 的三个模块换成 `@1.2.0` / `@1.2`，另加 `zenpie:plugin/host-detect@1.2.0`（仅 `middleware-plugin`） | `zenpie:plugin/<iface>@1.2.0#<fn>` | 使用本机识别模型的中间件（[local-detect-scope.md](local-detect-scope.md)） |
| 当前（`CURRENT`） | `1.1` / `zenpie:plugin@1.1.0` | `zenpie:plugin/host@1.1.0`、`zenpie:plugin/host-local-probe@1.1.0`、`zenpie:abi@1.1` | `zenpie:plugin/<iface>@1.1.0#<fn>` | 新增 `protocol` 槽位后的插件（[ADR-0010](../adr/0010-Add-exclusive-protocol-slot-with-ABI-1-1-for-MxN.md)） |
| `LEGACY_1_0` | `1.0` / `zenpie:plugin@1.0.0` | `zenpie:plugin/host@1.0.0`、`zenpie:plugin/host-local-probe@1.0.0`、`zenpie:abi@1.0` | `zenpie:plugin/<iface>@1.0.0#<fn>` | v0.3.x / v0.4.x 时期发布的插件 |

- **禁止混用与旧代拒绝**：段声明哪一代，导入与导出就必须全部是那一代的命名；未登记的旧代（含预发布 `0.1`）、`abi` 与 `wit` 不属同一代、或段与 `plugin.toml` 的 `abi_version` 不一致，均以 `abi_incompatible` 拒绝。
- **次版本演进**：将来的 `1.1` 只做加法（新增可选接口/方法、record 尾部可选字段）。由于 WIT 包版本拼在模块名里，`1.1` 宿主会把 `1.0` 也登记进 `GENERATIONS`，并用 `wasmi::Linker::alias_module` 把同一套导入实现挂到旧模块名下，`abi = "1.0"` 的插件照常加载；Stage 0/1 粗筛按 SemVer 放行 `1.x`（插件次版本不高于宿主）。
