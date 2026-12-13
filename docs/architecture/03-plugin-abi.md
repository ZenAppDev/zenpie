# 插件 ABI 与加载器

## 这篇讲什么

这篇讲插件和宿主之间定好的约定。谁能调用谁，数据怎么传，内存归谁释放，插件包应该长什么样，宿主加载插件时要过哪几关。读者是插件作者和宿主维护者。

## 设计原则

宿主只提供基础能力，业务逻辑放在插件里。路由、协议转换、工具和技能这些工作都由插件完成，宿主内置代码不保留这些业务的备用实现。这一取舍记在 [ADR-0023](../adr/0023-Pluginize-gateway-routing-and-protocol-codecs-wi.md) 里。

三条原则定下这件事的基本做法：

1. **不依赖 C 编译器。** 核心、宿主和网关库都不使用 C 头文件，也不写手写的裸指针结构体。插件运行时用纯 Rust 的 `wasmi`，构建时不引入 C 构建依赖。这一条由 [ADR-0021](../adr/0021-Use-CPUI-with-zero-C-guard.md) 记录，检查代码在 `tests/deps` 里。
2. **配置类的小消息用 JSON，流式的大块数据走句柄。** 元信息、设置、路由上下文和搜索参数这类小数据，一律按字段名编码成 UTF-8 JSON 传过去。字段可以以后再加，旧插件仍然能读。大体积的流式响应不进 JSON，走宿主的 `BodyHandle` 句柄：请求格式不变时，宿主不改动内容，把上游返回的数据直接转给调用方。选 JSON 而不是 Component Model 的 Canonical ABI，理由在 [ADR-0003](../adr/0003-Use-a-JSON-field-named-Core-Wasm-ABI-instead-of.md) 里。
3. **官方插件和社区插件用同一套接口。** 官方插件放在独立仓库里，只依赖公开的 `zenpie-plugin` 和 `zenpie-decl`。社区插件用的是同一套接口，宿主不给任何插件留专用通道。

## 三种插件形态

三种形态共用同一份 `plugin.toml` 清单和同一套权限确认。差别在产物和宿主能不能加载它们。

| 形态 | 产物 | 现在的支持情况 |
| --- | --- | --- |
| `wasm` | 单个 `plugin.wasm` 文件，用 `wasm32-unknown-unknown` 编译 | 已支持。宿主用 `wasmi` 纯 Rust 解释器运行，不开 JIT，也不提供 WASI。选择 `wasmi` 的理由在 [ADR-0002](../adr/0002-Use-wasmi-for-pure-Rust-zero-C-Wasm-plugins.md) 里。 |
| `rust-dylib` | 原生动态库（`.dll`、`.dylib`、`.so`） | 目前不支持。加载器在预检时对这个形态直接返回 `UnsupportedKind`，所有宿主都拒绝，不分桌面端还是无头服务。清单字段还留着，是为以后准备的，见 [ADR-0006](../adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md)。 |
| `declarative` | 静态模板、技能和规则文件，没有可执行代码 | 清单会被扫描，本机宿主也能把它标为已启用，但宿主没有加载它的代码路径：加载器不会给它安装路由，取它当可调用插件时返回 `UnsupportedKind`。 |

SIMD 和 memory64 是关掉的。关掉它们的地方是根目录 [`Cargo.toml`](../../Cargo.toml) 里 `wasmi` 的特性开关，不是 `wasmi::Config`。

## 槽位与跨插件调用

槽位是插件占用的位置。每个槽位同时能有几个插件，由宿主决定，清单里报的基数不算数。槽位的定义在 [`crates/zenpie-host/src/slot.rs`](../../crates/zenpie-host/src/slot.rs) 里。槽位分两种，规则各一条：

- **独占槽位同时只能有一个启用的插件。** 同一个独占槽位出现两个启用项时，宿主拒绝让这个槽位启动，并返回 `exclusive_slot_conflict`。
- **多例槽位里，相同的实体 id 只能注册一次。** 两个插件报了相同的 `provider_id` 或 `agent_id` 时，后加载的那个注册失败，已在运行的插件不受影响。

插件之间不能直接互相链接。跨插件调用必须经过宿主的总线，入口是 `bus-invoke(slot, method, payload)`。总线每次派发之前做三件事，定义在 [`crates/zenpie-host/src/bus.rs`](../../crates/zenpie-host/src/bus.rs) 里：

