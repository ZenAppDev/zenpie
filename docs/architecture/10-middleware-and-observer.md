# 请求处理与用量统计

## 这篇讲什么

请求处理（`middleware`）在请求发往上游之前和响应回到客户端之前插入插件代码；用量统计（`observer`）在旁边异步记录发生了什么。两者都跑在 `zenpie serve` 网关里，都可以同时装多个。这篇写给要配置请求处理插件、或者要判断某个请求在哪里出了错的人。

## 五条原则

**1. 没启用任何插件时没有任何额外开销。** 没有请求处理插件时，中间件列表为空，请求直接进上游；没有用量统计插件时，事件连构造都不做。

**2. 执行顺序由配置里 `pipeline.middlewares` 的列表顺序决定。** 请求阶段按列表顺序执行，响应阶段按同一份列表逆序执行。顺序不看目录扫描结果，也不看插件 id 的字母序。

**3. 中间件不能扩大可见范围、不能改 `X-Zenpie-*` 开头的内部头、不能突破网络范围。** 请求处理链跑在调用密钥鉴权之后，鉴权那时已经确定了这次请求能用哪些模型、能去哪个网络范围。插件伪造或篡改内部头、把请求地址改掉，都会被宿主拦下。

**4. 不改写内容的中间件把响应句柄原样传下去。** 传下去的是同一个数据句柄，宿主不复制请求体或响应体。改写内容的插件用管道逐块接，不必等整条流结束。

**5. 用量统计只读、异步，永远不阻塞主请求，事件入队前先脱敏。** 队列满、插件慢或插件出错都不会让主请求等待。

## 请求处理链

```text
客户端 / AI 工具
  ↓
① 调用密钥鉴权：确定这次请求能用哪些模型、能去哪个网络范围
  ↓
② 请求处理链：M1 → M2 → … → Mk
  ↓
③ 选路与上游调用：本机供应商，或转发给远程服务器
  ↓
④ 响应处理链：Mk → … → M2 → M1
  ↓
⑤ 返回客户端
```

实现见 [`crates/zenpie-gateway/src/gateway/pipeline.rs`](../../crates/zenpie-gateway/src/gateway/pipeline.rs) 与 [`crates/zenpie-gateway/src/gateway/pipeline/middleware.rs`](../../crates/zenpie-gateway/src/gateway/pipeline/middleware.rs)。

**上下文对下游只读。** 每个中间件拿到的是一份 JSON 快照，里面有请求 id、`surface`（`inference` 或 `mcp`）、agent、模型、目标网络范围、是谁短路的，以及各插件写下的附加数据。插件改自己手里的副本不会影响宿主。插件想往下游留数据，就写回 `meta`，宿主按插件 id 分开存放，一个插件只能写自己的那份。

**短路只回溯外层。** 某个中间件决定短路时，跳过它后面的中间件和上游，只倒着执行它外层已经通过的中间件的响应处理。上游根本没被调用。

**同时返回新请求和短路信号，视为这个中间件出错。** 两个都给了，宿主无法判断插件想要哪个结果，按它的出错策略处理，并记一次错误。

**出错策略两种：**

- `fail_open`（默认）：记录告警，跳过这个中间件继续走后面的流程。
- `fail_closed`：直接返回 `503`，绝不把没处理过的请求发出去。脱敏这类安全插件应该用它。响应处理阶段出错时同样返回 `503`。

**越权直接拒绝。** 中间件把模型或请求地址改到调用密钥授权范围之外，宿主返回 `403`，并说明是哪个插件改的。

## 用量统计

- **一个插件一条队列。** 每个用量统计插件有自己独立的有界队列，满了丢掉最新进来的那条，计入丢弃数，并按限流间隔发一条 SSE 告警。主请求只做一次非阻塞投递，不等待。
- **连续失败就暂停一段时间。** 连续失败达到阈值后暂停送事件，冷却到期先放一条探测事件，成功才恢复正常投递。阈值和冷却时长在 [`crates/zenpie-gateway/src/gateway/pipeline/observer.rs`](../../crates/zenpie-gateway/src/gateway/pipeline/observer.rs)。
- **脱敏按值匹配。** 事件在入队前脱敏，匹配的是密钥前缀模式和已经保存的密钥明文，不是请求头名字。前缀见 [`crates/zenpie-gateway/src/gateway/pipeline.rs`](../../crates/zenpie-gateway/src/gateway/pipeline.rs) 的 `redact_observer_text`。默认事件不带请求体和响应体。
- **什么时候刷盘。** 定时刷（有新事件才刷）、调用 `POST /api/v1/observers/{id}/flush` 手动刷、插件重载或停用前先把队列排空、网关停止时排空全部队列。
- **过滤协议握手噪音与精准记录终态。** `/mcp` 的握手、心跳与发现请求不发业务 `request.completed` 事件（见 [`crates/zenpie-gateway/src/gateway/inference/mcp.rs`](../../crates/zenpie-gateway/src/gateway/inference/mcp.rs)）；对话请求在响应流真实结束后统一上报用量、思考强度、协议转换告警与「请求模型 vs 上游实际返回模型」差异。仅在尚未送达协议级终态完成信号且上游未干净到达 EOF 时，客户端主动断连才记为取消（HTTP 499、`RequestPhase::Cancelled`）；已交付完成信号后客户端提前断连仍按正常完成（HTTP 200）收尾，见 [ADR-0026](../adr/0026-pluginize-usage-recording-and-live-flow-phases.md)。

## 界面在哪

- 不增加一级侧栏项。
- 中间件执行顺序、启停、作用域、出错策略以及观察者队列状态与立即刷盘，统一汇总在「服务与密钥 → 中间件与观察器」（[`crates/zenpie-desktop/src/ui/settings/gateway_pipeline.rs`](../../crates/zenpie-desktop/src/ui/settings/gateway_pipeline.rs)）；装了至少一个请求处理插件时，「路由与转发 → 请求处理顺序」也会提供快捷调整入口。
- 两类插件的安装、分类筛选和设置在「插件管理」的「请求处理」和「用量统计」分类下。
- 在「用量与额度」页，每个已启用的用量统计插件展示中文名、数据去向（本地加密存储或远端遥测推送）、「立即同步」按钮（将内存缓冲队列立即刷入该插件，而非导出文件）以及「插件详情」跳转入口，见 [`crates/zenpie-desktop/src/ui/usage/overview/observers.rs`](../../crates/zenpie-desktop/src/ui/usage/overview/observers.rs)。
- 未启用用量统计插件时，「用量与额度」和「请求记录」只展示简洁的安装引导；启用后点开 `580px` 请求详情抽屉，可用「面积图」或全宽「20×10 华夫格」查看上下文构成，见 [`crates/zenpie-desktop/src/ui/usage/trace_drawer.rs`](../../crates/zenpie-desktop/src/ui/usage/trace_drawer.rs) 与 [`crates/zenpie-desktop/src/ui/usage/context_card_viz.rs`](../../crates/zenpie-desktop/src/ui/usage/context_card_viz.rs)。
