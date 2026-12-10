# zenpie WebSearch 架构设计：反射为 MCP 工具与配置

> 状态：v2（2026-12-10，混合原生透传/跨协议互转 + 插件模拟回退见 [ADR-0019](../adr/0019-Remove-built-in-hubs-and-yellow-pages-fetchers-w.md)）。
> 配套文档：总体架构见 [01-architecture.md](01-architecture.md)，桌面端布局见 [02-layout.md](02-layout.md)，插件 ABI 与加载器见 [03-plugin-abi.md](03-plugin-abi.md)，CI/CD 发版与 OTA 见 [04-cicd-ota.md](04-cicd-ota.md)，插件索引自发现与更新决策见 [ADR-0013](../adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)，端到端测试规范见 [06-e2e-testing.md](06-e2e-testing.md)，多实例对等联邦规范见 [08-multi-instance-federation.md](08-multi-instance-federation.md)，MCP Hub 规范见 [09-mcp-hub.md](09-mcp-hub.md)，Skills Hub 规范见 [10-skills-hub.md](10-skills-hub.md)，本地优先持久化与多层缓存规范见 [11-persistence-and-caching.md](11-persistence-and-caching.md)。

---

## 1. 定位、设计动因与非目标

ZenPie 的定位是**路由与配置工作台**，不是 Agent 本身。它负责模型路由、MCP 工具、Skills、Profile 与多 Agent 配置的安全编排；真正的对话上下文与任务执行循环始终由外部 Agent（`opencode`、`claude`、`codex`、`pi`、`dsh`、`zed` 等）完成。

对这些外部 Agent 而言，工具接入的开放标准是 **MCP（Model Context Protocol）**。如果微内核为联网搜索单设一个独立的 `websearch` 独占槽位、独立侧栏和独立 Profile 维度，既会制造两套平行的工具分发与权限过滤体系，也会把单一工具类能力写死进微内核。

因此，WebSearch 的架构形态是**反射为标准 MCP 工具/插件能力**——由官方独占 `mcp` 插件（`mcp-hub`）统一承载并对外暴露以下标准 MCP 工具（社区亦可按标准 MCP 插件/服务形态接入替代或增强搜索源）：

- `web_search`：执行网页搜索并返回归一化结果列表。
- `fetch`：抓取指定网页并返回可读正文与必要元数据。

据此明确边界：

- **不是独立微内核槽位**：内核不设 `websearch` 槽位，不参与独占槽位计数与切换。
- **不是独立官方核心插件**：官方核心独占插件固定为 **3 个**——`router-core`（`router`）、`mcp-hub`（`mcp`）、`skills-hub`（`skills`）；模型供应商（`provider`）与 Agent 适配器（`agent`）继续作为多例插件。
- **不是独立侧栏或独立能力中心页面**：搜索源、KeyPool 与分配配置统一归入「能力中心 → MCP」详情页。
- **不是独立 Agent Profile 维度**：属于 MCP 工具授权与静/动态加载配置的一部分。
- **不是内置 Agent**：ZenPie 不内置聊天窗口，不代替外部 Agent 发起搜索决策或执行多步推理。

---

## 2. MCP 工具契约与反射链路

```text
  外部 Agent（Claude Code / Codex / OpenCode / Zed / ...）
       │ HTTP /mcp                          │ stdio: zenpied mcp [--profile <name>]
       └──────────────────┬─────────────────┘
                          ▼
             zenpied（API Key 鉴权 · Profile 解析 · 按 Agent 白名单过滤）
                          │
                          ▼
             mcp-hub（独占 mcp 槽位：discover-catalog / load-tool-schema / call-tool）
                 ├─ 外部上游 MCP Server / 社区标准 MCP 插件
                 └─ 反射的 WebSearch 工具集（web_search / fetch）
                          │
                          ▼
             搜索源适配器（内置源 + 自定义 HTTP 模板）
                 ├─ 宿主通用 KeyPool（跨源回退 + 单源多 Key + 冷却/探活）
                 └─ 宿主纯 Rust reqwest（http_allow_hosts 白名单 + SSRF 防护 + 脱敏）
```

`mcp-hub` 对内实现 `discover-catalog`、`load-tool-schema` 与 `call-tool`，对外由 `zenpied` 的 `/mcp` 暴露标准 MCP `tools/list` 与 `tools/call`，并由 `zenpied mcp` 提供 stdio 桥接，让只支持 stdio MCP 的既有 Agent 接入同一套工具目录、Profile 与权限过滤。

### 2.1 工具 ID 与输入输出契约

