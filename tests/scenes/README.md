# ZenPie 核心用户旅程与沙箱验收规格

本手册记录 ZenPie 桌面端（`zenpie-gui`）与无头网关（`zenpie`）的 4 条核心用户旅程。维护者或 Agent 修改对应功能后，按本手册的 `data-t` 选择器、沙箱命令与防退化红线逐项验收。

## 沙箱运行前置条件

所有桌面场景与截图脚本经 `tests/scenes/in-box.sh` 运行在隔离沙箱与 `127.0.0.1:4625/4626` 端口。运行仅使用假密钥，不触碰 `3625/3626` 端口与宿主机真实配置（见 [ADR-0002](../../docs/adr/0002-桌面验证强制走沙箱与4625隔离端口.md)）。

| 命令 | 用途 |
|---|---|
| `./scripts/dev.sh gallery` | 采集浅/深色 `zenpie-gui` 主窗口与 `zenpie-gui --tray` 原生菜单栏截图，校验 DOM、内存与进程回收 |
| `./scripts/dev.sh scene <name>` | 运行单个隔离端到端场景（`first`、`model`、`vendor`、`install`、`offline`、`ext`、`link`、`ops`） |
| `./scripts/dev.sh board` | 输出可视化验收页（`$LAB/out/index.html`） |
| `./scripts/dev.sh clean` | 验收通过后清理 `/tmp/zenpie-lab` |

### 原生菜单栏与内存预算（`zenpie-gui --tray`）

- `./scripts/dev.sh gallery` 同步在隔离沙箱内启动 `zenpie-gui --tray`，采集原生菜单栏的浅/深色、高负载与空闲截图，并实测物理内存（`phys_footprint`）。
- **防退化红线**：`tray` 空闲内存须 `≤ 35 MiB`。在 release 构建或启用 `ZENPIE_MEM_STRICT=1` 时，`zenpie-gui --tray` 与 `zenpie serve` 空闲合计物理内存须 `≤ 35 MiB`。关闭主窗口后 `residual_webkit` 必须为 `0`。

---

## 旅程 1：Agent 接管与模型切换（`agents-model-switch`）

### 用户故事

用户为本机检测到的 AI 编程工具（如 Claude Code）开启或停用 ZenPie 接管。用户在列表行内或右侧抽屉切换模型与思考强度（`高` / `中` / `低`），并按关键字搜索模型。用户可在抽屉查看 ZenPie 修改的本地配置文件。停用接管时，ZenPie 逐字节还原用户原有的配置与注释。

### 子功能点

- **开启接管（`agent-toggle-on`）**：打开接管开关，将代理地址（如 `ANTHROPIC_BASE_URL`）与所选模型写入目标工具配置（如 `~/.claude/settings.json`）。
- **行内切换模型（`agent-model-switch`）**：在行内模型选择器中切换模型并立即落盘生效。
- **切换思考强度（`agent-effort-switch`）**：在模型选择器或配置抽屉中切换思考强度（`高` / `中` / `低`）。
- **搜索模型（`agent-model-search`）**：在模型选择器输入框中按关键字过滤可用模型。
- **查看配置改动（`agent-changes`）**：在右侧抽屉按文件查看改动明细，可在「设置项」与「原始差异」间切换，且隐藏密钥明文。
- **停用接管无损还原（`agent-toggle-off-restore`）**：停用接管后，逐字节还原用户原有的中转 URL、Key、模型与 JSONC/TOML 注释（`Z5 → Z3` 高危接缝）。

### 操作路径与 `data-t` 选择器

1. 启动 `zenpie-gui`，默认进入 `Agent` 页。
2. 点击工具行右侧接管开关（`[data-t^="pw:"]`），首次接管先预览改动再点击确认按钮（`[data-t="turn-on"]`）。
3. 点击行内模型选择器（`[data-t^="model:"]`）切换模型或思考强度，或点击配置按钮（`[data-t^="conf:"]`）打开配置抽屉（`[data-panel="agent"]`）。
4. 在抽屉中点击具体文件（`[data-t^="file:"]`），切换「设置项」（`[data-t="diff:settings"]`）或「原始差异」（`[data-t="diff:lines"]`）。

### 沙箱验收命令与防退化红线

