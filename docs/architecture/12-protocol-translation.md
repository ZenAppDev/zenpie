# 接口格式转换

## 这篇讲什么

AI 工具的请求格式经常和上游模型接口的格式不一致：同一个客户端调用 Claude 模型，或者一条备用路线里主备供应商用的是不同格式。这篇讲宿主在什么时候根本不需要转换、什么时候把请求交给插件、以及转换失败时用户会看到什么。写给要接入新供应商、或者要排查格式错误和兼容模式的人。

## 设计边界

**请求格式和上游一致时，宿主直接转发。** 宿主不改动内容，把请求体原样发给上游，把上游返回的数据直接转给调用方。

**请求格式和上游不一致时，交给 protocol 插件转换。** 宿主没有内置的格式转换器。所有跨格式转换都由 `Slot::Protocol` 插件完成，官方插件是 `core/protocol-bridge`。

**协议表是开放的字符串。** 可用的端点由三部分合并而成：宿主的基线端点、`Slot::Protocol` 声明的端点、`Slot::Provider` 声明的端点。协议 id 不写死在宿主里，插件可以注册新的入站端点。合并逻辑见 [`crates/zenpie-gateway/src/gateway/protocol/table.rs`](../../crates/zenpie-gateway/src/gateway/protocol/table.rs)。

**`protocol` 接口只有三个导出。** WIT 里只有 `capabilities`、`translate-request` 和 `translate-response`（见 [`wit/zenpie-plugin.wit`](../../wit/zenpie-plugin.wit)）。入站探测、思考强度提取、上游拒绝识别、联网搜索轮次的解析与合成都复用这两个转换导出：宿主在同一次调用里用 `ctx.op` 说明这次要做哪件事，插件按 `op` 分支。这些不是独立接口，见 [`crates/zenpie-gateway/src/gateway/protocol.rs`](../../crates/zenpie-gateway/src/gateway/protocol.rs) 的 `call_request_control_op` 与 `call_response_control_op`。

**桌面端显示什么由插件决定。** 协议说明和调用示例来自插件的 `protocol-catalog` 和 `protocol-snippets` 动作，宿主不写死这些文案和代码片段。桌面端将统一端点、curl/SDK 示例、4×4 协议兼容矩阵与兼容策略集中展示在「服务与密钥 → 快速接入代码」，见 [`crates/zenpie-desktop/src/ui/settings/gateway_quickstart.rs`](../../crates/zenpie-desktop/src/ui/settings/gateway_quickstart.rs)。

**没装 protocol 插件时，同格式照常可用。** 跨格式请求返回 `503`，并提示安装协议转换插件。

## 协议表

**对话类四套格式可以互相转换**：OpenAI Chat、OpenAI Responses、Anthropic、Gemini。任何一套都能转成另外三套。

**非对话类只在同格式时直接转发**：`embeddings`、`rerank`、`images`、`videos`。它们在语义上不能和对话生成互转。完整清单和每套格式的路径在 [`crates/zenpie-gateway/src/gateway/protocol/table.rs`](../../crates/zenpie-gateway/src/gateway/protocol/table.rs) 的 `baseline_endpoints`。

非对话请求有四条固定规则：

1. **不会被当成对话候选。** 非对话协议的可转换目标列表是空的，聊天候选不会误接这类请求。
2. **不注入思考强度参数。** 不会给这类请求加 `reasoning_effort` 或 `thinking`，也不会触发智能选路的对话摘要。
3. **模型名不变时原样转发字节。** 宿主不做重新序列化，大批量向量浮点不会因为一次编解码丢精度。只有模型名映射到上游的另一个名字时，才改写顶层的 `model` 字段。
4. **同步给 AI 工具的对话模型列表会剔除它们。** 纯向量和重排模型不会出现在 AI 工具的对话模型选择器里。

## 一个请求怎么被转换

```text
入站请求（格式 M）
  ↓
① 调用密钥鉴权与网络范围检查
  ↓
② 请求处理链（格式 M）
  ↓
③ 选路：得到一个候选序列
  ↓
④ 逐个候选尝试，看这个候选的上游格式 N
      ├ N 与 M 相同：宿主直接转发，不改动内容
      └ N 与 M 不同：translate-request(M → N) 之后再转发
  ↓
⑤ 拿到上游响应：N 与 M 相同就把数据直接转给调用方；不同就 translate-response(N → M)
  ↓
⑥ 响应处理链（格式 M）
  ↓
⑦ 返回客户端
```

**转换发生在候选循环里。** 宿主对每个候选单独看目标格式，同格式就直通，不同格式才调插件，所以同一请求里可以既有直通的候选也有需要转换的候选。

**换格式的候选时从原始请求重新转换。** 主候选失败、回退到另一个格式的候选时，宿主从请求处理链之后的原始请求开始重新转换，不做两次链式转换。

**实例数和空闲超时是通用运行时配置。** 协议插件的并发实例池上限、单次调用超时和流式空闲超时都来自通用的 Wasm 运行时配置，不是 protocol 槽位专有的，见 [`crates/zenpie-host/src/wasm.rs`](../../crates/zenpie-host/src/wasm.rs) 的 `RuntimeConfig`。

**热更新等旧实例上的请求跑完。** 插件被替换时，旧实例不会立刻释放：它上面正在跑的流式请求结束后才回收，所以升级插件不会打断正在输出的响应。

## 降级与出错

**`best_effort`（默认）。** 尽力把系统指令、多模态内容、工具调用、思考文本和流式 token 用量映射过去。目标格式无法表达的厂商专有字段会被丢掉，同时在响应头 `X-Zenpie-Translation-Warnings` 里给出警告，也记进这次请求的追踪。这个警告头默认开启，可以在协议配置里关掉。桌面端请求详情抽屉会把这些转换与降级告警翻译成中文说明，见 [`crates/zenpie-desktop/src/ui/usage/trace_drawer.rs`](../../crates/zenpie-desktop/src/ui/usage/trace_drawer.rs)。

**`strict`。** 遇到目标格式无法原生表达的字段直接返回 `400`，不猜也不丢。

**转换失败的处理。** 响应头发出前转换失败，宿主换下一个候选；没有别的候选时返回 `502`。响应头已经发出、流已经开始之后插件出错，宿主只能结束这条流，此时改不了状态码。
