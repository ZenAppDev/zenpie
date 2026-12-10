# 脱敏接入本机识别模型（范围与验收规范）

> 状态：方案提案，只含文档，档位 L3（改 ABI、取代 ADR-0015），合入后才写代码。取舍和否决的方案见 [ADR-0017](../adr/0017-Redact-then-restore-with-host-local-detection.md)。
> 关联文档：[03-plugin-abi.md](../architecture/03-plugin-abi.md)、[core-wasm-abi.md](core-wasm-abi.md)、[11-persistence-and-caching.md](../architecture/11-persistence-and-caching.md)、[12-middleware-and-observer.md](../architecture/12-middleware-and-observer.md)、[decision-routing-scope.md](decision-routing-scope.md)、[09-mcp-hub.md](../architecture/09-mcp-hub.md)。

## 1. 做完后的效果

- `middleware-redact` 除了规则，还能请宿主用本机识别模型找出人名、地址、账号等规则认不出的值，按分数门槛换成占位符。替换和还原仍由插件完成，宿主只返回位置、类别和分数。
- 官方只接 AstrLink Guard：宿主在 `zenpied` 进程内用纯 Rust 运行，整个进程只加载一份，闲置后卸载。
- 用户自己安装的识别程序（例如基于 privacy-filter.cpp 的 Privacy Filter）可以作为 stdio 子进程接入。官方不下载、不分发这类程序和它的模型。
- 没有选择识别后端，或者没有插件申请 `local_models` 能力时，宿主不加载模型、不启动子进程，请求路径没有额外开销。
- 已经发给上游的文本在后续请求里保持第一次发出时的样子，会话亲和与上游提示词缓存不受影响（§5）。

## 2. 宿主导入 `host-detect`（WIT `zenpie:plugin@1.2.0`）

WIT 包从 `1.1.0` 升到 `1.2.0`，只做加法（[03-plugin-abi.md §8.1](../architecture/03-plugin-abi.md)）。新增接口如下，实现 PR 把它写进 [`wit/zenpie-plugin.wit`](../../wit/zenpie-plugin.wit) 后，本节改为链接：

```wit
interface host-detect {
    use types.{plugin-error};

    record detect-request {
        texts: list<string>,
        min-score: option<u16>,   // 万分比，缺省 8000
        wait-ms: option<u32>,     // 缺省 0：只取已完成的结果
    }

    record detect-span {
        text-index: u32,
        start: u32,               // UTF-8 字节偏移，落在字符边界
        end: u32,
        category: string,
        score: u16,               // 万分比
    }

    record detect-result {
        backend: string,          // "astrlink-guard@0.1.3"、"program" 或 "none"
        spans: list<detect-span>,
        pending: list<u32>,       // 等待时间内没读完的 texts 下标
    }

    detect: func(req: detect-request) -> result<detect-result, plugin-error>;
}

world middleware-plugin { include gateway-base; import host-detect; export middleware; }
```

必须成立的条件：

1. 只有 `middleware-plugin` 导入 `host-detect`。其他 world 导入它时，Stage 4 以 `abi_import_unknown` 拒绝。
2. 插件的 `[capabilities].local_models` 包含 `"text-detect"` 时才放行，否则返回 `capability-denied`。`local_models` 缺省为空，只允许 `middleware` 槽位声明。新增这一项算权限扩大，按 [ADR-0013](../adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md) 停在 `PendingConfirmation`。
3. 分数用整数万分比，因为 [core-wasm-abi.md §4](core-wasm-abi.md) 不允许浮点类型。
4. `category` 只取下表的值，用户自备程序按 §3.2 的协议直接返回这些值。后端给出表外类别，或者位置越界、不在字符边界时，宿主丢弃这一条并计数，不返回给插件。

| `category` | AstrLink Guard 标签 |
| --- | --- |
| `person` / `address` / `date` | `private_person` / `private_address` / `private_date` |
| `email` / `phone` / `url` | `email` / `phone` / `url` |
| `ip` / `account` / `payment-card` / `secret` | `ip_address` / `account` / `payment_card` / `common_secret` |

