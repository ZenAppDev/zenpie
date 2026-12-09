# zenpie 桌面端界面与布局纪律

> 定位：只记录代码与测试无法覆盖的视觉、交互工艺和导航防膨胀规则；具体色板、字号、尺寸和组件实现以代码为准。
> 配套文档：[01-architecture.md](01-architecture.md)、[03-plugin-abi.md](03-plugin-abi.md)、[discovery.rs](../../crates/zenpie-host/src/discovery.rs)、[08-multi-instance-federation.md](08-multi-instance-federation.md)、[09-mcp-hub.md](09-mcp-hub.md)、[10-skills-hub.md](10-skills-hub.md)、[11-persistence-and-caching.md](11-persistence-and-caching.md)。

## 1. 视觉与交互工艺纪律

zenpie 桌面端遵循 **精密工程台（Architectural Instrument）** 方向：启动即进入实时工作区，不做欢迎横幅，依靠留白、1px 细线、排版层级和克制色彩承载高信息密度。

### 1.1 色彩与排版

色板、字号与间距常量以 [tokens.rs](../../crates/desktop/src/tokens.rs) 为准，修改界面时遵守以下规则：

- **单主强调色**：浅色（Alabaster）与深色（Graphite）双主题均以中性灰为底，全局只设 1 个主强调色（钴蓝），用于主操作按钮、焦点环、分段选中态与当前导航态；其余彩色仅表达真实运行状态，不作静态装饰。
- **双字族边界**：只使用系统无衬线字体与开发者等宽字体。等宽字体仅用于路径、模型 ID、API Key 掩码、JSON/TOML Diff 和 SHA-256 哈希；计数、延迟、额度与 Token 数值开启 `tabular-nums` 对齐。
- **无眉标开篇**：页面直接以 H1 开篇，标题上方不加眉标（eyebrow）或装饰编号。
- **句首大写与最小字号**：英文标签用句首大写（Sentence case），禁止拉宽字距的全大写微标签；主工作区非代码正文不低于 13px。

### 1.2 去噪与动效

- **不放静态装饰胶囊**：卡片与列表不堆静态分类徽章或彩色药丸，来源、Agent 数与加载模式用素净文本表达；圆角胶囊只留给可交互控件和真实状态格。
- **不嵌套边框卡片**：用纵向留白、1px 细线或侧栏/主画布底色差分区，不在边框卡片内再套边框卡片。
- **单主操作与分段选择器**：每个页面或抽屉最多 1 个主强调按钮；模式切换统一使用连通分段控件（Segmented Control）、Switch、复选框或下拉框，不排成边框按钮墙。
- **克制动效**：抽屉滑入、分段滑块与折叠区统一使用 `180ms` `cubic-bezier(0.22, 1, 0.36, 1)`，只动 `transform` 与 `opacity`；侧栏、列表与 Diff 滚动保持原生即时响应；遵守系统“减少动态效果（reduced-motion）”设置。

---

## 2. 全局主骨架与导航纪律

窗口尺寸、三平台标题栏适配与模板映射见 [shell.rs](../../crates/desktop/src/shell.rs)、[tokens.rs](../../crates/desktop/src/tokens.rs) 与 [layout.rs](../../crates/desktop/tests/layout.rs)。

### 2.1 顶栏与远端作用域提示

- 单节点运行时顶栏左侧仅显示本地实例；配置 2 个及以上节点后升级为「联邦视图 + 按本机 / 内网 / 远端分组下钻」双态选择器。
- 顶栏右侧平时留白；切入非本机节点后，右侧常驻单行远端作用域提示（标明节点名与安全域）并提供返回联邦视图入口。
- 远端节点作用域下的插件确认、更新与回滚弹窗顶部必须打印目标节点名、安全域、`instance_id` 与管理面 URL；联邦列表按安全域分区，不混成无来源扁平列表。

### 2.2 零手调 API 空状态

装完插件后的日常高频配置（供应商 `KeyPool`、路由、MCP、Skills、Agent 同步）必须在原生表单与抽屉中完成闭环；任何空状态或配置页严禁提示用户手动调用 `POST /api/v1/...` 或命令行。

### 2.3 左侧导航防膨胀规则

左侧导航以 1px 细线分为三段（由 [shell.rs](../../crates/desktop/src/shell.rs) 与 [manifest.rs](../../crates/zenpie-host/tests/manifest.rs) 守卫）：

1. **核心工作区（固定 3 项）**：`总览`、`模型与路由`、`Agent 接入`。
2. **能力中心（动态挂载）**：仅挂载当前激活的独占能力总控插件（如 `mcp`、`skills` 或社区同类独占插件），每槽位 1 项，停用即隐藏。WebSearch 作为 MCP 工具归入 `MCP`，不单设侧栏入口。
3. **系统（固定 3 项）**：`插件中心`、`用量与日志`、`设置`。

**硬约束**：多例插件（`provider.*`、`agent.*`、`middleware.*`、`observer.*`）以及与 `router` 同位收敛于「模型与路由」的扩展，不允许向主侧边栏添加独立菜单，统一聚合在对应固定工作区或「插件中心」内部。

---

## 3. 运行时体验边界

- **本地优先、首帧零阻塞**：打开「插件中心」「MCP」「Skills」首帧立即可见本地已装条目与缓存快照，不因等待远端索引遮罩本地列表；后台刷新失败仅以轻态文案提示离线缓存与上次同步时间。
- **配额按需加载**：[usage.rs](../../crates/desktop/src/ui/usage.rs) 仅在首次进入「用量与日志」或点击「刷新配额」时请求 `GET /api/v1/providers/quota`，严禁随 SSE 心跳或配置事件轮询上游额度接口。
- **插件隔离与降级**：社区插件视图外围保留 1px 轻边界与来源抬头；未知声明节点 `Node::Unknown` 局部降级为单行升级提示；单插件超时或崩溃隔离只在局部报错并提供重试，不阻塞其他页面。
- **远端 D5 与只读提示**：远端无头节点作用域下，「Agent 接入」与「Skills」页明示本机落盘仅在 `zenpie-agent` 执行并提供返回入口；未配置管理 Key 的只读推理节点隐藏写操作控件。

---

## 4. 代码实现索引

| 关注点 | 真源路径 |
| --- | --- |
| Token 色板、字号与尺寸 | [tokens.rs](../../crates/desktop/src/tokens.rs) |
| App Shell、导航与模板 | [shell.rs](../../crates/desktop/src/shell.rs)、[pages.rs](../../crates/desktop/src/pages.rs) |
| `desktop::ui` 渲染与页面 | [ui.rs](../../crates/desktop/src/ui.rs)、[crates/desktop/src/ui/](../../crates/desktop/src/ui/) |
| 矩阵、插件与联邦控制器 | [matrix.rs](../../crates/desktop/src/matrix.rs)、[plugins.rs](../../crates/desktop/src/plugins.rs)、[federation.rs](../../crates/desktop/src/federation.rs) |
| 声明式 UI 契约与测试 | [crates/zenpie-decl/](../../crates/zenpie-decl/)、[contract.rs](../../crates/zenpie-decl/tests/contract.rs) |
| 布局与防膨胀回归测试 | [layout.rs](../../crates/desktop/tests/layout.rs)、[manifest.rs](../../crates/zenpie-host/tests/manifest.rs) |