1. 先查调用方的 `[capabilities].use_slots` 白名单。没声明目标槽位就立即返回 `capability-denied`。
2. 再看调用链。调用链里已经有目标插件时，说明调用绕回了自己，总线直接返回循环报错。
3. 最后算跳数和超时。跳数用完就报错，剩余超时时间传给下一个插件。跳数的默认值定义在 [`crates/zenpie-host/src/bus/context.rs`](../../crates/zenpie-host/src/bus/context.rs) 里。

多密钥轮换和配额查询是网关的行为，不属于 ABI。密钥池的调度细节定义在 [`crates/zenpie-core/src/pool.rs`](../../crates/zenpie-core/src/pool.rs) 里，配额查询的细节在 [`crates/zenpie-gateway/src/gateway/provider_models/`](../../crates/zenpie-gateway/src/gateway/provider_models/) 里。

## WIT 接口分层

插件接口的定义是语言无关的，用 WIT 写在 [`wit/zenpie-plugin.wit`](../../wit/zenpie-plugin.wit) 里。每个槽位有一个 world，world 的数量和名字以这个文件为准。

world 分两层：

- `gateway-base` 导入 `host`，导出 `ui-decl`。网关里的插件 world 都从它派生，各自多导出一个槽位接口。
- `local-base` 导入 `host` 和 `host-local-probe`，导出 `ui-decl`。`host-local-probe` 只有桌面端本机宿主才提供，只对从 `local-base` 派生的 world 开放。技能库和 agent 插件从它派生。

大块数据的函数也在这个文件里定义：`http-send` 返回 `body-handle`，插件再用 `body-read-chunk` 分段读。插件要改写响应时，先建一根管道，拿到读句柄和写句柄，前半段交出响应头，后半段在管道里继续搬数据，具体的传法在下一节「宿主与插件之间怎么传数据」里。

## 宿主与插件之间怎么传数据

宿主和插件之间传小数据用 JSON，传大块数据用原始字节。两边都要用对方的内存，所以先说清一个规矩：**插件挂起期间，宿主不执行任何插件代码。** 宿主调用插件的函数时，插件可能在等网络，或者在等另一个插件返回的数据，这段时间插件的代码是停着的。宿主不能在这时回调插件分配内存，也不能回调别的导出函数。所以宿主导入的返回值不直接写回插件内存，而是先放进该实例的收件箱，等插件醒来自己取。收件箱这套办法的理由在 [ADR-0003](../adr/0003-Use-a-JSON-field-named-Core-Wasm-ABI-instead-of.md) 里。

### 宿主调用插件的导出函数

每个导出函数的签名固定为 `(args_ptr: i32, args_len: i32) -> i64`。一次调用按这个顺序走：

1. 宿主把参数序列化成一段 JSON 对象。
2. 宿主调用插件的 `zenpie_alloc` 分配内存，把参数写进去。参数缓冲区从这一刻起归插件，插件读完负责释放。
3. 宿主用 `(ptr, n)` 调用导出函数。插件在自己的内存里读参数。
4. 插件返回一个 `i64`。返回 `0` 表示没有返回值，或者插件已经在中途调用过 `return` 提前返回了。返回非零时，高位是返回数据的指针，低位是长度，两个数拼成一对 `(ptr, len)`。
5. 宿主按 `(ptr, len)` 把返回数据复制走，再调用插件的 `zenpie_free` 释放这段内存。

### 插件调用宿主的导入函数

默认的 JSON 调用，签名也是 `(args_ptr: i32, args_len: i32) -> i64`：

1. 插件在自己的内存里准备好参数对象，把 `(ptr, len)` 传过去。宿主只读这段内存，不在插件挂起期间保留对它的引用。调用一返回，由插件自己释放。
2. 宿主执行调用，执行期间插件的代码停着。宿主把完整的返回值 JSON（包括 `result` 的成功或失败信封）放进这个实例的收件箱，返回收件箱里有几个字节。没有返回值的函数返回 `0`。
3. 返回字节数大于 `0` 时，插件分配同样大小的内存，调用运行时模块的 `take` 函数取数据，传的长度必须和宿主返回的字节数对得上。取走之后，或者这次导出函数结束时，收件箱清空。

大块数据的函数不走上面这套 JSON 传法，直接传原始字节。它们的签名各不相同，定义在 [`crates/zenpie-abi/src/core.rs`](../../crates/zenpie-abi/src/core.rs) 里。其中读数据的函数返回一个 `i64` 状态字：非负数表示成功，数值是这次实际读到几个字节；`i64::MIN` 表示已经没有更多数据了；其他负数表示出错，这时收件箱里放着错误 JSON，字节数是那个负数的绝对值，插件用 `take` 取出来读。