5. `wait-ms` 受当次中间件调用的剩余时间钳制，宿主至少留 200 ms 给插件完成替换。没有选择后端时返回 `backend = "none"`、空 `spans`，不返回错误。后端崩溃或加载失败时返回 `device-unavailable`。
6. 宿主不把文本原文写进日志、观察者事件或磁盘。识别结果缓存在宿主内存里，键是后端标识加文本的 SHA-256，值只有位置、类别和分数（§6）。
7. 一次 `detect` 返回后，`pending` 中的文本由宿主继续读完并写进结果缓存。之后用同一段文本、`wait-ms = 0` 再调用，直接拿到结果。宿主为每个插件最多保留 4 MiB 待读文本，超出时丢弃最早提交的部分，模型卸载时全部清空。

## 3. 识别后端

用户在桌面端「设置 → 本机识别模型」里三选一：不使用、AstrLink Guard、用户自备程序。整个 `zenpied` 同一时间只启用一个后端。

### 3.1 AstrLink Guard（官方）

| 项 | 值 |
| --- | --- |
| 来源 | Hugging Face `QuantumNous/astrlink-guard`，固定修订 `7216b6a3b897ef903d4b1ba367ae6fb95b0fa5e4`（模型版本 0.1.3），只下载 `int8/` |
| 结构 | `BertForTokenClassification`，12 层，隐藏维度 384，36.9M 参数；XLM-R SentencePiece Unigram 分词器，词表 40,003 |
| 输入 | 512 词片段一个窗口，长文本按 128 词片段重叠切窗后合并 |
| 输出 | 10 个类别的 BIO 标签。片段分数取片段内各词片段最高概率的最小值，模型卡推荐门槛 0.8 |
| 许可证 | 模型 Apache-2.0，基座 `microsoft/Multilingual-MiniLM-L12-H384` 为 MIT。训练数据含 NVIDIA Nemotron-PII（CC BY 4.0）等，模型卡要求附带署名；仓库不含训练数据 |

下载的文件、大小和 SHA-256 固定写进 `zenpied` 的内置目录，不从远端索引读取：

| 文件 | 字节 | SHA-256 |
| --- | --- | --- |
| `int8/model_int8.onnx` | 330,781 | `0a070d3113615e33ba3b84d6bd486f663a377c04c4b056e7381732179f51832a` |
| `int8/model_int8.onnx_data` | 37,124,608 | `0ba34216ceead01e0ae2dfd8e46d52b67e7aee80b04f722d9b758613a91c0067` |
| `int8/tokenizer.json` | 1,502,881 | `0cf3b235ef125658015a6c8026a5fe6f28088bf825101a990ec18a10200feef4` |
| `int8/config.json` | 1,804 | `2c20003590d642e273c03c4c7c82d9849fa75f64bf29a71ec0a0c9a20ba4a150` |
| `LICENSE` | 11,357 | `c71d239df91726fc519c6eb72d318ec65820627232b2f796219e87dcf35d0ab4` |

下载地址为 `https://huggingface.co/QuantumNous/astrlink-guard/resolve/<修订>/<文件>`。以上数值于 2026-12-10 从该修订下载核对。换修订要改内置目录并随 `zenpied` 发版，用户需要重新确认下载。

运行要求：

1. 推理和分词放在新 crate（暂名 `zenpie-detect`），由 `zenpie-host` 依赖，归入 `tests/deps` 的 `CORE_ZERO_C_ROOTS`，必须通过 CI `gateway-zero-c` 的 `CC=/bin/false` 构建（[ADR-0012](../adr/0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md)）。候选库的核实结果见 §8。
2. 第一次调用 `detect` 时加载，加载前复算每个文件的 SHA-256，不一致就拒绝加载并把模型标为 `corrupt`。
3. 整个进程只保留一份已加载的模型。连续 `idle_unload_secs`（默认 300 秒，与插件闲置回收默认值相同）没有调用就卸载。
4. 推理在专用阻塞线程上执行，不占用 tokio 工作线程。同一时刻最多 `max_parallel_windows` 个窗口在算（默认 1）。
5. 解码以模型卡示例代码为基线：逐词片段取最大概率的标签，按 BIO 拼成片段，片段分数取其中各词片段概率的最小值。`config.json` 另记了两条约定（`bio-offset-consistency-v1`、`existing-ip-and-dynamic-url-v1`），模型卡只有一句说明，实现 PR 要说明复现到什么程度。`zenpie-detect` 的单元测试用模型卡给出的 5 段示例文本，断言识别出的类别和原文片段与模型卡一致。