| 工具 ID | 输入 | 输出 |
| --- | --- | --- |
| `web_search` | `query: string`；可选 `max_results: integer`、`allowed_domains: string[]`、`blocked_domains: string[]` | 归一化结果列表，每项包含标题、校验过的安全 URL、摘要与来源标识 |
| `fetch` | `url: string` | 最终 URL、标题、可读正文、截断标记与内容类型；严禁返回原始密钥或请求凭据 |

工具 ID 与返回结构对 Agent 保持稳定，上游搜索源（AnySearch、Tavily、Exa、Brave、DuckDuckGo 或自定义 HTTP 模板）的协议差异、域名过滤（原生参数或 `site:`/`-site:` 算子）、多源 Mix 轮询去重与插件内冷却缓存全部由 `core/mcp-hub` 吸收，Agent 无需感知底层搜索源切换。

### 2.4 推理面混合 WebSearch（原生透传、跨协议互转与插件模拟回退）

除外部 Agent 经 `/mcp` 显式调用 `web_search` 外，部分客户端会在模型推理请求中直接附带原生搜索工具声明（如 Anthropic / Claude Code 的 `web_search_20250305`、`web_search_20260209`，OpenAI Responses 的 `web_search` / `web_search_preview`，OpenAI Chat 的 `web_search_options`，以及 Gemini 的 `googleSearch`）。宿主与插件按四层职责协同处理（[ADR-0019](../adr/0019-Remove-built-in-hubs-and-yellow-pages-fetchers-w.md)）：

1. **能力声明（`provider.*` 插件）**：各供应商插件在模型目录中声明结构化 `web_search` 元数据（支持的协议列表 `protocols`、`with_function_tools` 约束与上游 quirk；如 `provider-zenmux` 实时读取 `endpoints[].adapters[].builtin_tools`，Gemini 在存在函数工具时强制 `with_function_tools = false`）。
2. **策略裁决（`crates/zenpie-core/src/config.rs`、`crates/zenpie-gateway/src/gateway/inference.rs`）**：支持全局与单供应商 `WebSearchMode`（`auto` 默认 / `native_only` / `emulate` / `off`）。`inference.rs` 先做零开销字节预扫；当请求携带原生搜索工具时结合目标协议、模型 `web_search` 能力、是否存在函数工具与 `Slot::Mcp` 激活状态裁决：原生支持则直通或跨协议互转；原生不支持（或策略设为 `emulate`）且 `Slot::Mcp` 已激活则走插件模拟；均不可用或设为 `off` 时平滑剥离搜索工具声明，避免上游报 `400`。
3. **跨协议互转与历史回放清洗（`core/protocol-bridge`）**：通过 `CanonicalWebSearch` 双向互转 Anthropic / OpenAI Responses / OpenAI Chat / Gemini 原生搜索工具、结果块与引用（`citations_delta` / `url_citation` / `groundingMetadata`）。模拟模式统一生成带 `srvtoolu_zp_` 前缀的合成调用 ID，并在后续多轮回放前剥离合成搜索工具块，避免上游拒绝未知服务器工具 ID。
4. **薄宿主有界模拟循环（`crates/zenpie-gateway/src/gateway/inference.rs`）**：网关本身不含任何搜索引擎实现，仅在模拟模式下运行有界多轮循环（上限 `min(max_uses, 6)` 轮，并带 `X-Zenpie-Searching` 递归防环头）：拦截替身函数调用，透传 `allowed_domains`/`blocked_domains` 并发调用 `Slot::Mcp::call-tool("web_search", ...)`，将结果合成为原生搜索事件与引用流回客户端，并累加各轮 `usage` 与 `web_search_requests` 遥测。

### 2.2 插件侧调用

宿主调用 `mcp-hub` 时统一走 `call-tool`，按 `tool-id` 分派：

```json
{
  "ctx": { "agent": "claude" },
  "tool-id": "web_search",
  "args": { "query": "rust wasm runtime", "max_results": 5 }
}
```

`fetch` 复用同一入口，仅将 `tool-id` 设为 `fetch` 并传入 `args.url`。完整 WIT 契约与插件打包规范见 [03-plugin-abi.md](03-plugin-abi.md)。

### 2.3 Agent 侧接入方式

- **HTTP 接入**：Agent 直连 `zenpied` 的 `/mcp`，按标准 MCP 协议调用 `tools/list` 与 `tools/call`。
- **stdio 接入**：Agent 启动 `zenpied mcp [--profile <name>]`；桥接层复用同一套 Profile 解析、API Key 鉴权与 Agent 工具过滤，转发至本机或远端 `/mcp`，不引入第二套权限逻辑。
- **动态渐进加载**：工具设为 `dynamic` 时，Agent 先通过 `zenpie_find_tools` 检索，再由 `zenpie_call_tool` 展开 Schema 并调用命中的 `web_search` 或 `fetch`。

---

