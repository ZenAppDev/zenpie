# 路由组决策模型动态选模（阶段 1 范围与验收规范）

> 状态：阶段 1 方案提案（仅含规范文档，不写实现代码） · 日期：2026-12-08
> 路径与跨仓约定：本仓库启用了 `docstrata` 目录检查（见 [`.docstrata/config.json`](../../.docstrata/config.json)），规范统一放在 `docs/specs/` 下。宿主侧接口扩展留在 `ZenAppDev/zenpie`，`router-core 0.4.0` 的实现 PR 将提在 `ZenAppDev/zenpie-plugins` 并直接引用本文档路径 `docs/specs/decision-routing-scope.md`。

## 1. 背景与做完后的效果

现在 ZenPie 的默认路由插件 `router-core`（0.3.0）只能按固定顺序、轮询或随机来分发请求。用户在同一个编程 Agent（比如 Claude Code 或 Codex）里，有时只是问一句简单的命令参数，有时却要让模型做跨文件重构：全程绑死重型模型又慢又费额度，绑死轻量模型遇到复杂任务又不够用。

但如果每发一轮消息都重新挑一次模型，又会引发另一个更隐蔽的问题：编程 Agent 的系统提示词和历史对话很长，主流模型厂商都依赖提示词缓存（Prompt Caching，对相同对话前缀免去重复计算并大幅降价提速）来压低延迟和费用；一旦同一段对话中途换了供应商或模型，上游缓存就会立刻失效。

因此这次方案把「动态选模」和「会话亲和」绑在一起做：在 `router-core` 升到 0.4.0 时，允许用户给某个路由组配一个轻量决策后端——可以是 `Jev`（TypeSafe 的小体积判定模型，只针对问题返回选项和概率，不生成对话文本），也可以是任意兼容 OpenAI 聊天接口的小模型。

做完之后，用户能看到和使用的是：

- 在某个新会话的第一轮提问时，网关把脱敏并截断后的提问摘要发给决策后端，从路由组现有的候选里挑出最合适的一个；一旦选定，这整段会话后续的追问和工具调用都默认固定在这个目标上，既不用每轮重复调决策接口，也能稳稳吃满上游的提示词缓存。
- 只有在目标报错不可用、新请求带了目标不支持的图片能力、对话上下文被压缩改写、或用户主动换了模型名时，才会打破亲和重新选择；而且一旦因故障切到了新目标，就算旧目标后来恢复了也不会自动切回去，避免二次打碎缓存。
- 决策调用的超时不是死等一个固定值，而是根据最近调用耗时的 `p50/p90`（一半请求和九成请求完成所需的毫秒数）在 200ms 到 800ms 之间自动收放；一旦决策接口整体变慢或连续报错，自动暂停调用 30 秒，直接走路由组原有的故障切换（failover）顺序，绝不卡住正常对话。
- 没开决策的普通路由组完全不走这套逻辑，零额外开销；管理面能查到每次请求的选模依据、生效超时、亲和状态，以及全局的 `p50/p90` 和亲和命中率，且默认不记录任何用户提问原文。

### 1.1 整体拓扑与跨仓边界

```mermaid
flowchart LR
  subgraph ext_agent ["本地编程 Agent（现有）"]
    ag["opencode / claude / codex / pi / dsh / zed"]
  end

  subgraph repo_zenpie ["zenpie 仓库（宿主侧）"]
    gw["zenpied 推理网关（现有 · 本期扩展会话提取与按需摘要）"]
    mem["宿主内存亲和表与延迟窗口（DirStorage mem.* 键 · 本期新增）"]
    obs["RequestTrace.decision 与 GET /api/v1/router/status（本期新增）"]
  end

  subgraph repo_plugins ["zenpie-plugins 仓库（插件侧）"]
    rc["router-core 0.4.0 Wasm 插件（本期扩展亲和、动态超时与决策选路）"]
    pv["provider-std 等供应商插件（现有）"]
  end

  subgraph ext_net ["外部 HTTPS 服务"]
    dec["决策后端：Jev 原生协议或 OpenAI 兼容接口（本期新增接入）"]
    up["各家推理模型上游 Provider（现有 · 保持提示词缓存命中）"]
  end

  ag -->|"聊天或工具续轮请求"| gw
  gw -->|"1. select-candidates 选路"| rc
  rc <-->|"读写 1 万条亲和表与 50 次耗时窗口"| mem
  rc -.->|"仅首轮或重选时 HTTPS 调用"| dec
  gw -->|"2. 按选定候选转发推理"| pv
  pv -->|"同会话固定目标"| up
  gw -->|"3. on-outcome 回报结果或故障改绑"| rc
  gw -->|"写入追踪与状态查询"| obs

  classDef existing fill:#f3f4f6,stroke:#6b7280,color:#111827,stroke-width:1px;
  classDef changed fill:#dbeafe,stroke:#2563eb,color:#1e3a8a,stroke-width:2px;
  classDef added fill:#dcfce7,stroke:#16a34a,color:#14532d,stroke-width:2px;

  class ag,pv,up existing;
  class gw,rc changed;
  class mem,obs,dec added;
```

> 图示说明：方框分组标出 `zenpie` 宿主仓与 `zenpie-plugins` 插件仓的边界；灰色为现有模块，蓝色为在现有模块上的扩展，绿色为本期新增能力。
> 平时对话只走「网关 → 路由插件查内存亲和表 → 固定模型上游」，只有新会话第一轮或旧目标出故障时才通过 HTTPS 调一次决策后端。

### 1.2 单次请求选路与亲和流程图

```mermaid
flowchart TD
  in_req(["收到请求并提取会话标识"]) --> is_dec{"该路由组开启了决策？"}
  is_dec -->|"否"| static_ord["直接按路由组原有候选顺序返回"]
  is_dec -->|"是"| compat["过滤协议或图片不兼容的候选"]

  compat --> one_left{"过滤后只剩 1 个候选？"}
  one_left -->|"是"| only_one["直接选用该唯一候选并记入亲和"]
  one_left -->|"否"| aff_check{"会话亲和命中？"}

  aff_check ==>|"命中（最短路径）"| aff_hit["直接沿用亲和目标：0 决策外呼 · 0 摘要构造 · 顺延 60 分钟"]

  aff_check -->|"未命中、带图不兼容或上下文已压缩"| brk_open{"决策熔断器处于 30 秒冷却？"}
  brk_open -->|"是（熔断打开）"| fb_default["回落路由组原有候选顺序（默认首位健康候选记入亲和）"]
  brk_open -->|"否（或冷却到期探测）"| two_step["两步按需构造：插件返回 need_prompt_digest，宿主提取脱敏摘要重入"]

  two_step --> call_dec["调用 HTTPS 决策后端（按近期 p90×1.5 动态设 200..800ms 超时）"]
  call_dec --> dec_out{"决策结果判定"}
  dec_out -->|"命中合法候选且置信度达标"| pick_dec["将选中候选排首位并建立 60 分钟亲和"]
  dec_out -->|"超时或 5xx 断连（计入窗口，满阈值开 30s 熔断）"| fb_default
  dec_out -->|"401/429 交密钥池；未授权域名 / 低置信度 / 非法输出（不刷熔断）"| fb_default

  aff_hit ==> send_up["调用当前首位候选上游推理"]
  static_ord --> send_up
  only_one --> send_up
  pick_dec --> send_up
  fb_default --> send_up

  send_up ==> up_err{"上游返回 401 / 429 / 5xx / 连接失败或超时？"}
  up_err ==>|"否（2xx 正常返回）"| done_ok(["返回响应并写入 RequestTrace"])
  up_err -->|"是（目标故障）"| rebind["走现有故障切换顺延下一候选；接管成功后亲和改绑新目标且旧目标恢复也不切回"]
  rebind --> done_ok

  classDef fast fill:#dcfce7,stroke:#16a34a,color:#14532d,stroke-width:3px;
  classDef warn fill:#fef3c7,stroke:#d97706,color:#78350f,stroke-width:1.5px;
  classDef base fill:#f9fafb,stroke:#6b7280,color:#111827,stroke-width:1px;

  class aff_hit,done_ok fast;
  class fb_default,rebind warn;
  class in_req,is_dec,static_ord,compat,one_left,only_one,aff_check,brk_open,two_step,call_dec,dec_out,pick_dec,send_up,up_err base;
```