### 3.2 用户自备程序（stdio 子进程）

用户填写可执行文件路径和参数数组。宿主按 [09-mcp-hub.md §2](../architecture/09-mcp-hub.md) 的规则启动和回收：

1. 只接受 `(program, args[])` 直接执行，不经过 `sh -c` 或 `cmd /c`。
2. 首次调用才启动，闲置 `idle_unload_secs` 后结束。停用后端、退出 `zenpied` 或卸载插件后不留子进程：macOS 和 Linux 用独立进程组，Linux 加 `PR_SET_PDEATHSIG`，Windows 用 `KILL_ON_JOB_CLOSE` 的 Job Object。
3. 远端无头 `zenpied` 默认禁用这个后端（`--allow-detect-program=false`），桌面端连到该节点时这一项置灰并说明原因。
4. 确认对话框完整显示命令和参数。修改命令或参数后需要重新确认。

协议是每行一个 JSON 对象。宿主写 `{"v":1,"id":<u64>,"texts":[...]}`，程序回 `{"id":<u64>,"spans":[{"text_index":0,"start":0,"end":6,"category":"person","score":9940}]}`。偏移和分数的含义与 §2 相同。超过 `wait-ms` 仍未回复的文本进入 `pending`。程序退出或输出非法 JSON 时，本次调用返回 `device-unavailable`，下次调用重新启动。

## 4. 插件侧行为（`middleware-redact` 下一版）

插件实现提交到 `ZenAppDev/zenpie-plugins`，这里只写宿主必须配合的部分：

1. 插件把原文（不是规则替换后的文本）交给 `detect`，把返回的片段与规则命中合并，合并规则沿用插件现有的重叠处理。
2. 签名的思考块不送去识别，与插件现有的处理一致。
3. 后端返回 `device-unavailable` 或 `none` 时，插件只按规则替换并继续发送，在 `middleware_meta` 里记录未用模型的字段数。这一行为不受管线 `on_error` 影响，因为识别模型是补充手段。
4. 启用模型后，管线 `timeout_ms` 要大于插件设置的等待时间加规则处理时间。插件 README 给出推荐值。

## 5. 已发历史不改写

### 5.1 决策摘要只含脱敏后的内容

决策路由发给决策后端的 `prompt_digest`，必须从中间件请求链改写之后的请求体生成。现在的代码已经满足：`crates/zenpie-gateway/src/gateway/inference.rs` 的 `proxy_inner` 先运行 `run_on_request`，再把改写后的请求体交给 `proxy_dispatch`，后者调用 `resolve_route_candidates`，摘要由 `crates/zenpie-gateway/src/gateway/routing.rs` 的 `build_prompt_digest` 生成。`first_user_hash` 同样取自改写后的请求体。

这个顺序是硬性要求，由 `E2E-DETECT-001` 守住（§7）。以后调整选路或中间件位置的改动，这条测试失败就不能合入。

### 5.2 模型较晚才认出的值

每轮请求都会重发整段对话。上游提示词缓存和会话亲和都依赖历史前缀逐字节不变：首条用户消息一变，`first_user_hash` 就变，[decision-routing-scope.md §3.1（3）](decision-routing-scope.md)会把它当作上下文压缩，重新决策并可能换模型；上游缓存也从变化处失效。

因此规定：**同一段文本第一次发出时怎么替换，之后每次都怎么替换。** 模型晚到的结果只用于以后新出现的文本。做法：

