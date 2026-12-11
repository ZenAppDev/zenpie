# ZenPie 请求处理（`middleware`）与用量统计（`observer`）管线规范

> 状态：已落地（脱敏后还原与宿主本机识别选型见 [ADR-0017](../adr/0017-Redact-then-restore-with-host-local-detection.md)）。
> 配套文档：[PRODUCT.md](../../PRODUCT.md)、[01-architecture.md](01-architecture.md)、[02-layout.md](02-layout.md)、[03-plugin-abi.md](03-plugin-abi.md)、[06-e2e-testing.md](06-e2e-testing.md)、[11-persistence-and-caching.md](11-persistence-and-caching.md)。

---

## 1. 定位与五条硬原则

`middleware`（请求处理）与 `observer`（用量统计/观测）是运行在 `zenpie serve` 网关内的两类多例扩展槽位（`cardinality = "multi"`）：

1. **零启用零开销**：未启用任何 `middleware.*` 或 `observer.*` 时，网关直接跳过管线循环与事件构造，AI 接口与 `/mcp` 零额外分配。
2. **显式确定性顺序**：`middleware.*` 执行顺序由 `data/gateway.json` 中 `pipeline.middlewares` 的有序列表唯一决定，不依赖目录扫描或字典序。
3. **不越权、不穿防**：请求处理链位于密钥鉴权与 AI 工具白名单守门之后，禁止扩大模型/MCP 可见范围、禁止突破网络范围规则或篡改 `X-Zenpie-*` 单跳防环头。
4. **流式零拷贝优先**：不改写载荷的插件原样透传 `BodyHandle`，Wasm 线性内存零增长；流式改写 SSE 时通过 `body-new-pipe` + `zenpie:abi@1.x#return` 提前交出响应头（[03-plugin-abi.md §4.4.5](03-plugin-abi.md)）。
5. **用量统计严格异步只读**：每个 `observer.*` 拥有独立有界异步队列，慢响应、队列满或插件陷阱绝不阻塞主请求；事件入队前强制经宿主凭据脱敏。

---

## 2. 数据面执行管线

```text
客户端 / AI 工具 (:3625 /v1/* 与 /mcp)
  │
  ▼  1. 调用密钥鉴权 → 锁定当前工具可见范围与网络范围规则
  ▼  2. 请求处理链 (M1 → M2 → ... → Mk on-request；支持透传、替换 BodyHandle 或短路返回)
  ▼  3. 业务执行 (router → 多密钥池 → provider.* / 远程服务器单跳转发，或 mcp-hub)
  ▼  4. 响应处理链 (Mk → ... → M2 → M1 on-response 洋葱逆序；短路时仅回溯外层已通过前缀)
  │
  ├──▶ 返回客户端响应
  └──▶ 5. 宿主脱敏管线 ──▶ 6. 异步独立有界队列扇出 ──▶ observer-1..m (on-event / flush)
```

### 2.1 `middleware.*` 对称短路、故障策略与保护边界

- **上下文与短路**：宿主传入 `ctx`（含 `request_id`、`surface` `"inference"|"mcp"`、`agent_id`、`model`、`target_zone`、`short_circuited_by` 与单插件上限 `64 KiB` 的只读 `middleware_meta`）。当 `M2.on-request` 返回 `short_circuit = Some(resp)` 时，跳过后续中间件与上游，仅逆序执行外层 `M1.on-response`；同时返回 `req` 与 `short_circuit` 视为 `invalid-input`。
- **故障隔离策略（`on_error`）**：
  - `fail_open`（常规默认）：超时、Fuel 耗尽或返回错误时记录告警并原样旁路跳过。
  - `fail_closed`（脱敏等安全插件推荐）：`on-request` 故障立即返回 `503 (middleware_failed)`，**绝不将未脱敏载荷发往上游**；`on-response` 在响应头发出前返回 `503`，已流式发出响应头时以流错误终止管道并作废该 Wasm 实例。