> 图示说明：加粗箭头与绿框是日常对话绝大多数轮次走的「会话亲和命中」最短路径——不提取提问摘要、不发外部决策请求，直接复用第一轮选好的模型。
> 只有新会话首轮或亲和被打破时才走右侧决策分支；无论决策超时、报错、拿不准还是熔断打开，最终都退回路由组原有的主备候选顺序，不会卡住正常对话。

---

## 2. 已确认的决定与首期范围

### 2.1 已确认的 8 项决定

1. 不做规则引擎语法，配置里不引入条件、动作、子路由或跨组跳转，只保留协议与图片不兼容过滤、以及过滤后可用候选只剩 1 个时直接选用不调决策的纯代码判断。
2. 不用固定超时，改为按每个决策后端近期耗时的 `p50/p90` 动态调整超时，并与连续失败合并为同一套 30 秒冷却探测熔断机制。
3. 会话亲和性作为首期核心能力默认开启，以保护上游提示词缓存命中率为第一优先级，首轮决策一次后同会话锁定目标且故障切换后不自动回切。
4. 外发保护采用路由组显式开启决策加域名授权：用户在路线抽屉里打开决策并保存后，网关把决策后端的主机名写入 `router-core` 的授权主机（§3.6）。首期不做按调用方 API Key 安全域自动拦截，并在文档中写明摘要外发风险边界。
5. 提案规范与宿主侧接口留在 `ZenAppDev/zenpie`，`router-core 0.4.0` 的实现 PR 提在 `ZenAppDev/zenpie-plugins` 并引用本文档路径。
6. 会话亲和默认滑动有效期定为 60 分钟（每次命中顺延，可按路由组覆盖），对话过程中一旦遇到 `401`、`429`、`5xx`（含 `503`）或连接失败与超时即刻走故障切换，接管成功后亲和改绑到新目标且旧目标恢复也不切回。
7. 多密钥池在轮询与随机模式下的 Key 级亲和首期作为已知限制留白、不改动宿主 `KeyPool`，建议开启决策的供应商使用默认的 `failover` 主备策略。
8. 亲和表与延迟窗口放在宿主内存（`DirStorage` 的 `mem.*` 键），切片 1 同步在 `docs/architecture/03-plugin-abi.md` 补记易失前缀约定并按 L3 评审，理由是多实例共享、实例回收不丢、不写磁盘，且这是通用宿主能力，不让宿主懂路由语义。

### 2.2 首期核心范围

1. `router-core 0.4.0` 支持按路由组开启决策，每组只配一个 HTTPS 决策后端（Jev 原生协议或 OpenAI 兼容聊天接口二选一），从该组候选列表里挑出本轮首选目标。
2. 宿主 `zenpied` 按需向 `route-ctx`（网关传给路由插件的请求上下文 JSON）提供会话标识、前缀指纹、基础特征以及仅在真正需要决策时才构造的脱敏摘要 `prompt_digest`。
3. 在 `router-core` 内实现会话亲和表（LRU，即容量满时自动淘汰最久未使用的记录，上限 10,000 条），数据存在宿主内存的 `mem.*` 键里，支持滑动续期、四类打破条件与故障不回切。
4. 在 `router-core` 内实现基于最近 50 次决策耗时的 `p50/p90` 动态超时（200ms–800ms）与延迟/故障统一熔断（冷却 30 秒后单请求探测恢复）。
5. 在 `RequestTrace`（管理面可查的单次请求追踪记录）和新增的管理面路由状态查询中暴露决策结果、实际超时、亲和状态、当前 `p50/p90`、熔断状态与亲和命中率；沿用现有 `tests/e2e` 框架完成全部端到端验收。
6. 桌面端路线抽屉提供动态决策、会话亲和和候选决策属性的原生表单，保存时自动授权决策后端的主机名（§3.6）。

### 2.3 暂不做及再做的触发条件

1. 条件规则引擎（按词数、时段、Agent 等配置分支规则或临时摘除候选）：纯算法覆盖不了的语义判断统一走决策接口，哪些流量进决策靠模型名绑定控制，等确实出现无法靠拆组解决的固定分流需求时再议。
2. 抽取 `zenpie-plugins-kit::router` 公共库：目前官方只维护 `router-core` 一个路由插件，直接内聚实现最简单，等需要维护第二个独占路由插件时再抽离。
3. 多决策后端回退链与 Vercel 评估网关私有协议头：单决策后端不可用时退回路由组自身候选顺序已能兜底，等单后端不够用或必须直连特定私有头网关时再加。
4. 动态改写思考强度（`auto_effort`）：首期只选模型不改请求体推理参数，等选模和亲和跑稳后有明确需求再加。
5. 推理面 `X-Zenpie-Route-*` 响应头：管理面接口已能查到完整明细，等外部 SDK 明确需要从聊天响应头读取命中信息时再加。
6. 决策模型自身的 Token 用量记账：首期只记耗时与状态，等统一成本账本插件落地需要核算判定成本时再补。
7. 本机或内网明文 `http://` 决策接口：首期只支持 HTTPS，不改动宿主现有的出站网络安全策略（`HttpPolicy`），等确有无证书直连本地小模型的需求时再单独做安全评审。
8. 按调用方 API Key 安全域自动拦截外发决策：首期由用户在路由组显式开启并授权域名把关，等多安全域混用同一决策路由组成为真实痛点时再加联动拦截。
9. 按下游推理模型本身的响应延迟动态调整候选顺序：现有候选连续 3 次失败降级机制已能隔离故障上游，等确实出现“上游不报错但长期极慢”需要自动重排时再评估。
10. 本地试算页签（输入一段提问，预览会选中哪个候选）：`RequestTrace.decision` 和 `GET /api/v1/router/status` 已能查到真实请求的选择结果，等需要在不发请求的情况下预览时再做。原定的「不单做定制界面」已由 [ADR-0016](../adr/0016-Edit-decision-routing-in-the-native-route-drawer.md) 推翻，配置界面见 §3.6。
11. 修改 `docs/architecture/06-e2e-testing.md` 及独立微基准、Wasm 内存页断言：性能与行为直接用 E2E 测试耗时和外呼次数断言把关，不触碰架构基线文档。