流式改写响应时还有一个提前返回的 `return` 函数。插件在导出函数执行到一半时调用它，把完整的返回值 JSON 交出去。宿主拿到手就先回响应头，插件继续用当前这个实例往管道里写分片。调用过 `return` 的导出函数结束时必须返回 `0`。调用 `return` 之前的超时按普通调用算，调用之后的超时按流式无进展超时算。

### 内存所有权

哪块内存归谁，规则是这样的：

| 缓冲区 | 谁分配 | 谁释放 |
| --- | --- | --- |
| 导出函数的参数 | 宿主 | 插件读完后释放 |
| 导出函数的返回值 | 插件 | 宿主复制走后释放 |
| 导入函数的参数、读数据时用的缓冲区、`return` 的载荷 | 插件 | 插件在导入返回后释放 |
| 收件箱里的返回值 | 宿主 | 插件用 `take` 复制进自己的缓冲区之后，宿主清空 |

插件作者一般不直接写上面这些调用。`zenpie-plugin` 把分配、收件箱读取和提前返回都封装好了。按 ABI 代数选宏：`1.1` 用带 `1_1` 后缀的那一组，`1.0` 用不带后缀的那一组，两组不要混用。封装在 [`crates/zenpie-plugin/src/lib.rs`](../../crates/zenpie-plugin/src/lib.rs) 和 [`crates/zenpie-plugin/src/guest.rs`](../../crates/zenpie-plugin/src/guest.rs) 里。

## 导入与导出的命名

导入和导出的名字拼在模块名和函数名里，规则只有三类。出现这三类之外的模块名，宿主在加载时拒绝。

- 宿主导入（WIT 的 `import`）：模块名是 `zenpie:plugin/<interface>@<version>`，函数名用 kebab-case。
- 插件导出（WIT 的 `export`）：名字是 `zenpie:plugin/<interface>@<version>#<function>`。
- ABI 运行时导入（不是 WIT 的一部分）：模块名是 `zenpie:abi@<abi>`，只有 `take` 和 `return` 两个函数。

完整的函数名和模块名清单定义在 [`crates/zenpie-abi/src/core.rs`](../../crates/zenpie-abi/src/core.rs) 里，并由 [`crates/zenpie-abi/tests/core_table.rs`](../../crates/zenpie-abi/tests/core_table.rs) 逐函数核对。改函数名会让这个测试失败。

## 值的编码规则

小数据在边界上是一个单独的 UTF-8 JSON 对象，不带 BOM，键名用 WIT 参数的 kebab-case 名字。下面这张表是线格式的约定。

| WIT 类型 | JSON 编码 | 规则 |
| --- | --- | --- |
| `bool`、`string` | 布尔值、字符串 | 按标准 JSON 写 |
| `u8`、`u16`、`u32`、`s32` | 数字 | 精确整数 |
| `u64`、`s64` | 数字 | 绝对值必须在 2 的 53 次方减一以内，超了按 ABI 违规处理 |
| `json-bytes` | 原样内联的 JSON 值 | 宿主在出入口校验这段值是合法 JSON |
| 其他 `list<u8>` | 带填充的标准 Base64 字符串 | 只用于请求头字节和小静态资源这类小载荷，大载荷走原始字节 |
| `list<T>`、`tuple<...>` | 数组 | 按元素顺序排列 |
| `option<T>` | `T` 的值，或者 `null` | 不允许嵌套的 `option` |
| `record` | 对象，字段名用 kebab-case | 接收方必须忽略不认识的字段，缺失的可选字段当作 `null` |
| `enum` | 字符串，值是 kebab-case 的 case 名 | 不认识的 case 按 `internal` 处理，并记一条告警 |
| `result<T, E>` | `{"ok": T}` 或 `{"err": E}` | 成功但没有返回值时写 `{"ok": null}` |
| `body-handle`、`body-writer-handle` | 数字 | 只在当次导出调用内有效 |

## 插件包与清单

插件打包成 `.zenpie-plugin` 归档，用 `zenpie plugins pack <dir>` 生成。打包和解包的纯 Rust 实现在 [`crates/zenpie-host/src/package.rs`](../../crates/zenpie-host/src/package.rs) 里，解包时禁止的路径、文件数和总体积上限也定义在那个文件里。解包规则是：条目不能带 `..`、不能是绝对路径、不能带盘符前缀，符号链接不能指向包外。

安装后插件平铺放在 `<plugins-dir>/<id>/` 目录里：