- **句柄回收与防越界复核**：替换 `BodyHandle` 后宿主立即回收旧句柄；出链后宿主强制重写/复核 `X-Zenpie-Via`、`X-Zenpie-Hops-Remaining` 等内部头，若插件将模型或地址改出当前调用密钥授权范围则直接以 `403 (scope_violation)` 拦截。

### 2.2 `observer.*` 有界队列、脱敏与停机排空

- **独立背压与异常自动避开**：每插件独立 `mpsc::channel`（默认容量 `1024`，上限 `8192`），主路径只做非阻塞 `try_send`（共享同一份脱敏 `Arc<ObserverEvent>`，满队列按 `drop_newest` 计入 `dropped_events`）；连续失败达阈值（默认 5 次）自动进入 30 秒冷却，到期半开探活恢复。
- **强制脱敏与标准事件**：入队前自动抹除所有已保存密钥、`Authorization` / `X-Api-Key` / `X-Zenpie-Admin-Key` 与 OAuth 令牌，默认不含请求/响应正文；标准事件覆盖 `request.started`、`request.completed`、`request.failed`、`keypool.outcome`、`mcp.tool_called` 与 `plugin.lifecycle`。
- **有序刷盘（`flush`）**：周期性（默认 30 秒且有新事件）、手动调用 `POST /api/v1/observers/{id}/flush`、插件重载或 `zenpie stop` 停止服务时，在排空预算内处理剩余队列并执行 `observer.flush()`。

---

## 3. 参考插件、管理接口与界面归位

- **官方参考插件（`ZenAppDev/zenpie-plugins`，零内核特权）**：
  - `middleware-redact`（推荐 `fail_closed`）：`on-request` 将敏感值替换为稳定占位符，将加密映射放入 `ctx.middleware_meta`，`on-response` 还原真实值使本地 AI 工具正常读写文件与执行命令；已发往上游的历史文本保持首次替换一致，避免破坏智能选路连续对话保持与上游提示词缓存（决策与宿主本机识别规划见 [ADR-0017](../adr/0017-Redact-then-restore-with-host-local-detection.md)）；桌面端插件详情面板提供 `test_redact` 脱敏前后对比预览卡片（[`crates/zenpie-desktop/src/ui/plugins/redact_diff.rs`](../../crates/zenpie-desktop/src/ui/plugins/redact_diff.rs)），展示原文/脱敏/还原文本、占位符映射表与未还原校验状态。
  - `observer-ledger` / `observer-budget` / `observer-otel`：异步聚合按日用量账本、预算提醒或导出脱敏遥测。
- **管理接口与桌面端归位（对齐 [02-layout.md](02-layout.md)）**：
  - 管理接口（`:3626`）提供 `GET/PUT /api/v1/pipeline`、`POST /api/v1/observers/{id}/flush` 及 SSE `pipeline.updated` / `observer.health_changed`（实现见 [`crates/zenpie-gateway/src/gateway/pipeline.rs`](../../crates/zenpie-gateway/src/gateway/pipeline.rs)）。
  - 桌面端不增加一级侧栏项：请求处理顺序与故障策略内嵌于 `路由与转发 -> 请求处理顺序` 标签页；两类插件的安装、分类筛选与声明式设置在 `插件管理` 的 `请求处理` 与 `用量统计` 分类下统一管理。

---

## 4. 端到端验收锚点

由 [`tests/e2e/tests/daemon_pipeline.rs`](../../tests/e2e/tests/daemon_pipeline.rs) 完整覆盖：

- **`E2E-MW-001..003`**：显式顺序与短路对称、千块 SSE 透传零内存增长与流式改写零句柄泄漏、`fail_open` vs `fail_closed` 隔离及越权改模型/伪造内部头拦截。
- **`E2E-OBS-001..002`**：慢插件/满队列零主路径阻塞与全字段密钥脱敏、连续故障冷却隔离及停服 `flush()` 零丢账。
