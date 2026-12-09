# zenpie MCP Hub 架构规范：自由接入、黄页一键发现与全 GUI 掌控

> 状态：草案 v1（2026-12-08）。
> 配套文档：总体架构见 [01-architecture.md](01-architecture.md)，桌面端布局见 [02-layout.md](02-layout.md)，插件 ABI 与加载器见 [03-plugin-abi.md](03-plugin-abi.md)，CI/CD 发版与 OTA 见 [04-cicd-ota.md](04-cicd-ota.md)，插件索引自发现与更新见 [05-plugin-discovery-update.md](05-plugin-discovery-update.md)，端到端测试规范见 [06-e2e-testing.md](06-e2e-testing.md)，WebSearch 反射规范见 [07-websearch.md](07-websearch.md)，多实例对等联邦规范见 [08-multi-instance-federation.md](08-multi-instance-federation.md)，Skills Hub 规范见 [10-skills-hub.md](10-skills-hub.md)，本地优先持久化与多层缓存规范见 [11-persistence-and-caching.md](11-persistence-and-caching.md)。
> 适用范围：将官方独占 `mcp` 总控插件（`mcp-hub`）的能力边界、四类上游 MCP 接入途径、外部「MCP 黄页（Registry）」搜索一键添加、三维分配矩阵与桌面端全 GUI 掌控规范从总览文档中独立成篇。

---

## 1. 定位、职责边界与核心原则

### 1.1 为什么将 `MCP Hub` 从总体架构中独立成篇

在 ZenPie 微内核里，**安装插件**与**添删业务条目**是两个不同层次的动作：

1. **安装 `mcp-hub` 插件（插件中心）**：只是给网关 `zenpied` 装上独占的 `mcp` 能力引擎（与任何社区替代实现地位完全平等，遵守 D1/D2 零特权原则）。
2. **往 `mcp-hub` 里添加和管理 MCP Server（能力中心 → `MCP`）**：装完插件后，用户每天高频要做的是——搜一个公开 MCP 服务一键加上、粘贴一段 `mcpServers` JSON、或者手填公司内部 HTTP / 本机 stdio MCP 地址，然后决定分给哪几个 Agent、用静态还是动态加载。

如果这部分细节散落在总览和布局文档里，很容易出现两个落地问题：一是装完 `mcp-hub` 却空空如也、不知道怎么从外部生态快速添加；二是把“配置条目/加凭据”推给底层管理 API 或 CLI，违背桌面工作台开箱即用的体验底线。

### 1.2 核心边界与非目标（对齐 [PRODUCT.md](../../PRODUCT.md)）