- `plugin.toml` 必选，是全部配置的入口。
- `plugin.wasm` 是 `wasm` 插件的必选项。
- `icon.svg` 可选。图标的校验在 [`crates/zenpie-host/src/icon.rs`](../../crates/zenpie-host/src/icon.rs) 里。
- `assets/` 可选，放静态资源。
- `data/` 是运行期按需建的目录。

插件要存自己专属的数据，开启 `capabilities.storage` 后用 `storage-*` 函数读写。键名以 `mem.` 开头时，数据放在宿主进程内存里的一张表里，不落盘，同一个插件的多个实例共享同一张表，插件停用或重载时清空。这张表带版本号，支持原子比较并写入，版本对不上就返回 `state-mismatch`。键数和总量的上限定义在 [`crates/zenpie-host/src/wasm/services/storage.rs`](../../crates/zenpie-host/src/wasm/services/storage.rs) 里。

插件从索引发现，来源和摘要在安装时绑定，安装前要确认权限有没有变。这套办法记在 [ADR-0013](../adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md) 里，实现在 [`crates/zenpie-host/src/discovery.rs`](../../crates/zenpie-host/src/discovery.rs) 里。`plugin.toml` 的字段和校验规则定义在 [`crates/zenpie-host/src/manifest.rs`](../../crates/zenpie-host/src/manifest.rs) 及其测试里。

## 加载器的七个阶段

加载器的入口在 [`crates/zenpie-host/src/loader.rs`](../../crates/zenpie-host/src/loader.rs) 里。插件要过七关。前三关不执行任何插件代码，看完清单和摘要就能决定要不要放行。后四关才碰到字节码和实例。

1. **扫描（阶段 0 和 1）。** 宿主只读 `plugin.toml`，跑清单校验，按固定顺序算清单、`plugin.wasm` 和 `assets/` 的联合 SHA-256。清单校验在扫描时由 `Manifest::validate` 做，查字段是否合法、ABI 版本是否受支持、形态策略是否允许。清单不合格，或者摘要算不出来，这个插件连候选都进不了。校验在 [`crates/zenpie-host/src/scan.rs`](../../crates/zenpie-host/src/scan.rs) 里被调用，规则本身在 [`crates/zenpie-host/src/manifest.rs`](../../crates/zenpie-host/src/manifest.rs) 里。
2. **准入（阶段 2）。** 宿主做四件事：同一个 `id` 出现在多个目录就全部拒绝；宿主版本低于插件要求的最低版本就拒绝；独占槽位有多个启用项就全部拒绝；跟本地信任账本比对摘要、来源和权限。第一次安装、摘要变了或者权限多了一项，都要等用户确认后才放行。这一关的代码在 [`crates/zenpie-host/src/gate.rs`](../../crates/zenpie-host/src/gate.rs) 里。
3. **编译（阶段 3）。** 插件先编译成可运行的模块。懒加载的插件这一步先跳过，只登记一条待命路由，第一次被调用时才编译，编译结果按 `id` 和摘要缓存，多个实例共用同一份字节码。编译失败的插件这次加载就停在这里。已编译的模块是 `WasmModule`，里面装着引擎、链接器和模块本身，定义在 [`crates/zenpie-host/src/wasm.rs`](../../crates/zenpie-host/src/wasm.rs) 里。
4. **校验并建实例（阶段 4）。** 实例化之前，宿主逐项核对模块字节：自定义段 `zenpie:abi` 只能有一段，里面的 ABI 代和 WIT 包必须配成同一代；导入只准那三类模块，签名必须完全一致，本机探测的导入只对声明了本机基础 world 的插件开放，`mcp-stdio-call` 只对声明了 stdio 能力的 mcp 槽位插件开放；必须导出 `memory`、`zenpie_alloc`、`zenpie_free` 和清单里声明的每个 world 的导出；不准有 `start` 段，不准导入函数以外的东西；world 里声明的导入必须全部链接得上。链接得上不等于有权调用，权限在每次调用时再按清单里的 `[capabilities]` 判断，没授权返回 `capability-denied`。任何一项对不上，宿主拒绝实例化。这一关在真正建实例之前做完，所以坏插件的代码一次也不会运行。
5. **运行时隔离（阶段 5）。** 插件跑起来之后，宿主管住网络域名的白名单和局域网策略、总线的槽位白名单、真实路径不能靠符号链接逃出插件目录，以及单次调用的执行时间上限和指令配额（wasmi 的 Fuel）。一个实例同一时刻最多执行一次导出调用。实例从 `WasmPlugin` 的实例池里借出，调用完归还，借用的函数叫 `checkout`，归还的函数叫 `release`，池子就住在 `WasmPlugin` 里面。跨调用要留的状态只能走 `storage-*` 存。实例越界、参数不是合法 JSON、`take` 长度对不上，或者超时，这次调用都变成插件错误，那个实例直接丢弃不再复用。懒加载的插件长时间没人调用，实例会回收。执行上限的数值定义在 [`crates/zenpie-host/src/manifest.rs`](../../crates/zenpie-host/src/manifest.rs) 和 [`crates/zenpie-host/src/wasm.rs`](../../crates/zenpie-host/src/wasm.rs) 的运行时配置里。
6. **重载（阶段 6）。** 更新插件时，宿主在旁边先把新版本完整走一遍前面的关卡，全部通过才切换过去。切换之后，旧版本正在处理的请求先做完，全部结束才释放旧版本。任何一步失败都保留旧版本。旧版本要等多久才算处理完，定义在 [`crates/zenpie-host/src/loader.rs`](../../crates/zenpie-host/src/loader.rs) 里。
7. **崩溃探针（阶段 7）。** 插件第一次实例化之前，宿主先在状态目录写一个探针文件，实例化成功就立刻删掉。如果宿主在删掉探针之前崩了，下次启动时看到残留探针，就把这个 `id` 和摘要的组合标成隔离状态，跳过不再试。短时间内反复崩的插件多了，宿主进入安全模式，跳过第三方插件。探针和安全模式的判定在 [`crates/zenpie-host/src/probe.rs`](../../crates/zenpie-host/src/probe.rs) 里。