- `./scripts/dev.sh gallery`：校验浅/深色渲染、开启接管写盘（`settings_changed: true`）与关窗零 WebKit 残留（`residual_webkit: 0`）。
- `./scripts/dev.sh scene first` 与 `./scripts/dev.sh scene model`：端到端验证首次接管、模型与思考强度切换、推理转发以及停用后的逐字节还原。
- **防退化红线**：禁止弱化 `~/.claude/settings.json` 往返还原断言。接管开启再停用后，文件不得残留新增字段，也不得丢失用户原有注释。

---

## 旅程 2：供应商接入与插件安装（`vendors-onboarding`）

### 用户故事

用户添加自定义中转供应商，或从官方插件索引安装供应商插件，并在安装前审阅插件权限声明。用户可在右侧抽屉维护密钥池与开放模型，误删供应商后在 8 秒撤销窗口内一键恢复。

### 子功能点

- **添加自定义供应商（`vendor-add-custom`）**：填写名称、接口地址、API Key，并勾选开放模型。
- **编辑供应商抽屉（`vendor-edit-drawer`）**：在右侧抽屉增删轮换密钥、修改地址与开放模型集合。
- **删除与 8 秒撤销（`vendor-remove-undo`）**：删除供应商后可在 8 秒撤销期内恢复。若用户直接关闭窗口，退出前必须同步刷盘完成待定删除。
- **从零安装官方供应商插件（`vendor-install-from-zero`）**：在空插件目录拉取官方插件索引。用户审阅权限声明后安装插件，无效密钥须触发报错拦截。

### 操作路径与 `data-t` 选择器

1. 点击左侧导航栏 `供应商`（`[data-t="nav:prov"]`）。
2. 点击添加按钮（`[data-t="addprov"]`）打开新建抽屉（`[data-panel="new-vendor"]`），或点击已有供应商配置按钮（`[data-t^="pconf:"]`）打开编辑抽屉（`[data-panel="vendor"]`）。

### 沙箱验收命令与防退化红线

- `./scripts/dev.sh gallery`：产出 `vendors`、`vendor-drawer`、`new-vendor` 浅/深色截图并完成 DOM 巡检。
- `./scripts/dev.sh scene vendor`：端到端验证自定义供应商增删改与撤销。
- `./scripts/dev.sh scene install`：在空插件目录联网拉取官方插件索引并完成安装。
- **防退化红线**：`scene install` 需要访问公网插件索引，不得在断网沙箱（`offline.sb`）中运行。关闭窗口前必须同步落盘待定删除，不得在下次启动时复活已删供应商。

---

## 旅程 3：工具能力矩阵与套件（`tools`）

### 用户故事

用户在同一张矩阵表中管理全局规则（`AGENTS.md`）、技能（Skills）与 MCP 服务。用户按列点击开关，将单个能力或整套「套件（Kit）」分配给指定 Agent。点开抽屉可查看技能全文、MCP 工具列表与环境变量名（不露密钥值）。用户还可通过粘贴链接、命令、JSON 或拖拽本地文件入库。

### 子功能点

- **全局规则同步（`tool-rules`）**：编辑共享全局规则，自动同步至已接管的各 Agent，同时不覆盖用户未接管的私有规则。
- **智能识别导入（`tool-add`）**：粘贴仓库链接、启动命令或 `mcpServers` JSON，或拖入技能目录、压缩包、`.mcpb` 包。系统按需先装 `skills-hub` 或 `mcp-hub`，并将包内配置渲染为表单。入库前展示待运行命令与脚本清单供用户确认。
- **详情抽屉预览（`tool-drawer`）**：展示启用该能力的 Agent、MCP 工具清单与启动命令，以及已配环境变量名（仅名称）与技能正文。
- **矩阵分配与套件管理（`tool-give` / `tool-kit` / `tool-remove`）**：按单元格或按套件切换分配。可在 `desktop.json` 中新建、编辑、删除与撤销套件。删除技能或 MCP 也支持撤销恢复。

### 操作路径与 `data-t` 选择器

1. 点击左侧导航栏 `工具`（`[data-t="nav:ext"]`）。
2. 点击条目名（`[data-t^="item:"]`）打开详情抽屉（`[data-panel="ext"]`）。
3. 点击矩阵单元格（`[data-t^="c:"]`）切换分配，点击 `[data-t="addext"]` 添加工具，点击 `[data-t="kit:new"]` 新建套件，或将文件直接拖入窗口。

### 沙箱验收命令与防退化红线