1. 插件为每个已发出的文本字段记一条记录，键是插件密钥对「用户设置指纹 + 字段原文」的 HMAC，值是第一次发出时用到的模型片段（可以为空）。记录存在 `mem.*` 键里，多个实例共享，不落盘。
2. 设置指纹只含用户能改的设置，不含插件自己学到的值（用户名表、§5.2 第 4 步的已知值表）。学到新值不会让已有记录失效。
3. 有记录的字段直接用记录里的模型片段，不再调用 `detect`，也不套用已知值表。规则替换是确定的，同样的原文得到同样的结果。
4. 没有记录的字段调用 `detect`。等待时间内读完的，用模型片段并写入记录；没读完的，只按规则和已知值表替换后发出，记录写为空。下一次请求时，插件用 `wait-ms = 0` 取回上一轮 `pending` 文本的结果，把其中过门槛的原值加入已知值表（同样只放 `mem.*`）。已知值表只用于没有记录的新字段。
5. 代价：模型晚到时，那一段已发出的文本里的值在整段对话中保持原样不遮。这与 magpie 的做法一致：每个请求最多等模型 15 秒，没读完的文本先只按规则发出，读完后把值记进已知值表，下一个请求再遮新文本。区别是 magpie 会把已知值套到全部历史上，这里不套。
6. 用户修改脱敏设置时，设置指纹变化，所有字段按新设置重新处理，历史会被改写一次。这是用户的显式操作，可以接受。

`zenpied` 重启或插件停用会清空 `mem.*`，记录随之丢失。重启后第一次请求会用结果缓存为空的模型重新识别历史，此前没读完的字段这次可能被遮，历史改写一次。

## 6. 模型文件、缓存与管理接口

- 模型文件放在 `~/.zenpie/data/models/<model-id>/<修订>/`，唯一写者是 `zenpied`。下载先写到同目录的临时目录，逐个文件核对 SHA-256，全部通过后原子改名。核对失败就删除临时目录并报错，不重试。
- 模型放在 `data/` 而不是 `cache/`：「清理缓存」会清空 `cache/`，模型被删后需要用户再次确认才能下载，放在 `cache/` 会让脱敏在用户不知情时退回只用规则。
- 识别结果缓存只在内存里：每个后端一个 LRU，上限 16 MiB，只存位置、类别和分数，模型卸载或切换后端时清空。
- 管理接口挂在 `127.0.0.1:3626`，用 `/api/v1/detect/` 前缀，避开已有的 `/api/v1/models/policy`：

| 端点 | 说明 |
| --- | --- |
| `GET /api/v1/detect/models` | 内置目录中的模型、下载状态（`absent` / `downloading` / `ready` / `corrupt`）、占用空间、加载状态、许可证摘要和下载地址 |
| `POST /api/v1/detect/models/{id}/download` | 请求体必须带 `"confirm": true`，否则返回 `400`。下载走 `config/network.toml` 的代理设置 |
| `DELETE /api/v1/detect/models/{id}` | 卸载并删除文件；正在使用时先卸载 |
| `GET` / `PUT /api/v1/detect/config` | 当前后端、用户自备程序的命令和参数、`idle_unload_secs`、`max_parallel_windows` |
| SSE `detect.status_changed` | 下载进度、加载、卸载、损坏和子进程退出 |

- 桌面端「设置 → 本机识别模型」：选择后端；点「下载」先弹窗列出下载地址、总大小（约 37.5 MB）、每个文件的 SHA-256 和许可证，用户确认后才调用下载接口；已下载的模型可以删除。「设置 → 存储与缓存」单独列出模型占用的空间。
- 无头节点用 `zenpied detect download astrlink-guard`，命令先打印同样的信息并等待输入确认，加 `--yes` 才跳过。
- 不自动下载，不自动更新模型，不在启动时探测远端。
- 跨设备同步不导出 `data/models/`（[13-cross-device-sync.md §3.2](../architecture/13-cross-device-sync.md)），新设备上也要由用户确认后下载。

## 7. 验收锚点

纳入 [06-e2e-testing.md](../architecture/06-e2e-testing.md) §2.6 的 `E2E-ECO-003`，测试只用本地 Fake 上游和测试用识别后端，不访问外网：