> 外发边界风险说明：首期不做按调用方 Key 安全域的自动拦截；当用户在某个路由组上显式开启并授权了公网决策后端后，使用「仅限内网」API Key 访问该路由组时，脱敏截断后的首轮提问摘要仍会发往该公网决策后端，而完整的模型推理请求本身仍受网关原有的安全域规则保护。

---

## 3. 设计与实现细节

### 3.1 会话亲和性设计（保护上游提示词缓存）

#### （1）6 家 Agent 适配器的会话字段核对与会话标识提取

已核对 `ZenAppDev/zenpie-plugins@b1a3024` 中全部 6 家官方 `agent-*` 插件源码（均为配置落盘适配器，不改写运行期请求）及对应客户端在线上请求中的实际字段表现：

| Agent 适配器 | 接入协议与配置落点 | 客户端实际发送的会话相关字段 | 核实状态与出处 |
| --- | --- | --- | --- |
| `claude`（`agent-claude`） | Anthropic `/v1/messages`（写 `env.ANTHROPIC_BASE_URL`） | 请求体 `metadata.user_id`（含 `session_<uuid>` 或内嵌会话标识），部分版本附带请求头 `x-claude-code-session-id` | 已核实（`agents/claude/src/lib.rs:19-28` 及 Claude Code 公开网关协议说明） |
| `codex`（`agent-codex`） | OpenAI `/v1`（写 `wire_api = "chat"`，走 `/v1/chat/completions`） | Responses 协议下携带请求体 `prompt_cache_key` 与请求头 `session_id`；当前适配器配置的 `chat` 模式下是否每轮均带这两个字段未在本机抓包确认 | 部分未核实（`agents/codex/src/lib.rs:10-20`；缺失时走前缀哈希兜底） |
| `pi`（`agent-pi`） | OpenAI `/v1`（写 `~/.pi/agent/models.json`） | 支持请求体 `prompt_cache_key` 与请求头 `session_id` / `x-session-id` / `x-session-affinity`，但对自定义 OpenAI 兼容地址默认关闭会话头发送（`sendSessionAffinityHeaders = false`） | 已核实（`agents/pi/src/lib.rs:12-24` 及本机已装 `@earendil-works/pi-ai 1.7.0` 文档） |
| `zed`（`agent-zed`） | OpenAI `/v1`（写 `openai_compatible.ZenPie`） | 默认在聊天请求体附带 `prompt_cache_key`（除非配置显式设为 `false`）；是否发送独立会话请求头未在本机安装实测 | 请求体已核实、请求头未核实（`agents/zed/src/lib.rs:10-27` 及 Zed 公开配置文档） |
| `opencode`（`agent-opencode`） | OpenAI `/v1`（写 `@ai-sdk/openai-compatible`） | 公开资料显示新版会注入 `prompt_cache_key`，自有服务使用 `x-opencode-session` 头；经通用 `openai-compatible` 包发往自定义网关时的默认行为未在本机实测 | 未核实（`agents/opencode/src/lib.rs:9-31`；缺失时走前缀哈希兜底） |
| `dsh`（`agent-dsh`） | OpenAI `/v1`（写 `dsh/config.toml`） | 本机未安装 `dsh`，且未查到公开请求头或请求体会话字段说明 | 未核实（`agents/dsh/src/lib.rs:9-15`；走前缀哈希兜底） |

据此，宿主 `inference.rs` 按以下优先级提取会话标识 `session_id`，并在向本机 `provider` 或对等节点转发时保留原请求体字段、将上述会话请求头加入 `FORWARD_HEADERS` 透传给上游以配合上游自身缓存命中：

1. 请求体显式字段：依次检查 `prompt_cache_key` → `metadata.session_id` → `metadata.user_id`（若其中含有 `session_` 片段或 JSON `session_id` 则提取该会话段；纯静态用户 ID 不单独当作会话 ID，避免把不同对话揉成同一个会话）。
2. 请求头显式字段（大小写不敏感）：依次检查 `session_id`、`session-id`、`x-session-id`、`x-claude-code-session-id`、`x-opencode-session`、`x-session-affinity`。
3. 稳定前缀指纹兜底：以上均无时，取 `SHA-256(system 提示词首段 + "\0" + 第一条用户消息文本)` 的前 16 位十六进制，记为 `pfx_<hex>`。同时无论是否拿到显式会话 ID，宿主都计算一个轻量 `first_user_hash`（第一条用户消息文本哈希）一并传给插件，用来可靠识别同一会话 ID 下历史前缀是否已被压缩改写。

最终亲和表的查找键为 `(caller_key_id, 请求的路由组模型名, session_id)`，不同调用方 Key、不同路由组模型名、不同会话之间完全隔离。

#### （2）滑动有效期与各家上游提示词缓存时间对照

| 上游厂商 | 提示词缓存存活时间（官方规则） | 出处与核实状态 |
| --- | --- | --- |
| Anthropic（Claude） | 默认临时缓存 `5 分钟`（每次命中免费顺延）；显式长效缓存（`ttl: "1h"`）为 `60 分钟` | 已核实（Anthropic 官方 Prompt Caching 文档） |
| OpenAI | 常规自动前缀缓存闲置保留 `5–10 分钟`（低峰期最长 `60 分钟`）；新版可配置保留策略默认 `30 分钟`（最高可达 12–24 小时） | 已核实（OpenAI 官方 Prompt Caching 文档） |
| Google Gemini | 显式上下文缓存（`CachedContent`）默认存活 `60 分钟`；隐式缓存按服务端负载动态回收（上限 24 小时） | 已核实（Google AI Gemini Context Caching 官方文档） |
| DeepSeek | 分布式磁盘上下文缓存默认自动开启，按集群负载淘汰（常见可维持数小时），但官方未承诺固定的最短分钟数 | 最短保活分钟数未核实（DeepSeek 官方 Context Caching 文档未写固定数值） |

已定策略：亲和记录采用滑动过期，每次命中自动顺延有效期，默认值定为 `3600 秒（60 分钟）`，支持在路由组配置 `affinity_ttl_secs` 覆盖。这样用户在看代码、跑本地编译停顿十来分钟后回来继续追问时，不会因为亲和过早失效而重调决策换模，从而保住 OpenAI 30–60 分钟、Anthropic 与 Gemini 60 分钟和 DeepSeek 原本还热着的上游缓存。

#### （3）打破亲和的 4 种条件、「哪些错误打破亲和」对照表与不回切规则

会话首轮选定某个候选后，后续轮次只要命中有效亲和记录，一律直接把该亲和候选放在首位返回，不再调用决策后端。只有发生以下 4 种情况之一时才允许打破旧亲和：