- `./scripts/dev.sh scene link`：验证安装技能、脚本风险确认与缓存 `skills-hub`。默认使用本地确定性技能包，设 `ZENPIE_LIVE_GITHUB=1` 可直连 GitHub 实测。新环境需先运行此场景。
- `./scripts/dev.sh scene ext`：验证全局规则、命令式 MCP、拖拽技能包与 `.mcpb` 表单、按需加载、套件增删改以及删除后立即关窗落盘。
- **防退化红线**：验证某个 Agent 是否拿到工具时，必须读取该 Agent 磁盘上的实际配置文件。不能只断言界面开关状态。本机 stdio MCP 入库后默认启用 `0` 个 Agent。打开详情抽屉不得自动探测本机命令，须显式点击「测试连接」（`[data-t="mcp-try"]`）。

---

## 旅程 4：断网离线韧性（`offline-resilience`）

### 用户故事

当本机无外网连接时，用户依然可以正常打开 `zenpie-gui` 主窗口，浏览并修改本机已有配置。拉取官方供应商目录时，界面提示离线并提供「重试」按钮。全程不卡死、不白屏、不无限后台重试。

### 子功能点

- **断网冷启动（`offline-launch`）**：在 `offline.sb` 沙箱阻断全部外网流量时，正常连接本机隔离网关 `127.0.0.1:4625/4626` 并打开主窗口。
- **远程目录降级（`offline-graceful-catalog`）**：进入 `供应商` → 添加供应商时提示目录加载失败并展示「重试」按钮，关窗后零残留进程退出。

### 操作路径与 `data-t` 选择器

1. 在断网沙箱下启动 `zenpie` 与 `zenpie-gui`。
2. 点击 `供应商`（`[data-t="nav:prov"]`），点击添加按钮（`[data-t="addprov"]`），确认页面展示离线提示与「重试」按钮。

### 沙箱验收命令与防退化红线

- `./scripts/dev.sh scene offline`：在无预置插件缓存且启用 `BOX=offline`（`tests/scenes/offline.sb`）的离线沙箱中运行。
- **防退化红线**：必须使用无预置插件缓存的空目录与 `offline.sb` 断网策略，避免缓存掩盖离线加载路径。

---

## 补充场景：可观测性、模型路由与系统设置（`ops`）

### 覆盖范围（`tests/scenes/scene_ops.py`）

验证 `实时`、`用量`、`供应商 → 模型路由` 与 `设置` 四个高频运维面，并在真实重启主窗口后确认持久化生效。

### 子功能点与 `data-t` 选择器

- **实时请求（`[data-t="nav:live"]`）**：发起真实网关请求并验证 `[data-t="live-inflight"]` 实时展示。点击请求行（`[data-t^="trace:"]`）展开回退尝试瀑布图与上下文拆分，并校验高日志量下的搜索（`[data-t="live-search"]`）与分页（`[data-t="live-next"]`）。
- **用量统计（`[data-t="nav:use"]`）**：校验 4 格 KPI、时间范围（`[data-t^="usage-range:"]`）、固定 24 小时槽指标切换（`[data-t^="usage-metric:"]`）与按 Agent / 模型 / 供应商维度切换（`[data-t^="usage-group:"]`）。
- **模型路由（`[data-t="nav:prov"]` → `[data-t="prov-sec:routes"]`）**：新建并保存路由链（`[data-t="route-new"]`、`[data-t="route-name"]`、`[data-t="route-cand-add"]`、`[data-t="route-save"]`），确认落盘到 `gateway.json`。
- **系统设置（`[data-t="nav:set"]`）**：巡检插件列表并保存网络直连（`[data-t="set-sec:network"]`、`[data-t="net-mode:direct"]`、`[data-t="net-save"]` 写入 `network.toml`）。校验多节点同步（`[data-t="set-sec:sync"]`），并切换浅/深色主题（`[data-t^="set-theme:"]`）与减弱动态（`[data-t="set-reduce-motion"]` 写入 `desktop.json`）。

### 沙箱验收命令与防退化红线

- `./scripts/dev.sh scene ops`：在隔离沙箱中串行验收上述四块功能，随后关闭并重新启动 `zenpie-gui` 主窗口。
- **防退化红线**：路由（`gateway.json`）、网络模式（`network.toml`）与减弱动态（`desktop.json`）在重启窗口后须保持生效。不能仅靠前端内存态通过测试。