## ABI 版本

宿主按 `zenpie:abi` 段里的 `abi` 和 `wit` 这一对精确匹配它认得的代，代的清单定义在 [`crates/zenpie-abi/src/core.rs`](../../crates/zenpie-abi/src/core.rs) 的 `GENERATIONS` 里。

- **当前代是 `1.1`**，包括独占 `protocol` 槽位的加入，见 [ADR-0010](../adr/0010-Add-exclusive-protocol-slot-with-ABI-1-1-for-MxN.md)。
- **`1.0` 还兼容。** 宿主把同一套实现挂到旧代的模块名下，所以 `1.0` 的存量插件不用重新编译就能加载。别名挂载在 [`crates/zenpie-host/src/wasm/imports.rs`](../../crates/zenpie-host/src/wasm/imports.rs) 里。
- **`0.1` 已经退役。** 退役的决定记在 [ADR-0011](../adr/0011-Version-contract-crates-at-1-0-and-retire-ABI-0-1.md) 里，宿主直接拒绝。

还有两条版本规则：

- 同一个模块不能混用两代的导入导出名。代没登记，或者跟 `plugin.toml` 里写的 `abi_version` 对不上，宿主拒绝。
- 以后加新能力，按新版本号往上加。新的次版本代登记之后，老插件用老名字继续加载，不用跟着升级。

契约相关的几个 crate 跟工作区用同一个版本号，公开结构体只许追加带默认值的字段。这一条同样记在 [ADR-0011](../adr/0011-Version-contract-crates-at-1-0-and-retire-ABI-0-1.md) 里。

## 合规测试套件

插件作者可以在自己的仓库里直接调合规测试套件，先用假宿主验一遍。入口是 `zenpie-plugin` 的 `testing` 特性，套件在 [`crates/zenpie-plugin/src/testing.rs`](../../crates/zenpie-plugin/src/testing.rs) 里，核心函数是 `ConformanceSuite::run`。

套件一次跑七项检查，每项返回一个固定名字的通过或失败：

1. `manifest_consistency`：清单里声明的 id、ABI 版本、槽位和 world 彼此一致。
2. `capability_denied_isolation`：没声明的网络、存储、跨槽位调用和 agent 路径全部返回 `capability-denied`。
3. `exclusive_slot_mutex`：第二个插件抢同一个独占槽位时，收到 `slot-conflict`，先占住的那个不受影响。
4. `trap_and_panic_fence`：插件 panic 被围栏接住之后，宿主还能继续正常调用。
5. `body_handle_zero_leak`：流式句柄打开、逐段读完、关闭之后，没有句柄泄漏。
6. `dump_decl_limits`：声明式界面的布局、节点数和节点树深度校验通过，并生成确定性的快照文本。节点数和深度的上限定义在 [`crates/zenpie-decl/src/node.rs`](../../crates/zenpie-decl/src/node.rs) 里，快照可以拿来比对不同版本有没有变化。
7. `decl_forward_compat`：新版本声明树里不认识的节点会变成 `DeclNode::Unknown`，同级的已知节点照常工作。