1. 亲和目标报错或不可用（`target_unhealthy`）：出站前该候选已在路由插件内累积连续失败 `>= 3` 次（或已从配置删除），或者本轮请求发往该候选时出现下表所列的运行期错误，不再死守旧目标。
2. 能力不兼容（`capability_mismatch`）：本轮请求新增了当前亲和目标不支持的能力——主要是本轮带了图片（`has_images == true`）而亲和候选显式标记了 `"supports_images": false`，或入站协议与该候选协议不匹配。此时在兼容候选中重新决策（若只剩 1 个兼容候选则直接选它）并写入新亲和目标。
3. 上下文被压缩（`context_compacted`）：宿主检测到本轮为压缩请求（`is_compact == true`，例如系统提示词命中各主流 Agent 的会话摘要压缩模板），或同一显式 `session_id` 下的 `first_user_hash` 发生了变化（说明首条历史消息已被替换成压缩摘要，上游前缀缓存事实上已经失效）。此时重新提取摘要调一次决策接口，并将亲和更新为新选出的目标。
4. 用户显式换了模型名：因亲和键包含请求的模型名，切换模型名会自然进入新键，互不干扰。

运行期哪些上游错误会打破亲和及具体处理方式如下表：

| 上游错误类型 | 触发条件 | 本次请求的处理 | 对会话亲和的处理 |
| --- | --- | --- | --- |
| `401`（含 `403` 鉴权失败） | 供应商返回凭证无效、过期或无权限（单池多 Key 先由宿主切池内备用 Key，整候选仍返回 `401`/`403`） | 本次请求先走现有故障切换（failover）顺延尝试同组下一候选 | 接管成功后通过 `on-outcome` 将亲和原地改绑到新目标；后续即使旧目标凭证修复恢复也不切回 |
| `429`（限流 / 额度耗尽） | 供应商返回 `HTTP 429` 或插件上报 `quota-exhausted` | 本次请求先走现有故障切换顺延尝试同组下一候选 | 接管成功后亲和改绑到新目标；后续即使旧目标限流窗口结束恢复也不切回 |
| `5xx`（含 `503` 服务不可用） | 供应商返回 `500` / `502` / `503` / `504` 等服务端错误 | 本次请求先走现有故障切换顺延尝试同组下一候选 | 接管成功后亲和改绑到新目标；旧目标恢复后也不切回 |
| 连接失败与超时 | 建连失败、DNS/TLS 异常、连接或响应超时（插件上报 `timeout` / `device-unavailable` / `refused`） | 本次请求先走现有故障切换顺延尝试同组下一候选（若流式响应已向客户端吐出半截字节无法中途重试，则按既有规则结束本轮流） | 接管成功后亲和改绑到新目标（若同组所有候选全部失败或流式中途断开未能无缝接管，则清除旧亲和记录供下一轮重选），旧目标恢复也不切回 |
| 常规客户端 `4xx`（如 `400` / `422`，不打破亲和） | 请求参数本身不合法（非 `401`/`403`/`429`） | 按网关既有逻辑原样返回客户端，不触发故障切换 | 属于请求载荷问题而非目标故障，保持当前亲和目标不变 |

不回切硬规则：一旦因目标故障或能力不兼容改绑到了新候选，亲和表直接覆盖写成新候选；即使原先的旧候选稍后恢复健康，该会话后续请求也继续留在新候选上，直到新候选自己触发上述打破条件为止，绝不来回横跳二次打碎缓存。

#### （4）Key 级亲和现状核查（已知限制说明）

已核查宿主 `KeyPool` 实现（`crates/zenpie-core/src/pool.rs:194-260`）与冻结的 `wit/zenpie-plugin.wit:71`（`keypool-acquire(pool-id: string)`）：
- 当供应商的 `KeyPool` 使用默认的 `failover`（按优先级主备）策略时，`pick_failover` 每次都确定性返回优先级最高的那把健康 Key——此时同一会话天然固定使用同一把 Key，直到该 Key 限流冷却或失效。
- 当 `KeyPool` 被用户改成 `round_robin`（轮询）或 `random`（随机）策略时，`KeyPool::acquire` 每次调用都会推进全局原子游标换 Key，当前不支持按会话固定选同一把 Key。
- 首期确定作为已知限制留白、不改动宿主 `KeyPool`（若未来确有需求，最小改动是在 `CallContext` 附带会话哈希由 `HostKeyPools::acquire` 做一致性哈希取模，约 30 行宿主代码）。建议：开启决策的供应商使用默认的 `failover` 主备密钥池策略。

#### （5）内存存储方案（已定案）

已核查 `crates/zenpie-host/src/wasm/mod.rs:11-13, 86-87`：宿主对每个 Wasm 插件维护最多 `8` 个并发 `wasmi::Instance`，且实例闲置 `300 秒`（5 分钟）就会回收释放线性内存。如果把亲和表放在单个 Wasm 实例的全局变量里，并发请求之间状态看不见，且闲置 5 分钟就会把 60 分钟有效期的亲和表清空。

已对照 `ZenAppDev/zenpie-plugins` main 核查 `router-core` 现状：0.3.0 的 `plugin.toml` 已声明 `storage = true`，`src/lib.rs` 在每次 `select-candidates` 与 `on-outcome` 时都会读写磁盘上的 `state.json`（轮询游标与连续失败计数）。所以使用 `mem.*` 键不新增任何权限；但如果照此把 1 万条亲和记录也每轮落盘，会产生不必要的磁盘读写。

在宿主 `DirStorage`（`crates/zenpie-host/src/wasm/services.rs:322-359`）中约定以 `mem.` 开头的存储键（符合现有 `validate_storage_key` 的 `[A-Za-z0-9._-]` 校验规则）直接读写宿主进程内存中的 `Mutex<BTreeMap<(String, String), Vec<u8>>>`，不落磁盘。`router-core` 将最多 `10,000` 条亲和记录按哈希分到 64 个内存分片键（`mem.aff.00` .. `mem.aff.63`，每片上限 160 条，单次读写仅数 KB，淘汰最旧记录），既跨并发 Wasm 实例实时共享、不受 5 分钟实例回收影响，又在网关进程重启或插件重载时自动清空。

> 与 `docs/architecture/03-plugin-abi.md` 的关系：`route-ctx.now_ms` 等新增 JSON 字段属于 `03-plugin-abi.md` §3.1 `json-bytes` 载荷在 `1.x` 下的可选字段扩展（§8.1），不需要改该文档。`mem.*` 易失键则与它现有的描述不一致：`03-plugin-abi.md`（§6.1 第 596 行、§6.3 第 686 行）与 `11-persistence-and-caching.md`（§2 第 56 行）把 `storage` 写成落在 `<plugins-dir>/<id>/data/` 下的持久化隔离目录。因此切片 1 会在 `03-plugin-abi.md` 补一小段 `mem.` 前缀约定（只在宿主进程内存、不落盘、重启或插件重载即清空、仍受 `storage = true` 与键名约束守门），并按 L3（需维护者显式 `+1`）评审。未采用：由宿主路由槽位内部托管会话内存，因为宿主要多懂路由会话语义。本提案 PR（#36）不修改 `docs/architecture/`。

---

### 3.2 按 `p50/p90` 动态超时与统一熔断设计

每个开启了决策的路由组在内存键 `mem.lat.<group>` 中维护一个固定容量的滑动窗口，记录该组决策后端最近 **`N = 50`** 次实际调用的 `(latency_ms, failed_or_timed_out)`，同时记录熔断状态：