## 3. 路由与 Profile 配置模型

Profile 由四项正交能力组成，WebSearch 归属 MCP 工具，不再单设维度或绑定指令规则：

1. **模型与路由**：模型供应商（`provider.*`）、路由组与回退策略（`router`）。
2. **MCP 工具**：外部上游 MCP 工具与反射为 MCP 工具的 `web_search` / `fetch`，统一配置启用状态、目标 Agent 与 `static` / `dynamic` 加载模式。
3. **Skills**：技能条目、目标 Agent 与 `static` / `dynamic` 加载模式。
4. **指令规则**：`AGENTS.md` / `CLAUDE.md` 等受管 Markdown 区块，与 WebSearch 完全解耦。

Global Profile 提供默认配置，Project Profile 覆盖项目级设置，Agent 授权白名单在服务端做最终收窄。后加入的新搜索源或新 MCP 工具不得自动扩大既有 Agent 的可见范围。

`mcp-hub` 按工具条目保存分配，不设置独立的 `websearch` Profile 字段：

```json
{
  "assignments": [
    {
      "id": "web_search",
      "label": "Web Search",
      "enabled": true,
      "targets": { "mode": "specific", "agents": ["claude", "codex"] },
      "load_mode": "dynamic"
    },
    {
      "id": "fetch",
      "label": "Fetch",
      "enabled": true,
      "targets": { "mode": "specific", "agents": ["claude"] },
      "load_mode": "static"
    }
  ],
  "search": {
    "sources": ["tavily-main", "brave-backup"],
    "fallback": "failover"
  }
}
```

**桌面端界面归位（对齐 [02-layout.md](02-layout.md)）**：

- 左侧「能力中心」主导航仅展示 `MCP` 与 `Skills` 等当前激活的独占总控插件，不单设 `WebSearch` 菜单项。
- `web_search` / `fetch` 的目标 Agent 分配、静/动态切换、搜索源优先级与 `KeyPoolEditor` 均在 `MCP` 详情页中统一管理。
- 「Agent 接入」卡片与右侧抽屉保留“模型、MCP、Skills、指令”四项开关；其中 MCP 摘要可展示包含 `web_search` / `fetch` 在内的工具数量与加载模式，不增设独立 WebSearch 开关。

---

## 4. 搜索源适配、扩展粒度与宿主 `KeyPool` 复用

搜索源扩展采用两层策略：常规多源搜索由 `mcp-hub` 内置源 + 自定义声明式 HTTP 模板承载；需要复杂私有逻辑或独立运行时扩展的搜索能力，直接以标准社区 MCP Server / MCP 插件接入 `mcp-hub`，不在内核引入私有“二级搜索引擎子插件”协议。

搜索源适配、多源回退和单源多 Key 调度均归属 `mcp-hub` 的搜索工具配置：

- **内置源 + 自定义 HTTP 模板**：每个搜索源声明端点 URL、鉴权方式、请求/响应字段映射、优先级与健康状态。官方内置常见搜索引擎（如 Tavily、Exa、Brave、SearXNG 等），用户或社区可通过声明式 HTTP 模板扩展自定义源。
- **跨源回退**：按用户配置的顺序或健康状态在多个搜索源之间切换；单个搜索源故障只影响该源调度，不得拖垮整个 MCP 工具目录。
- **单源多 Key 调度**：每个搜索源可绑定一个 `KeyPool`，支持 `random`、`round_robin`（可加权）与 `failover` 三种策略。
- **复用宿主通用 `KeyPool` 原语**：微内核继续提供统一的加密存储（`enc:v1:`）、多凭据调度、冷却与日志脱敏能力，供模型 `provider` 与 `mcp-hub` 搜索工具共同调用。
- **健康状态机**：`429`、额度耗尽、`5xx` 与超时按 `Retry-After` 或指数退避进入冷却，到期后半开探活恢复；`401` / `403` 立即标记 Key 失效并摘除跳过。
- **凭据隔离边界**：API Key 明文只留在宿主与 `mcp-hub` 受控调用链内，绝不进入 Agent 可见的工具参数、返回结果、日志或观测事件。
- **原生 UI 组件复用**：`SettingType::KeyPool`（`ui::KeyPoolEditor`）在 `MCP` 详情页的搜索工具配置与「模型与路由」供应商配置间复用。

---

## 5. 按 Agent 授权与底层强隔离