- **独占 `mcp` 槽位，运行在 `zenpied` 网关侧（D2 / D5）**：统一对外暴露 HTTP `/mcp` 与 `zenpied mcp [--profile <name>]` stdio 桥接；同一时刻全局只激活 1 个 `mcp` 总控插件，社区可整块替换。
- **WebSearch 保持收归 `mcp-hub`**：`web_search` 与 `fetch` 继续作为内置反射 MCP 工具统一管理，不单设槽位或独立侧栏（见 [07-websearch.md](07-websearch.md)）。
- **全 GUI 原生掌控（严禁把用户踢给管理 API）**：**凡是用户日常高频配置（新增/编辑/删改/测活 MCP Server、配置 Header/OAuth/`KeyPool` 凭据、从黄页搜索一键添加、勾选三维矩阵），桌面端 GUI 必须 100% 原生闭环完成**。管理面 API（`127.0.0.1:3626`）只是桌面端和 CLI 的内部控制通道，界面空状态与配置页**严禁再出现“请调用 `POST /api/v1/...` 添加”的提示**（模型供应商 `KeyPool` 页同步遵守此铁律）。
- **只读索引、零静默执行、不下载运行时**：对接官方/社区 MCP 目录只拉元数据，**绝不自动安装或运行任何 MCP 服务，也不在后台下载 Node.js、Python、uv 或 Docker 运行时**。
- **配置文件、本地目录与缓存优先**：三平台默认统一收拢在当前用户主目录下的 **`~/.zenpie/`**（macOS/Linux：`~/.zenpie/`；Windows：`%USERPROFILE%\.zenpie\`；支持 `ZENPIE_HOME` 覆写），黄页源配置、MCP 配置/凭据密文与黄页缓存分别位于 `~/.zenpie/config/mcp-registries.toml`、`~/.zenpie/data/` 与 `~/.zenpie/cache/mcp-registries/`；打开 `MCP` 页与黄页抽屉始终遵循本地优先 + SWR 缓存策略（[11-persistence-and-caching.md §4–§5](11-persistence-and-caching.md)），优先秒显本地已配置服务与上次缓存黄页，绝不阻塞等网。
- **默认不越界与服务端强隔离**：新加入的 MCP Server 默认不自动放宽既有受限 Agent 的白名单；权限裁剪在 `zenpied` 服务端强制执行。

---

## 2. 上游能力架构与接入链路

```text
  桌面端 GUI（能力中心 → MCP：手动表单 / JSON 粘贴 / 黄页搜索一键添加 / 三维矩阵）
         │ 管理 API (/api/v1/*) + SSE（桌面端自动持有本机管理 Key，用户零手抄）
         ▼
  zenpied 网关（127.0.0.1:3625 /mcp · 127.0.0.1:3626 /api/v1/*）
         │
         ▼
  mcp-hub（独占 mcp 槽位：discover-catalog / load-tool-schema / call-tool）
    ├─ 1. 远程 HTTP MCP（streamable-http / sse，支持自定义 Header / OAuth / KeyPool）
    ├─ 2. 本机 stdio MCP（受控子进程池、按需懒启、Job Object/进程组零僵尸回收）
    ├─ 3. 内置反射 WebSearch 工具（web_search / fetch，复用宿主多源 KeyPool，见 07）
    └─ 4. 对等联邦 Peer 自有 MCP（单跳非传递汇聚、按安全域分组，见 08）
         ▲
         │ 只读元数据查询（纯 Rust reqwest + rustls + ETag 缓存，不自动执行）
  外部 MCP 黄页索引（可自由启停与增删，零平台绑定）
    ├─ 官方主源：Official MCP Registry (https://registry.modelcontextprotocol.io)
    ├─ 社区目录：Glama (glama.ai/mcp) · Smithery (smithery.ai) · PulseMCP (pulsemcp.com)
    └─ 团队/社区私有源：任意兼容 server.json 或静态 mcp-registry.json 的 HTTPS/Git 地址
```

---

## 3. 安装后的四种添加方式（自行添加 + MCP 黄页一键添加）

装完并激活 `mcp-hub` 后，用户在桌面端「能力中心 → `MCP`」左上角点击 **`+ 添加 MCP`**，原生抽屉提供四种无痛接入入口（无需碰终端或手调 HTTP API）：

### 3.1 方式一：从「MCP 黄页」搜索并一键添加（推荐默认入口）

如同 Skills 生态有 `skills.sh`，MCP 生态已经具备开放标准的官方元数据目录与多个主流社区目录。ZenPie 内置**多目录适配器**，以官方目录为默认主源，同时允许用户按需勾选社区目录或添加团队内部索引：

| 目录源 | 角色与默认状态 | 接口 / 数据格式 | 典型特点 |
| --- | --- | --- | --- |
| **Official MCP Registry** (`registry.modelcontextprotocol.io`) | **默认开启主源** | 公开免鉴权 REST API：`GET /v0.1/servers?search=<q>&limit=<n>&cursor=<c>` 与 `GET /v0.1/servers/{name}/versions/{ver}` | 官方标准 `server.json` 元数据，同时描述远程 `remotes[]`（`streamable-http`/`sse`）与本地 `packages[]`（`npm`/`pypi`/`oci`/`mcpb`）及所需参数/凭据声明 |
| **Glama** (`glama.ai/mcp`) | 可选社区源（默认关闭，一键开启） | 公开目录搜索接口 / 索引元数据 | 收录面广，附带开源许可证、维护活跃度与质量分级 |
| **Smithery** (`smithery.ai`) | 可选社区源（默认关闭） | 公开目录搜索接口 | 偏重远程连接与一键配置参数元数据 |
| **PulseMCP** (`pulsemcp.com`) | 可选社区源（默认关闭） | 公开目录搜索接口 | 社区收录量大，官方/社区分类与发布追踪清晰 |
| **自定义 / 团队私有 Registry** | 用户自行订阅 | 兼容 Official MCP Registry `v0.1` API，或静态 HTTPS `mcp-registry.json`（与 [05-plugin-discovery-update.md](05-plugin-discovery-update.md) 同构） | 适合公司内网 MCP 黄页或个人精选清单，支持 `ETag` 增量缓存 |

**一键添加标准闭环（4 步完成，零黑盒）：**

1. **只读搜索与筛选**：在抽屉搜索框输入关键词（注意 Official MCP Registry 的 `search` 需至少 3 个非空字符，少于 3 字符时仅做本地缓存筛选并给出轻量提示），支持按传输类型（`仅看远程 HTTP` / `全部含本机 stdio`）过滤。
2. **元数据解析与依赖预检**：选中条目后，客户端拉取其 `server.json`（优先采用 `remotes[]` 远程免运行时方案，其次展示 `packages[]`）：
   - 若为远程 `streamable-http` / `sse`：自动抽出端点 URL、需要用户填写的 `headers` 或 OAuth 配置占位；
   - 若为本地 `stdio`（如 `npx -y @modelcontextprotocol/server-github`、`uvx ...`、`docker run ...`）：**只读探测本机 PATH** 是否已有 `npx` / `uvx` / `docker`。**若缺少对应运行时，明确提示“本机未检测到 `uvx`，请自行安装或改用远程端点”，严禁在后台私自下载运行时**。
3. **补填凭据与安全确认**：系统原生抽屉集中列出：
   - 服务 ID 与展示名（自动去重，可编辑）；
   - 待填的敏感凭据（API Key / Token，密码框输入，提交后直接走宿主 `enc:v1:` 加密存储，绝不明文落盘）；
   - **权限与安全摘要**（系统原生渲染，不可绕过）：远程型明示即将加入出站白名单的 HTTPS 域名；本地 `stdio` 型以琥珀色醒目展示**将要执行的完整命令、参数与仅放行的环境变量白名单**。
4. **一键保存 + 自动连通探活**：点击唯一主按钮 **`确认并添加`** 后，桌面端通过本机管理面写入 `mcp-hub` 配置并立刻做一次只读 `tools/list` 探活（默认只展开目录，按用户选择的 `static` / `dynamic` 生效，新条目默认归入所选目标 Agent，绝不悄悄扩大其他受限 Agent 的白名单）。

### 3.2 方式二：手动表单自行添加

适合接入自建服务、公司内网 MCP、或尚未收录进黄页的新工具：

- **远程 HTTP（`streamable-http` / `sse`）表单**：
  - 必填：服务名、端点 URL（默认要求 HTTPS；勾选“允许本机/内网调试地址”后才放行 `127.0.0.1` 或 RFC 1918 地址）；
  - 可选：认证方式（`无认证` | `Bearer / 自定义 Header` | `复用 KeyPool` | `OAuth`）、单次超时、自定义请求头、以及是否归属特定安全域。
- **本机 `stdio` 命令表单**：
  - 必填：可执行程序路径或命令名、参数数组（逐项列表编辑，防 Shell 注入，**绝不经 `sh -c` / `cmd /c` 拼接执行**）；
  - 可选：工作目录、环境变量键值对（敏感项走 `enc:v1:` 加密并在运行时仅注入该子进程）、闲置回收秒数。
  - **远端无头节点保护**：当桌面端下钻管理远端无头 `zenpied` 时，若该节点默认开启 `--allow-stdio-mcp=false`，GUI 自动灰显禁用 `stdio` 选项卡并提示原因，只开放安全的远程 HTTP 接入。

### 3.3 方式三：粘贴标准 `mcpServers` JSON 快速导入

开发者从文档或现有客户端（Claude Desktop、Cursor、OpenCode、Zed）复制的常见 JSON 配置片段，可直接粘贴到「从 JSON 导入」文本框：

```json
{
  "mcpServers": {
    "context7": {
      "url": "https://mcp.context7.com/mcp",
      "headers": { "CONTEXT7_API_KEY": "${CONTEXT7_API_KEY}" }
    },
    "filesystem": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-filesystem", "/workspace"]
    }
  }
}
```

- 宿主纯 Rust 解析器自动识别多条服务，将 `${VAR}` 或明文疑似密钥拆成加密凭据输入框，再逐条走与方式一/二完全相同的安全确认与权限审阅流程，不静默导入、不把密钥明文塞回配置文件。

### 3.4 方式四：社区标准 MCP 插件与多节点联邦 MCP

- 社区发布的独立 Wasm / `rust-dylib` MCP 扩展包通过「插件中心」安装（遵循 [03-plugin-abi.md](03-plugin-abi.md) 与 [05-plugin-discovery-update.md](05-plugin-discovery-update.md)），激活后自动注册到 `mcp-hub` 目录；
- 已关联对等节点导出的自有 MCP 工具按 [08-multi-instance-federation.md §5](08-multi-instance-federation.md) 由宿主经 `discover-catalog` 的 `ctx.peers` 下发给 `mcp-hub`，每个节点在矩阵中占一行（分配 id `peer:<peer_id>`），无需重复手工配置上游地址；**未分配的节点默认不可见**，需在矩阵里显式开启并勾选 Agent。调用由宿主单跳转发，`mcp-hub` 不直连对端。

---

## 4. 数据模型、三维分配矩阵与渐进加载

### 4.1 条目配置 Schema（存放在 `mcp-hub` 受管模块设置中）

所有非敏感结构字段存放在 `mcp-hub` 模块设置 JSON 中；敏感凭据（Header Token、API Key、OAuth Refresh Token、stdio 密钥环境变量）统一只存**宿主加密引用 `secret_ref`**（底层由宿主 `enc:v1:` 加密，绝不以明文回传界面或日志）：

```json
{
  "servers": [
    {
      "id": "context7",
      "label": "Context7 文档检索",
      "source": {
        "kind": "registry",
        "registry": "official",
        "registry_name": "io.github.upstash/context7",
        "version": "1.0.2"
      },
      "transport": {
        "type": "streamable_http",
        "url": "https://mcp.context7.com/mcp",
        "headers": {
          "CONTEXT7_API_KEY": { "$secret_ref": "mcp-hub/context7/api_key" }
        },
        "timeout_ms": 15000
      }
    },
    {
      "id": "github-local",
      "label": "GitHub MCP (stdio)",
      "source": { "kind": "manual" },
      "transport": {
        "type": "stdio",
        "command": "npx",
        "args": ["-y", "@modelcontextprotocol/server-github"],
        "env": {
          "GITHUB_PERSONAL_ACCESS_TOKEN": { "$secret_ref": "mcp-hub/github-local/token" }
        },
        "idle_reclaim_secs": 300
      }
    }
  ],
  "assignments": [
    {
      "id": "context7",
      "label": "Context7 文档检索",
      "enabled": true,
      "targets": { "mode": "specific", "agents": ["claude", "opencode"] },
      "load_mode": "dynamic",
      "tool_overrides": {
        "resolve-library-id": { "enabled": true },
        "query-docs": { "enabled": true }
      }
    }
  ]
}
```

### 4.2 三维分配矩阵与工具级细粒度控制

1. **维度一：加载什么（Server 级 + 单 Tool 级）**：
   - 可开关整个 MCP Server，也可在右栏「工具目录」Tab 中按单个工具精细禁用高危写操作（例如仅开放只读查询工具、关闭删除/执行类工具）。
2. **维度二：给哪个 Agent（全局默认 vs 指定 Agent 白名单）**：
   - 复用 `SettingType::AgentTargets`；未分配给某 Agent 的服务和工具在 `/mcp` 与 `zenpied mcp` stdio 桥接层均**完全不可见**，调用未授权工具返回与不存在工具一致的错误（防探测）。
   - 支持 **Server 级与多节点命名空间消歧**：不同上游出现同名工具时，通过 `<server_id>__<tool>`（跨节点时 `<node_alias>__<tool>`）或显式别名消歧，禁止静默覆盖。
3. **维度三：`static` 静态直出 vs `dynamic` 单入口渐进披露（类 Magpie 模式）**：
   - `static`：在 `tools/list` 中直接暴露完整 JSON Schema，零额外调用轮次，适合高频必用工具；
   - `dynamic`（推荐默认）：收拢进给 Agent 可见的 **1 个统一 `zenpie` 聚合入口**，命中后再展开目标 Schema 并**懒连接远程 / 懒启动本机 `stdio` 子进程**；闲置超过 `idle_reclaim_secs` 自动优雅回收子进程，彻底省下上下文 Token 与常驻内存。

### 4.3 统一「`zenpie` 单入口渐进式披露」（类 Magpie 模式：一站汇总 MCP + WebSearch + Skills）

如果把几十个上游 MCP 工具的完整 JSON Schema 和几十篇 `SKILL.md` 全塞进每个 Agent 的初始上下文，不仅浪费数万 Token，还会显著拉低模型选错工具的概率。ZenPie 采用**单入口渐进式披露（Single-Entry Progressive Disclosure）**：

```text
  任意编程 Agent（只需在原生配置里挂 1 个 `zenpie` MCP 入口）
         │  tools/list 仅见极简元工具（非几十上百个全量 Schema）
         ▼
  zenpie 统一入口（动态按当前 Agent 白名单生成入口描述与可见目录）
    ├─ L1 入口描述摘要：简明列出本机已安装且授权给该 Agent 的
    │     • MCP 服务（含内置 `web_search` / `fetch`、远程 HTTP、本机 stdio、单跳 Peer MCP）
    │     • Skills 目录（名称 + 一句话触发摘要，由本机 `zenpie-agent` 只读桥接，见 10-skills-hub.md）
    ├─ L2 按需展开：
    │     • `zenpie_find` / `zenpie_describe`：按关键词或 ID 展开目标 MCP 工具的完整参数 Schema
    │     • `zenpie_load_skill`：按需读取命中 Skill 的 L2 `SKILL.md` 正文与 L3 `references/` 清单
    └─ L3 按需执行：
          • `zenpie_call`：调用目标 MCP 工具（含 `web_search`/`fetch`），此时才懒启子进程或连上游
```

核心纪律：

1. **只露 1 个入口，一眼知全局**：Agent 侧无需维护一大串零散 MCP 配置；通过这 1 个 `zenpie` 入口的工具描述（或一次轻目录调用），模型首轮就知道本机已经装了哪些 MCP（包括联网搜索 `web_search` / `fetch`）与哪些 Skills，不必盲猜。
2. **与 `static` 直出自由混排**：用户在桌面端可以随时把某 1–2 个高频工具切为 `static`（直接露在 `tools/list`），把其余几十个工具与 Skills 保持 `dynamic` 收纳在这 1 个 `zenpie` 入口里。
3. **服务端按 Agent 动态裁剪（零信息泄露）**：每个 Agent 看到的入口描述清单都是按该 Agent 权限实时生成的——未分配给某 Agent 的 MCP、WebSearch 或 Skill **连名字都不会出现在它看到的 `zenpie` 入口描述里**，也无法通过 `zenpie_describe` / `zenpie_load_skill` / `zenpie_call` 越权探测。
4. **坚守 D5 边界**：仅本机 `zenpied` 通过受控本机 IPC 读取 `zenpie-agent` 暴露的只读 Skills 索引供本机 Agent 渐进披露；远端无头 `zenpied` 仍绝不触碰任何用户本地文件。

---

## 5. 桌面端 GUI 交互规范（对齐 [02-layout.md §3 / §4.1](02-layout.md)）

严格沿用 `02-layout.md` 的 **模板 A（`MasterDetail`）** 与 **左侧主导航零膨胀** 纪律，不新增一级侧栏菜单：

```text
┌───────────────────────────┬────────────────────────────────────────────────────────────┐
│ MCP             [+ 添加]  │ Context7 文档检索                                 [启用 ●] │
│ [ 搜索服务或工具…      ]  │ streamable-http · https://mcp.context7.com/mcp             │
│ [ 全部 | 静态 | 动态 ]    ├────────────────────────────────────────────────────────────┤
│ ───────────────────────── │ 连接与认证  |  分发与加载  |  工具目录 (12)  |  连接测试   │
│ 本机 · local              ├────────────────────────────────────────────────────────────┤
│ ▌ Context7            ●   │                                                            │
│   2 个 Agent · 动态渐进   │  （点击左栏「+ 添加」滑出 520px 原生右侧抽屉）              │
│                           │  ┌──────────────────────────────────────────────────────┐  │
│   Web Search (内置)   ●   │  │ 添加 MCP Server                              [✕ 关闭]│  │
│   3 个 Agent · 动态渐进   │  │ [ MCP 黄页搜索 | 手动配置 | 粘贴 JSON ]               │  │
│                           │  │                                                      │  │
│   GitHub MCP (stdio)  ●   │  │ [ 🔍 搜索官方 MCP Registry / 社区目录… ] [源设置 ▾]  │  │
│   4 个 Agent · 静态常驻   │  │                                                      │  │
│                           │  │ ▸ io.github.upstash/context7 · v1.0.2   [远程 HTTP]  │  │
│ 远端公网 · cloud-hk       │  │   实时获取任意库最新文档与代码示例       [ 选择添加 ] │  │
│   Jira MCP            ●   │  │ ▸ io.github.github/github-mcp-server    [stdio/OCI]  │  │
│   1 个 Agent · 静态常驻   │  │   GitHub Issue / PR / 代码检索           [ 选择添加 ] │  │
│                           │  └──────────────────────────────────────────────────────┘  │
└───────────────────────────┴────────────────────────────────────────────────────────────┘
```

- **空状态铁律**：首次装完 `mcp-hub` 尚无条目时，右区直接呈现「`+ 从 MCP 黄页搜索添加`（主按钮）」「`手动添加服务`」「`粘贴 JSON 导入`」与「启用内置 WebSearch（`web_search`/`fetch`）」的清晰引导，**绝不提示用户去调用管理 API 或 CLI**。
- **信息架构归位与条目合并**：MCP 与联网搜索凭据仅在「能力中心 → MCP」统一管理，不与「模型与路由」中的模型供应商混淆；内置 `web_search` 与 `fetch` 在左栏合并为单一「`Web Search & Fetch`」入口，右栏集中管理两个工具开关、搜索源凭据、分发范围与加载模式，底层保留双 `Assignment` 兼容 `tools/list` 与 `zenpie_find_tools`。
- **端到端 MCP 去重**：黄页搜索、审阅详情、手动 HTTP 与粘贴 JSON 导入统一按规范 ID、规范化端点 URL（小写协议/主机、去默认端口与末尾 `/`）及 Registry 核心 slug 比对已安装服务；已添加项在黄页标为「已添加」并支持一键「去编辑」，后端 `POST /api/v1/mcp/servers` 与 Registry 确认端点遇重复项返回 `409 Conflict` 拒绝静默创建克隆条目。
- **统一输入与密码控件**：桌面端 `desktop::ui` 使用原生文本输入、带明暗切换的密码掩码输入（`Input::mask_toggle()`）与多行 JSON 粘贴控件（`Textarea`），统一打通「模型与路由」的自动识别已安装插件点选添加 Key / 路由编辑、原地修改轮换（`PUT /api/v1/keypools/{plugin}/{pool}/keys/{key}`，轮换时自动重置健康态）/ OAuth 与设备码账号登录，以及 `GET /api/v1/providers` 全量供应商发现与 `?configured_only=true` 自适应配额过滤，实现完整零 CLI 体验。
- **目录源设置克制折叠**：右上角 `[源设置 ▾]` 折叠管理官方 Registry、Glama / Smithery / PulseMCP 开关与自定义私有索引 URL，平时零干扰。

---

## 6. 管理面 API 与 CLI 对等契约

桌面端 GUI 与无头 CLI 共用同一组管理面端点（`127.0.0.1:3626`，桌面端经本机 IPC 自动签发并持有管理 Key，用户全程无感）：

| 端点 / CLI | 说明 |
| --- | --- |
| `GET / POST / PUT / DELETE /api/v1/mcp/servers[/:id]` | MCP Server 条目增删改查（敏感字段经 `$secret_ref` 自动落 `enc:v1:` 存储） |
| `POST /api/v1/mcp/servers/:id/test` | 触发受控连通探活与只读 `tools/list`，返回工具目录、延迟与估算 Token |
| `POST /api/v1/mcp/import-json` | 纯 Rust 解析 `mcpServers` JSON，返回结构化预览与需确认权限/凭据清单（不直接写盘） |
| `GET /api/v1/mcp/registries` / `PUT /api/v1/mcp/registries` | 查看与配置黄页目录源（Official MCP Registry / 社区源 / 私有源） |
| `GET /api/v1/mcp/registries/search?q=...&source=...&transport=...` | 经 `zenpied` 纯 Rust `reqwest` 只读查询黄页并带 `ETag`/TTL 缓存，返回归一化条目 |
| `POST /api/v1/mcp/registries/preview` | 拉取目标 `server.json` 并做本机运行时只读预检，产出原生确认抽屉所需预览数据 |
| SSE：`mcp.servers_changed` / `mcp.tools_updated` / `mcp.server_health` | 变更实时推送至桌面端，无感刷新列表与工具目录 |

无头部署与脚本自动化对等 CLI：

```text
zenpied mcp-hub list [--json]
zenpied mcp-hub search <query> [--source official|glama|smithery|pulsemcp|<custom>]
zenpied mcp-hub add --from-registry <server-name> [--version <ver>] [--review]
zenpied mcp-hub add --http <url> --id <id> | --stdio <cmd> [--arg ...] --id <id>
zenpied mcp-hub import <mcp-servers.json> [--review]
zenpied mcp-hub test <id> | remove <id>
```

---

## 7. 安全边界与失败行为

- **外部目录不可信原则**：来自 Official MCP Registry、社区目录或粘贴 JSON 的一切描述、URL、命令参数均为**不可信外部数据**，必须经结构校验与人工确认；绝不把外部描述拼接进系统提示或 Shell 命令。
- **零 Shell 注入与子进程回收**：`stdio` 服务只接受结构化 `(program, args[])` 直接 `exec` 启动，严禁经由 Shell 解释；进程生命周期严格绑定平台隔离原语（Windows `KILL_ON_JOB_CLOSE` Job Object、macOS/Linux 独立进程组 + `PR_SET_PDEATHSIG`），停用/卸载/退出后**零僵尸子进程**。
- **网络白名单、SSRF 防护与凭据脱敏**：远程 MCP 复用宿主纯 Rust `reqwest`（`rustls`）通道，校验 `http_allow_hosts` 与 SSRF 防护（默认拦截回环、私网、链路本地与危险重定向）；所有认证 Header 与环境变量密钥走 `enc:v1:` 加密并在日志/错误/Agent 返回中强制脱敏。
- **远端无头节点策略收紧**：远端无头 `zenpied` 默认禁启任意 `stdio` 命令（`--allow-stdio-mcp=false`），仅允许远程 HTTP MCP 与受审 Wasm 插件，防止管理面凭据泄露升级为远端任意代码执行。
- **单服务故障隔离**：单个上游 MCP Server 超时、进程崩溃或返回畸形 JSON，只将其标记为 `Error`/`Cooldown` 并在 MCP 调用时返回标准 `isError: true` 诊断摘要，绝不拖垮同实例其他 MCP 工具或模型推理。

---

## 8. E2E 验收锚点

纳入 [06-e2e-testing.md](06-e2e-testing.md) 体系（全链路基于本地 Hermetic Fake Registry / Fake MCP Server，零外网依赖）：

| 锚点 | 所属层 | 验收重点 |
| --- | --- | --- |
| `E2E-MCPHUB-001` | Layer B (`daemon`) | 通过管理 API 新增远程 HTTP MCP 与受控 `stdio` MCP，凭据以 `enc:v1:` 加密存储，日志与响应零明文泄露 |
| `E2E-MCPHUB-002` | Layer B (`daemon`) | 对接本地 Fake Official MCP Registry（`/v0.1/servers?search=...` 与 `server.json`）完成检索、参数预览与一键添加 |
| `E2E-MCPHUB-003` | Layer B (`daemon`) | 粘贴标准 `mcpServers` JSON 导入，正确拆分密钥占位并在确认前拒绝静默落盘 |
| `E2E-MCPHUB-004` | Layer B (`daemon`) | `static` 直出与 `dynamic` 统一 `zenpie` 单入口渐进披露（入口描述含本机已装且授权的 MCP、`web_search`/`fetch` 与 Skills 摘要）切换、工具级禁用、同名消歧及按 Agent 严格裁剪全通 |
| `E2E-MCPHUB-005` | Layer B (`daemon`) | `stdio` MCP 按需懒启、闲置自动回收、停用或关闭网关后零僵尸进程；远端无头策略下拒绝越权 `stdio` |
| `E2E-MCPHUB-006` | Layer C (`desktop`) | 桌面端「能力中心 → `MCP`」空状态与 `+ 添加` 抽屉全 GUI 闭环（黄页搜索、手动配置、JSON 导入与连通测试），页面零“请调用管理 API”文案 |