1. **动态超时计算**：
   - 冷启动期：当窗口内样本数 `< 10` 时（样本太少算出的分位数不稳定），使用路由组配置的上限 `timeout_ms`（默认 `800ms`）。
   - 生效期：样本数 `>= 10` 后，按窗口内耗时（超时请求按其触发的超时阈值计入）计算 `p50` 与 `p90`，本次决策实际超时为：
     `effective_timeout_ms = clamp(round(p90 * 1.5), 200, timeout_ms)`
   - 取值理由：下限 `200ms` 给公网 TLS/HTTP 偶发小抖动留出安全余量，避免正常 `80ms` 的接口因一次轻微抖动在 `120ms` 被误杀；`p90 × 1.5` 能在接口平时很快（如 `p90 = 110ms`）时把超时从 `800ms` 自动收紧到 `200ms`，遇到长尾卡死提前 600ms 止损回落；上限 `timeout_ms`（默认 `800ms`，用户可在 `200..3000ms` 调整）封住最坏等待时间。
2. **延迟与故障统一熔断（只维护一套熔断状态机）**：
   - 满足以下任一条件，该组决策后端立即进入冷却期（默认 `cooldown_secs = 30` 秒）：
     - 连续 `3` 次调用超时或网络/HTTP 5xx 失败（对突发断网最快止损，不必等凑够窗口比例）；
     - 窗口样本 `>= 10` 且 `p50 > timeout_ms / 2`（默认 `> 400ms`，说明过半请求都很慢，继续等待决策已得不偿失）；
     - 窗口样本 `>= 10` 且窗口内超时/失败占比 `> 30%`（说明接口处于大面积抖动状态）。
   - 冷却期内行为：不发任何决策网络请求，0ms 跳过决策并按路由组原有候选顺序返回（`fallback_reason = "breaker_open"`）。
   - 冷却后单次探测与恢复：`30 秒` 到期后，放行第 1 个需要决策的请求作为探测（探测请求使用配置上限 `timeout_ms`，防止刚恢复的连接被旧的 200ms 收紧值误判）：
     - 若探测成功且耗时 `<= timeout_ms / 2`：熔断器关闭，清零连续失败计数，并**清空旧滑动窗口、仅填入本次成功样本重新累计**（关键取舍：若不清空旧窗口，原先占比超 30% 的历史失败样本会让紧接着的下一个请求立刻再次触发熔断，导致永远恢复不了）；
     - 若探测超时、报错或耗时仍 `> timeout_ms / 2`：重新进入下一个 `30 秒` 冷却期。

---

### 3.3 按需构造 `prompt_digest` 与宿主 `route-ctx` 契约

为了满足「只在首轮和重新决策时才构造和发送 `prompt_digest`，亲和命中与普通请求绝不每轮白做文本提取和脱敏」，宿主与 `router-core` 采用两步轻量交互（不改 `.wit`）：

1. 第一步（所有请求必走，不构造摘要）：宿主只填入常数开销的会话与头部信息调用 `select-candidates`：

| 字段名 | 类型 | 说明 |
| --- | --- | --- |
| `op` | `"route"` \| `"list-models"` \| `"status"` | `"route"` 为选路；`"status"` 供管理面查询当前 `p50/p90`、熔断状态与亲和命中率 |
| `model` / `protocol` / `agent` / `stream` | 现有字段 | 保持不变 |
| `now_ms` | `u64` | 宿主当前毫秒时间戳（供 Wasm 插件计算滑动过期与 30 秒冷却，测试中可注入可控时间） |
| `session_key` | `String` | 已按 `(caller_key_id, model, session_id)` 组合好的稳定会话键 |
| `first_user_hash` | `String` | 第一条用户消息文本短哈希，供识别同一 `session_id` 下历史前缀是否被压缩替换 |
| `has_images` | `bool` | 消息中是否包含图片块 |
| `is_compact` | `bool` | 是否命中会话压缩提示特征 |
| `prompt_digest` | `Option<PromptDigest>` | 第一步固定为 `null`（不构造、不脱敏、不序列化） |

> 字段裁剪说明：早先讨论过的 `has_tools`、`estimated_tokens`、`requested_effort`、`caller_zones` 均不进契约——工具续轮已由 `session_key` 亲和直接覆盖，输入体量仅在需要决策时由 `prompt_digest.input_chars` 提供，思考强度改写与按 Key 安全域拦截首期均不做。

2. 第二步（仅首轮新建亲和或亲和被打破、且决策后端未熔断且可用候选 `>= 2` 时才触发）：
   - 若请求属于普通静态组、可用候选 `<= 1`、命中会话亲和、或决策后端正处于 30 秒冷却期，`router-core` 在第一步直接返回最终候选列表，宿主全程不构造 `prompt_digest`。
   - 只有确定本次必须发起外部决策请求时，`router-core` 返回 `{"need_prompt_digest": true}`（一次本地 Wasm 空返回仅约 `1 微秒`）；宿主收到后才扫描消息提取一次 `prompt_digest`（`{ "first_user": Option<String>, "last_user": String, "input_chars": u32, "truncated": bool }`，剥离图片和工具大段输出，按 UTF-8 字符边界截断在 `1500` 字符内，并经 `HostKeyPools::redact` 与 `sk-` / `Bearer ` / `zpk_` / `enc:v1:` 规则打码为 `••••`），填入 `route-ctx` 再次调用 `select-candidates` 完成外部决策。

---

### 3.4 配置 JSON 示例与两种决策协议样例

#### （1）`gateway.json` 配置示例

没有 `decision` 字段的路由组与 0.3.0 完全一致；开启决策的组只配一个后端，候选可附带 `id`、`description` 和可选的 `"supports_images": false`（默认视为 `true`）：

```json
{
  "granted_hosts": {
    "router-core": ["api.typesafe.ai"]
  },
  "keypools": {
    "router-core": {
      "jev-main": {
        "strategy": "failover",
        "keys": [
          { "id": 1, "label": "TypeSafe Key", "secret": "enc:v1:...", "weight": 1, "priority": 0 }
        ]
      }
    }
  },
  "plugin_settings": {
    "router-core": {
      "default": {
        "routes": [
          {
            "name": "smart-coding",
            "strategy": "failover",
            "decision": {
              "enabled": true,
              "kind": "systemone",
              "base_url": "https://api.typesafe.ai/v1",
              "model": "jev-latest",
              "pool": "jev-main",
              "timeout_ms": 800,
              "min_confidence": 0.6,
              "affinity_ttl_secs": 3600,
              "instructions": "拿不准或普通日常编码一律选 __none__，走默认顺序。"
            },
            "candidates": [
              {
                "id": "sonnet-default",
                "description": "常规功能开发、单文件修改与日常调试",
                "plugin": "provider-std",
                "provider": "anthropic",
                "model": "claude-sonnet-4-5",
                "protocol": "anthropic"
              },
              {
                "id": "opus-deep",
                "description": "跨模块架构设计、大规模重构或疑难并发排障",
                "plugin": "provider-std",
                "provider": "anthropic",
                "model": "claude-opus-4-6",
                "protocol": "anthropic"
              },
              {
                "id": "text-fast",
                "description": "纯文本简单命令查询、语法解释或单行小改",
                "supports_images": false,
                "plugin": "provider-std",
                "provider": "anthropic",
                "model": "claude-haiku-4-5",
                "protocol": "anthropic"
              }
            ]
          }
        ],
        "aliases": {},
        "default_route": "smart-coding"
      }
    }
  }
}
```

#### （2）Jev 原生协议（`kind = "systemone"`）请求与响应