- **授权粒度是 MCP 工具**：授权对象为 `web_search` / `fetch` 等 MCP 工具，而非单个搜索源或独立 WebSearch 维度。Agent 获得 `web_search` 授权后，由 `mcp-hub` 按该工具配置的搜索源与回退策略代为执行。
- **默认不可见**：未启用的工具、未分配给当前 Agent 的工具，以及未绑定 Agent 的调用方尝试访问限定工具时，均不得出现在 `tools/list` 中。
- **防探测一致错误**：调用不可见工具与调用不存在工具返回一致的“未知工具”错误，不向未授权 Agent 泄露工具是否存在。
- **服务端强制收窄**：API Key 可绑定到目标 Agent；`/mcp` 与 `zenpied mcp` stdio 桥接必须在服务端按 Agent 执行过滤，绝不只靠桌面端界面隐藏。
- **变更即时生效**：撤销授权、停用 `mcp-hub` 或切换 Profile 后立即对新请求生效；在途请求按既有预算结束，不得继续获取已撤销工具能力。

---

## 6. `static` / `dynamic` 渐进加载

静/动态是 MCP 工具的统一加载模式，WebSearch 不单设开关：

| 加载模式 | `web_search` / `fetch` 行为 |
| --- | --- |
| `static` | 在 `tools/list` 中直接暴露完整工具 Schema，Agent 可直接调用 |
| `dynamic` | `tools/list` 仅暴露 `zenpie_find_tools` / `zenpie_call_tool`；检索命中后展开目标 Schema，首次调用时懒初始化搜索适配器或连接上游，闲置后按策略回收 |

同一 Profile 下允许同时混排 `static` 与 `dynamic` MCP 工具。动态模式只降低初始上下文 Token 与冷启动开销，不改变任何权限隔离、安全限制或失败语义。

---

## 7. 安全边界与失败行为

- **出站白名单与 SSRF 防护**：仅允许访问经用户批准的 `http_allow_hosts` HTTPS 主机；默认拒绝私网、回环、链路本地地址与指向私网/非白名单目标的危险重定向（本地开发调试例外必须显式开启）。
- **资源与超时硬上限**：搜索请求大小、`fetch` 响应体大小、返回正文长度、单次超时与并发数均设硬上限；超限时返回结构化错误或显式截断标记，不得静默截断并伪装完整成功。
- **外部不可信内容边界**：网页搜索摘要与抓取正文均属于外部不可信数据。返回结果应携带来源元数据，宿主与插件严禁把网页文本当成系统指令执行。
- **标准 MCP 错误表达**：工具调用失败以 MCP `isError: true` 返回安全、可诊断的错误摘要；严禁将 API Key、内网地址或内部堆栈暴露给 Agent。
- **可重试回退边界**：仅对网络抖动、`429` 限流、`5xx` 与超时触发跨源回退；参数校验失败、权限拒绝与无效配置不盲目重试。
- **全源失败语义**：所有候选搜索源均失败时返回聚合失败与可诊断原因，不返回空成功列表，也不阻断同实例其他外部 MCP 工具的正常调用。
- **脱敏审计**：观测与日志仅记录工具 ID、搜索源标识、HTTP 状态码、耗时与 Key 健康状态变化，严禁记录 Key 明文或敏感凭据片段。

---

## 8. E2E 验收锚点

端到端验收纳入 [06-e2e-testing.md](06-e2e-testing.md) 体系（全链路遵循 Hermetic 无外网本地 Fake 服务原则）：

| 锚点 | 所属层 | 验收重点 |
| --- | --- | --- |
| `E2E-WEBSEARCH-001` | Layer B (`daemon`) | `/mcp` 统一经 `mcp-hub` 的 `call-tool` 暴露并调用 `web_search` / `fetch`，返回归一化 MCP 结果 |
| `E2E-WEBSEARCH-002` | Layer B (`daemon`) | 单源多 Key、跨源回退、`429` 冷却、`401` 失效摘除与冷却到期半开恢复符合配置 |
| `E2E-WEBSEARCH-003` | Layer B (`daemon`) | Global / Project Profile 与 Agent 白名单共同收窄；未授权 Agent 既看不到也调不了工具 |
| `E2E-WEBSEARCH-004` | Layer B (`daemon`) | `static` 直出完整 Schema；`dynamic` 先检索后展开，并按需初始化与闲置回收 |
| `E2E-WEBSEARCH-005` | Layer B (`daemon`) | 私网/回环、危险重定向、超大响应、超时与全源失败均被安全拒绝或明确报错，不拖垮其他 MCP 工具 |
| `E2E-WEBSEARCH-006` | Layer B (`daemon`) | `zenpied mcp` stdio 桥接完整复用 `/mcp` 的 Profile、鉴权与工具可见性，不产生第二套权限配置 |

桌面端同步验收（Layer C `desktop`）：主侧栏「能力中心」仅包含 `MCP` 与 `Skills` 入口；WebSearch 源与 KeyPool 配置位于 `MCP` 详情页；「Agent 接入」抽屉不出现独立 WebSearch 开关。