| 锚点 | 验收重点 |
| --- | --- |
| `E2E-DETECT-001` | **决策摘要已脱敏**：测试中间件把标记串换成占位符，开启决策的路由组需要摘要。断言决策后端收到的 `prompt_digest` 含占位符、不含标记串，`first_user_hash` 等于改写后首条用户消息的哈希 |
| `E2E-DETECT-002` | **历史不改写**：测试后端对第一轮新文本超时、之后才给出结果。连续三轮请求中，第一轮已发出的消息在第二、三轮上游请求体里逐字节相同，`first_user_hash` 不变；晚到的值在第三轮新消息里被替换 |
| `E2E-DETECT-003` | **能力与 world 守门**：未声明 `local_models` 的中间件调用 `detect` 得到 `capability-denied`；非中间件插件导入 `host-detect` 被 Stage 4 拒绝；更新后新增 `local_models` 的插件停在 `PendingConfirmation` |
| `E2E-DETECT-004` | **下载确认与校验**：不带 `confirm` 的下载请求返回 `400`；Fake 下载服务返回被篡改的字节时临时目录被删除、状态不是 `ready`；「清理缓存」后模型文件仍在 |
| `E2E-DETECT-005` | **生命周期零残留**：未选后端时不加载模型、不启动子进程；闲置超时后模型卸载；停用后端和 `zenpied stop` 后用户自备程序的进程组为空；无头模式拒绝启动用户自备程序 |

`zenpie-plugin-test` 的 `FakeHost` 同步支持 `host-detect`，越权测试（[03-plugin-abi.md §8.2](../architecture/03-plugin-abi.md) 第 2 项）覆盖 `local_models`。

## 8. 候选实现（纯 Rust 推理）

2026-12-10 在 Apple M4（macOS arm64）、rustc 1.99.1 上，于仓库外的临时目录用 `CC=/usr/bin/false CXX=/usr/bin/false cargo build --release` 逐个试编。macOS 没有 `/bin/false`，CI 的 Linux 上用 `/bin/false`。其他目标只用 `cargo tree --target <triple> -e normal,build -i cc` 检查了依赖树，没有实际交叉编译。

| 候选 | 版本 | 零 C 构建 | 结论 |
| --- | --- | --- | --- |
| `tokenizers`，`default-features = false, features = ["fancy-regex"]` | 0.23.2 | 通过，5 个目标的依赖树都没有 `cc` | 可用。能加载模型的 `tokenizer.json`，偏移是 UTF-8 字节。默认特性会引入 `onig`（C）和 `esaxx-rs` 的 C++ 实现，必须关掉 |
| `candle-core` + `candle-nn` + `candle-transformers`，默认特性 | 0.11.1 | 通过，5 个目标的依赖树都没有 `cc` | 可用，但不能直接读 ONNX，要按固定的 BERT 结构手写前向计算 |
| `tract-onnx` | 0.23.11 | 失败：`tract-linalg` 的构建脚本用 `cc` 汇编各架构的矩阵内核，没有关闭开关 | 不能用。即使放开 C 编译器，它也不支持 int8 模型里的 `QAttention`，加载时报 `Unimplemented(QAttention)` |
| `ort`（ONNX Runtime） | — | 不适用：链接 C++ 运行库 | 不能用 |

int8 模型不是标准 ONNX 算子图。它含 ONNX Runtime 专有的 `com.microsoft` 算子：`QAttention` 12 个、`SkipLayerNormalization` 24 个、`BiasGelu` 12 个，另有 `MatMulInteger` 37 个和 `DynamicQuantizeLinear` 49 个。权重按输出通道量化为 int8，三个嵌入表为 uint8。`fp32/` 的模型只用标准算子，但文件有 141 MiB。

因此推理切片按下面的路线实现：

1. 用 `tokenizers` 分词，用 `candle-core` 按 12 层 BERT 加分类头手写前向计算。
2. 从 `model_int8.onnx` 读出 274 个初始值的名称、形状和外部数据偏移，从 `model_int8.onnx_data` 读权重，加载时按通道反量化。读取 ONNX 只需要解析少数几个 protobuf 字段，不引入 `protoc`。
3. 激活值不做动态量化，数值会和 ONNX Runtime 的 int8 结果有差异。验收以 §3.1 第 5 条的模型卡示例为准，再用一组固定样本对比 ONNX Runtime 的参考输出，样本和容差在推理切片的 PR 里给出。

速度参考：同一台机器上用 `tract-onnx`（正常构建，带汇编内核，单线程）跑 `fp32/` 模型，一个 512 词片段窗口 5 次中最快 188 ms，加载和优化 578 ms，进程峰值内存 372 MB。对一句含人名、地址、邮箱和电话的中文样例，逐词片段的标签都正确。这只说明原生速度的量级，`zenpie-detect` 的实际耗时和内存在推理切片里实测。