请求 `POST {base_url}/systemone`（请求超时设为本次动态算出的 `effective_timeout_ms`）：

```json
{
  "model": "jev-latest",
  "state": {
    "protocol": "anthropic",
    "agent": "claude",
    "has_images": false,
    "input_chars": 3200,
    "first_user": "帮我梳理网关的插件加载流程",
    "last_user": "现在请设计跨模块热重载排空时的并发竞争处理方案"
  },
  "questions": {
    "candidate": {
      "type": "choice",
      "instructions": "根据 state 挑选最合适的一个候选 id；若都不明确匹配则选 __none__。\n拿不准或普通日常编码一律选 __none__，走默认顺序。",
      "criteria": {
        "sonnet-default": "常规功能开发、单文件修改与日常调试",
        "opus-deep": "跨模块架构设计、大规模重构或疑难并发排障",
        "text-fast": "纯文本简单命令查询、语法解释或单行小改",
        "__none__": "以上都不明确匹配，使用路由组默认顺序"
      }
    }
  }
}
```

响应解析：读取 `answers.candidate.choice`，置信度优先取 `answers.candidate.probabilities[choice]`（缺失时取 `confidence`）：

```json
{
  "model": "jev-1.13.0",
  "answers": {
    "candidate": {
      "type": "choice",
      "choice": "opus-deep",
      "probabilities": { "opus-deep": 0.89, "sonnet-default": 0.08, "text-fast": 0.01, "__none__": 0.02 },
      "confidence": 0.89
    }
  }
}
```

#### （3）OpenAI 兼容接口（`kind = "openai_chat"`）请求与响应

请求 `POST {base_url}/chat/completions`（同样使用本次动态 `effective_timeout_ms`）：

```json
{
  "model": "gpt-4.1-nano",
  "stream": false,
  "temperature": 0,
  "max_tokens": 64,
  "response_format": { "type": "json_object" },
  "messages": [
    {
      "role": "system",
      "content": "你是路由选择器。只能从 [\"sonnet-default\",\"opus-deep\",\"text-fast\",\"__none__\"] 中选一个写入 candidate，并给出 0 到 1 的 confidence，仅输出 JSON。\n候选说明：sonnet-default=常规功能开发、单文件修改与日常调试；opus-deep=跨模块架构设计、大规模重构或疑难并发排障；text-fast=纯文本简单命令查询、语法解释或单行小改。\n补充要求：拿不准或普通日常编码一律选 __none__，走默认顺序。"
    },
    {
      "role": "user",
      "content": "{\"protocol\":\"anthropic\",\"agent\":\"claude\",\"has_images\":false,\"input_chars\":3200,\"first_user\":\"帮我梳理网关的插件加载流程\",\"last_user\":\"现在请设计跨模块热重载排空时的并发竞争处理方案\"}"
    }
  ]
}
```

响应解析（取 `choices[0].message.content` 反序列化 JSON，严格校验 `candidate` 在闭合集合内且 `confidence` 在 `0.0..=1.0` 之间）：

```json
{
  "choices": [
    {
      "message": {
        "role": "assistant",
        "content": "{\"candidate\":\"opus-deep\",\"confidence\":0.85}"
      }
    }
  ]
}
```

---

### 3.5 可观测字段与回落规则表

#### （1）单次请求追踪 `RequestTrace.decision` 与管理面状态接口

`crates/zenpie-api/src/lib.rs` 的 `RequestTrace` 新增可选字段 `decision: Option<RouteDecisionTrace>`（普通静态路由组保持 `None`）：

```rust
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct RouteDecisionTrace {
    /// 本次结果："selected"（新决策命中）| "affinity_hit"（命中会话亲和）| "single_candidate"（过滤后仅 1 个候选免决策）| "fallback"（退回默认顺序）。
    pub status: String,
    /// 亲和状态变化："hit"（命中续期）| "created"（首轮建立）| "broken"（打破重选）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub affinity: Option<String>,
    /// 亲和被打破的原因："target_unhealthy" | "capability_mismatch" | "context_compacted"。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub affinity_break_reason: Option<String>,
    /// 选中的候选 id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chosen_candidate: Option<String>,
    /// 决策置信度（0.0..=1.0，仅实际调用决策成功时有值）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
    /// 本次决策实际使用的动态超时阈值（毫秒，未调用外部决策时为空）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_timeout_ms: Option<u64>,
    /// 决策阶段耗时（毫秒）。
    #[serde(default)]
    pub latency_ms: u64,
    /// 退回默认顺序的原因码（仅 status == "fallback" 时有值）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
}
```

管理面新增只读接口 `GET /api/v1/router/status`（内部调用 `select-candidates({"op": "status", "now_ms": ...})`），返回：
- 每个决策路由组的 `sample_count`、`p50_ms`、`p90_ms`、`effective_timeout_ms`、`breaker_state`（`"closed"` | `"open"` | `"half_open"`）与 `cooldown_remaining_ms`；
- 全局亲和表的 `entries`、`capacity`（10000）、`hits`、`created`、`broken` 与 `hit_rate`（`hits / (hits + created + broken)`）。

#### （2）回落规则汇总表

| 场景 | 触发条件 | 候选返回行为 | 对熔断与亲和的影响 | `fallback_reason` |
| --- | --- | --- | --- | --- |
| 可用候选不足 2 个 | 按协议与图片能力过滤后只剩 1 个候选 | 直接选该候选，不构造摘要、不调决策 | 无故障计入；为该会话建立亲和 | 无（`status = "single_candidate"`） |
| 决策超时 | 超过本次动态 `effective_timeout_ms` | 退回路由组原有候选顺序 | 记入窗口失败样本并累加连续失败（满条件开熔断）；把默认首位健康候选写入会话亲和，避免下轮重复卡顿 | `"timeout"` |
| 决策接口 5xx / 断连 / 未授权域名 | 网络错误、HTTP 5xx 或 `granted_hosts` 未放行 | 上报 `KeyPool`，退回原有候选顺序 | 网络/5xx 记入失败样本与连续失败；域名未授权只记 `"host_not_granted"` 不刷熔断 | `"http_error"` / `"host_not_granted"` |
| 决策密钥不可用 | HTTP 401/403/429 或 `KeyPool` 无可用 Key | 401 标失效、429 冷却；无可用 Key 时退回原顺序 | 由 `KeyPool` 管理冷却 | `"key_unavailable"` |
| 决策处于熔断冷却期 | 连续 3 次失败，或窗口 `p50 > timeout_ms/2`，或超时失败率 `> 30%` 后的 30 秒内 | 0ms 跳过决策，直接按原有候选顺序返回 | 30 秒到期后放行 1 次探测，成功即清空旧窗口恢复 | `"breaker_open"` |
| 低置信度或无明确匹配 | `confidence < min_confidence`（默认 0.6）或返回 `"__none__"` | 按原有候选顺序返回 | 记为正常延迟样本、清零连续失败；将默认首位健康候选建为本会话亲和 | `"low_confidence"` / `"none_matched"` |
| 返回内容非法 | 非 JSON、缺字段、概率越界或未知候选 id | 丢弃结果，按原有候选顺序返回 | 记一条脱敏警告日志，不阻塞请求 | `"invalid_output"` |
| 选出的上游候选自身报错 | 首选上游返回 401/429/5xx/断连 | 宿主自动顺延尝试同组后续候选 | `on-outcome` 累加故障候选失败计数，并将该会话亲和切换到实际成功接管的新候选且不再回切 | 无（记录于 `hops`） |

---

### 3.6 路线抽屉里的决策表单

动态决策、会话亲和和候选的决策属性都在「模型与服务 → 路由与限制」的路线抽屉（`crates/desktop/src/ui/key_sheet.rs` 的 `open_router_route_sheet`）里编辑，不再需要改 `router-core` 的 JSON 设置。为什么不用 JSON 或 `zenpie-decl` 声明，见 [ADR-0016](../adr/0016-Edit-decision-routing-in-the-native-route-drawer.md)。

#### （1）通用规则

- 表单只改写用户改过的键。`decision` 和候选里表单没有列出的键（例如 `affinity_capacity` 和候选级的 `allow_protocol_translation`）以及没改过的值，保存时原样保留。
- 只有 `router-core` 是当前启用的独占路由插件时，决策才生效；内置路由不读 `decision`。其他情况下，「动态决策」分组显示一行提示「启用 Router Core 插件后生效」，字段仍可编辑和保存。
- 「按提问自动选择目标」打开时才校验下面的字段。校验不通过时，在字段下方报错，不发保存请求。关闭开关时保留其余键，再次打开可以直接用。
- 取值范围不超出 `router-core` 解析时的钳制范围（`ZenAppDev/zenpie-plugins` 仓库 `core/router-core/src/config.rs` 的 `DecisionConfig::from_route`）。超出范围时报错，表单不静默改值。

#### （2）路由组字段

「多目标策略」下方新增一个开关。决策和静态路由组都会用到它：

| 配置字段 | 界面名称 | 控件 | 默认值 | 校验 |
| --- | --- | --- | --- | --- |
| `allow_protocol_translation` | 允许转换接口格式 | 开关 | 开 | 无 |

「主用与备用目标」之后新增「动态决策」分组，字段写入路由组的 `decision` 对象：

| 配置字段 | 界面名称 | 控件 | 默认值 | 校验 |
| --- | --- | --- | --- | --- |
| `enabled` | 按提问自动选择目标 | 开关 | 关 | 无 |
| `kind` | 决策服务类型 | 单选：Jev、OpenAI 兼容接口 | `systemone`（Jev） | 只能是 `systemone` 或 `openai_chat` |
| `base_url` | 服务地址 | 单行输入 | 空 | 必填；以 `https://` 开头；不带用户名和密码；主机名是域名或公网 IP |
| `model` | 决策模型 | 单行输入 | 空 | 必填，去掉首尾空白后不为空 |
| `pool` | 服务密钥 | 下拉：`router-core` 已有的密钥分组，末项「添加密钥」 | 空 | 必填；所选分组至少有 1 把密钥 |
| `timeout_ms` | 最长等待（毫秒） | 整数输入 | 800 | 200–3000 |
| `min_confidence` | 最低置信度 | 小数输入 | 0.6 | 0–1 |
| `affinity_ttl_secs` | 会话保持时长（分钟） | 整数输入，保存时乘以 60 | 60 | 1–10080 |
| `cooldown_secs` | 出错后暂停（秒） | 整数输入 | 30 | 1–3600 |
| `instructions` | 补充说明 | 多行输入 | 空 | 选填；为空时删除该键 |

- 「服务地址」下方显示保存后要授权的主机名，例如「保存后允许 Router Core 访问 `api.typesafe.ai`」。
- 「添加密钥」把密钥写入 `router-core` 下的一个密钥分组，分组名默认为 `decision`，可以改。密钥经 `POST /api/v1/keypools/{plugin}/{pool}/keys` 加密保存，不进 `plugin_settings`。
- `affinity_capacity` 不进表单。`router-core` 只读第一个开启决策的路由组上的值作为全局上限，找不到时读顶层的 `affinity_capacity`。按组编辑会让人以为每组各有上限。默认值 10,000 已是上限。

#### （3）候选字段

「按提问自动选择目标」打开时，每个候选卡片多出三个字段。关闭时隐藏，已有值保留：

| 配置字段 | 界面名称 | 控件 | 默认值 | 校验 |
| --- | --- | --- | --- | --- |
| `id` | 候选标识 | 单行输入 | 已有值；没有时取目标模型名，同组重名时依次加 `-2`、`-3` | 必填；同组内唯一；不能是 `__none__` |
| `description` | 适用场景 | 单行输入 | 空 | 选填；为空时删除该键，`router-core` 用插件、供应商和模型名生成说明 |
| `supports_images` | 支持图片 | 勾选框 | 勾选 | 不勾选时写入 `false`；勾选时删除该键 |

`supports_images` 只在开启决策的路由组里生效。静态路由组不按图片过滤候选。

#### （4）保存

1. 桌面端用 `PUT /api/v1/router` 提交整张路由表。宿主的 `RouteCandidateConfig`（`crates/zenpie-core/src/router.rs`）和 `RouterCandidateDto`（`crates/zenpie-api/src/lib.rs`）增加 `supports_images: Option<bool>`，值为 `None` 时不序列化。
2. 网关在同一次配置写入里，取每个 `decision.enabled == true` 的路由组的 `base_url` 主机名，并入 `granted_hosts["router-core"]`。只增不删，与 MCP 服务管理写授权主机的做法相同。`base_url` 解析不出合法主机名时，返回 `400 invalid_input`，不写配置。网关只读 `decision` 的这两个键，其余键仍原样保存。
3. 关闭决策或删除路由组时不撤销授权。需要撤销时，在插件管理里改「额外允许访问的域名」。
4. 表单上线后，插件抽屉里 `router-core` 的「高级 JSON 配置」改为只读，并在抽屉顶部放「在路由与限制中编辑」入口。`PUT /api/v1/plugins/router-core/settings/default` 接口保留，供脚本和旧版桌面端使用。

#### （5）`supports_images` 现状与必须成立的条件

现状：宿主的 `RouteCandidateConfig` 没有 `supports_images` 字段，解析时直接丢掉。`GatewayConfig::sync_router_legacy_mirror` 和模型自动发现同步路由时（`crates/zenpied/src/gateway/provider_models.rs` 的 `router_settings_view`）都用 `RouterConfig` 重写 `plugin_settings["router-core"]["default"]` 的 `routes`。所以在「路由与限制」页保存一次（改路线、别名或默认模型都算），或者自动发现增删一次路由，候选上的 `supports_images: false` 就会消失，`router-core` 随后把这个候选当成支持图片。2026-12-10 在 `38e3775` 上用临时单测确认：加载含 `supports_images: false` 的配置后调用 `sync_router_legacy_mirror`，该键不见了。

实现合入时，下列条件都要由测试覆盖：

1. 「路由与限制」页保存后，`plugin_settings["router-core"]["default"]` 里候选的 `supports_images: false` 仍在；模型自动发现增删路由后也仍在。
2. 保存开启决策的路由组后，`granted_hosts["router-core"]` 含 `base_url` 的主机名，首个需要决策的请求不出现 `fallback_reason = "host_not_granted"`。
3. `decision` 里表单没有列出的键，保存前后不变。
4. 开关打开且必填字段缺失或越界时，桌面端不发 `PUT /api/v1/router`。

---

## 4. 测试用例清单（基于现有 `tests/e2e` 框架）

全部在本地临时目录与进程内假上游（`tests/e2e/src/upstream.rs`）离线自动运行：

1. `E2E-DECISION-001`（未开启决策零额外开销与单候选免决策）：Given 同时配置普通路由组、仅 1 个协议兼容候选的决策组与多候选决策组；When 连续请求前两个组；Then 假决策服务命中数为 `0`、不触发 `prompt_digest` 提取、流式响应正常返回且单次选路耗时 `< 10ms`。
2. `E2E-DECISION-002`（Jev 与 OpenAI 兼容双协议选模成功）：Given 分别配置 `systemone` 与 `openai_chat` 决策组；When 发送新会话首轮请求；Then 假决策服务收到合规请求载荷，主请求发往被选中的候选，`RequestTrace.decision` 记录 `status = "selected"`、`affinity = "created"`。
3. `E2E-DECISION-003`（同会话连续多轮亲和锁定与按需构造摘要）：Given 同一会话连续发送 5 轮消息（含普通追问与 `role = "tool"` 工具回传，且故意让后续轮次的文字命中另一个候选的描述）；When 依次完成 5 轮请求；Then 5 轮全部发往首轮选定的同一个目标，后 4 轮假决策服务新增命中数为 `0`、宿主不构造 `prompt_digest`，`GET /api/v1/router/status` 中 `hits == 4`、`hit_rate == 0.8`。
4. `E2E-DECISION-004`（目标故障自动换绑且旧目标恢复后不回切）：Given 会话首轮锁定候选 A；When 第 2 轮令候选 A 返回 `502`（网关自动顺延到候选 B 返回 `200`），第 3 轮恢复候选 A 为正常 `200` 再发同会话请求；Then 第 2 轮成功落到 B，第 3 轮继续走 B 而不切回 A（候选 A 第 3 轮命中数不增加）。
5. `E2E-DECISION-005`（上下文压缩与带图能力不兼容打破亲和重选）：Given 会话锁定在仅支持纯文本的候选 `text-fast`（`supports_images = false`）；When ① 发送带图片的同会话请求，② 发送 `is_compact` 压缩请求（或替换首条历史消息模拟压缩后对话）；Then 两次均自动打破旧亲和重新选出支持图片的候选或新目标，`affinity_break_reason` 分别为 `"capability_mismatch"` 与 `"context_compacted"`。
6. `E2E-DECISION-006`（多会话隔离与 LRU 满容淘汰）：Given 将测试路由组的亲和表容量上限配为小容量（如 32 条），并发写入 40 个不同会话后再重访最早的 8 个会话与最近的 8 个会话；When 检查路由结果；Then 不同会话互不串台，最近的会话全部命中亲和，最早的 8 个会话被平稳淘汰并重新触发决策，全程无报错。
7. `E2E-DECISION-007`（动态超时收紧、延迟过高熔断与冷却探测恢复）：Given 上限 `timeout_ms = 800`；When ① 先注入 12 次 `80ms` 正常假决策响应建立窗口，再注入 1 次 `450ms` 慢响应；② 随后持续注入 `500ms` 慢响应使窗口 `p50 > 400ms`；③ 推进冷却时间 30 秒后恢复假决策为 `80ms` 发探测请求；Then ① 动态超时已从 `800ms` 收紧至 `200ms`，`RequestTrace.decision.effective_timeout_ms == 200`，该次 `450ms` 请求在 `~200ms` 即超时回落而不等满 `800ms`；② `p50` 超标后熔断开启，后续请求 `0ms` 跳过决策（`fallback_reason == "breaker_open"`，`GET /api/v1/router/status` 显示 `breaker_state == "open"`）；③ 冷却后单次探测成功即关闭熔断并清空旧慢样本恢复正常选模。
8. `E2E-DECISION-008`（低置信度、非法输出、未授权域名回落与零提问原文落盘）：Given 依次注入低置信度 `0.3`、`__none__`、非法 JSON、未授权域名，并在提问中埋入明文密钥 `sk-live-secret1234567890` 与唯一标记词 `PROMPT_RAW_CHECK_9941`；When 完成全部请求；Then 主请求全部退回默认顺序返回 `200` 且不误触发熔断，发往假决策服务的摘要已将密钥打码为 `••••`，遍历 `GET /api/v1/requests`、`GET /api/v1/logs` 与实例目录全部文件均搜不到 `PROMPT_RAW_CHECK_9941`。

---

## 5. PR 切片与分级（共 3 个实现切片）

本阶段（PR #36，L2）只确认规范文档，不写实现代码且不改 `docs/architecture/`；后续按以下 3 个小 PR 落地，其中切片 1 会补 `03-plugin-abi.md` 一小段并按 L3 评审：

| 切片 | 目标仓库 | 级别 | 改动内容 | 证明行为正确的自动化测试门禁 | 人工评审只需看 |
| --- | --- | --- | --- | --- | --- |
| 切片 1：宿主上下文、内存存储键与追踪接口 | `ZenAppDev/zenpie` | L3 | `inference.rs` 提取会话标识、透传会话请求头、支持两步按需构造脱敏 `prompt_digest`、兼容对象回包并在 `on-outcome` 带回会话键；`DirStorage` 支持 `mem.*` 纯内存键，并在 `docs/architecture/03-plugin-abi.md` 补记易失前缀约定；新增 `RequestTrace.decision` 与 `GET /api/v1/router/status` | 用轻量测试夹具插件跑通 `E2E-DECISION-001`、`E2E-DECISION-008`（打码与零提问原文落盘）及现有全量 E2E | `route-ctx` 字段、`RouteDecisionTrace`、`/api/v1/router/status` 响应结构与 `mem.*` 存储边界 |
| 切片 2：`router-core 0.4.0` 亲和、动态超时与决策实现 | `ZenAppDev/zenpie-plugins` | L2 | 在 `router-core` 内实现 10,000 条 LRU 会话亲和表、50 样本 `p50/p90` 动态超时与统一熔断、Jev / OpenAI 兼容双协议调用，并在 `form_settings` 设置页表格加决策与亲和列（沿用 0.3.0 已声明的 `storage = true`，不新增权限；`http_allow_hosts` 保持 `[]`，决策域名走宿主 `granted_hosts` 授权；`min_host_version` 从 `0.3.0` 提到包含切片 1 的宿主版本；引用本文档路径） | 插件仓单测覆盖亲和状态机、LRU 淘汰、分位数动态超时与半开恢复 + `zenpie-plugin-test` 合规套件全绿 | `routes[].decision` 与 `candidates[]` 配置字段契约 |
| 切片 3：端到端联编验收 | `ZenAppDev/zenpie` | L1 | 在 `tests/e2e` 新增 `daemon_decision_routing.rs`，联编 `router-core 0.4.0` 完整覆盖亲和、动态超时、延迟熔断与回落验收 | 三平台 CI 常驻跑通 `E2E-DECISION-001` 至 `E2E-DECISION-008` 全绿 | 测试用例是否完整覆盖第 4 节全部断言 |

---

## 6. 需要确认的问题

暂无。
