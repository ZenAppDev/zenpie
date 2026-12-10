# zenpie 桌面端界面与布局纪律

> 定位：只记录代码与测试无法覆盖的视觉、交互工艺、导航防膨胀和系统托盘边界；具体色板、字号、尺寸和组件实现以代码为准。
> 配套文档：[01-architecture.md](01-architecture.md)、[03-plugin-abi.md](03-plugin-abi.md)、[discovery.rs](../../crates/zenpie-host/src/discovery.rs)、[08-multi-instance-federation.md](08-multi-instance-federation.md)、[09-mcp-hub.md](09-mcp-hub.md)、[10-skills-hub.md](10-skills-hub.md)、[11-persistence-and-caching.md](11-persistence-and-caching.md)。

## 1. Google Material 3 视觉框架与主题引擎

zenpie 桌面端采用 **Google Material 3 / Workspace 色调框架**：启动即进入实时工作区，不做欢迎横幅，以低噪色阶层级、充足留白、清晰排版和零术语日常中文文案承载高信息密度。

### 1.1 色调层级与去噪

- **壳层与工作表分离**：外层着色壳层（`surface_shell`）包裹 `16px` 圆角抬升主工作区工作表（`surface_canvas`），内容区最大宽度 `1200px`（常量真源见 [tokens.rs](../../crates/zenpie-desktop/src/tokens.rs)）。
- **禁止卡片套卡片**：用色阶容器（`surface_container`）、纵向留白与 `1px` 色调分隔线分区，不在边框卡片内再嵌套边框卡片。
- **不放静态装饰胶囊**：卡片与列表不堆静态分类徽章；圆角胶囊只留给可交互控件和真实运行状态。
- **单主操作与直白中文**：每个页面或抽屉最多 1 个主强调按钮；导航、顶栏、命令面板、设置页与托盘统一使用零术语日常中文文案，页面直接以 H1 开篇，标题上方不加眉标（eyebrow）或装饰编号。

### 1.2 六套主题、动态强调色与排版动效

- **6 套预设主题 × 7 种强调色**：内置实体双色 `GoogleLight`（纯净浅色，默认）/ `GoogleDark`（炭墨深色）、系统磨砂 `FrostedLight`（磨砂冰白，Windows 11 Mica / macOS 模糊）/ `FrostedObsidian`（磨砂黑曜，Windows 11 MicaAlt / macOS 模糊）、半透明渐变 `AuroraGlass`（极光渐变）/ `MistGradient`（晨雾渐变），配合 `AppearanceMode`（跟随系统 / 浅色 / 深色）与 7 种 Material 3 强调色（`GoogleBlue`、`Indigo`、`Teal`、`Emerald`、`Amber`、`Rose`、`Graphite`）。
- **WCAG AA 对比度不变量**：全量主题 × 强调色组合均由 [layout.rs](../../crates/zenpie-desktop/tests/layout.rs) 验证主正文对比度 `> 12:1`，次正文、强调文字、主按钮与激活导航胶囊 `>= 4.5:1`。
- **字体与 `90–125%` 缩放**：支持 UI 无衬线与等宽字体选择器及 5 档文本缩放（`90% / 100% / 110% / 115% / 125%`，通过 `rem` 基准全局联动并支持 `Ctrl/Cmd + / - / 0`）；偏好以 `schema_version = 1` 持久化于 `~/.zenpie/config/desktop.json`（[prefs.rs](../../crates/zenpie-desktop/src/prefs.rs)）。等宽字体仅用于路径、模型 ID、API Key 掩码、端点、Diff 与日志；计数、延迟、额度与 Token 数值开启 `tabular-nums`；英文标签用句首大写，非代码正文不低于 13px。
- **克制动效（`ui::motion`）**：[ui.rs](../../crates/zenpie-desktop/src/ui.rs) 将二级导航展开（`150ms`）、页面切入（`160ms`）、浮层弹出（`170ms`）、侧栏宽度过渡（`180ms`）与抽屉滑入（`190ms`）统一收敛在 `150–220ms` 无回弹 `m3_ease_out` 缓动内，全部遵循 `reduce_motion` 偏好开关；列表与 Diff 滚动保持原生即时响应。

---

## 2. 全局主骨架与二级可折叠导航

窗口断点、三平台标题栏与页面模板映射见 [shell.rs](../../crates/zenpie-desktop/src/shell.rs)、[tokens.rs](../../crates/zenpie-desktop/src/tokens.rs) 与 [layout.rs](../../crates/zenpie-desktop/tests/layout.rs)。

### 2.1 顶栏与远端作用域提示

- 顶栏固定 `46px` 高，提供侧栏折叠切换、隐私掩码开关（隐藏账号与凭据片段）和快捷外观浮层；单节点运行时左侧仅显示本地实例，配置 2 个及以上节点后升级为「联邦视图 + 按本机 / 内网 / 远端分组下钻」双态选择器。
- 切入非本机节点后，右侧常驻单行远端作用域提示（标明节点名与安全域）并提供返回联邦视图入口；远端作用域下的确认、更新与回滚弹窗顶部必须打印目标节点名、安全域、`instance_id` 与管理面 URL。

### 2.2 零手调 API 空状态

日常高频配置（供应商 `KeyPool`、路由、MCP、技能库、AI 工具同步）必须在原生表单与抽屉中完成闭环；任何空状态或配置页严禁提示用户手动调用 `POST /api/v1/...` 或命令行。

### 2.3 二级可折叠侧栏与防膨胀规则

侧栏在 `228px` 展开态与 `64px` 图标轨之间切换（窗口 `< 1080px` 自动收起，支持 `Ctrl/Cmd + B` 切换）；选中项使用全圆角胶囊（full-pill），二级子项缩进并配 `1px` 纵向色调引导线。导航树由 [shell.rs](../../crates/zenpie-desktop/src/shell.rs)、[layout.rs](../../crates/zenpie-desktop/tests/layout.rs) 与 [manifest.rs](../../crates/zenpie-host/tests/manifest.rs) 守卫：

1. **顶部固定**：`总览`。
2. **工作台**：`AI 工具` 与动态折叠组 `工具与技能`（包含 `MCP 工具`、`技能库` 及已激活的社区独占能力插件）。
3. **模型与服务（折叠组）**：`模型供应商`、`路由与限制`、`本地网关与密钥`。
4. **使用情况（折叠组）**：`用量与额度`、`请求记录`、`运行日志`。
5. **扩展**：`插件管理`（聚合全部 / 模型源 / AI 工具 / 请求处理 / 数据统计 / 插件市场 6 个标签页）。
6. **底部固定**：`设置` 折叠组（`外观与字体` / `网络与代理` / `常规与托盘` / `多设备同步` / `存储与更新`）与可点击复制的本地服务状态胶囊（如 `本地服务运行中 · :3625`）。

**按需启用与严格隐藏约束**：

- 全新安装默认关闭内置 MCP 与技能库（`mcp_enabled = false`、`skills_enabled = false`），侧栏保持清爽不出现空壳入口；当存在旧数据迁移、安装外部 `mcp` / `skills` 独占插件，或在「插件管理」/「设置 -> 常规与托盘」一键开启时自动启用。
- `mcp_enabled` 或 `skills_enabled` 关闭时严格隐藏对应子项；无任何启用能力时整组隐藏 `工具与技能` 父级（同时隐藏托盘浮层中的 `工具与技能` 标签页）。WebSearch 作为 MCP 工具归入 `MCP 工具`，不单设侧栏入口。
- 多例插件（`provider.*`、`agent.*`、`middleware.*`、`observer.*`）及 `router` 扩展不允许向侧栏新增独立菜单，统一收敛在固定工作区或「插件管理」内部。

---

## 3. 系统托盘与磨砂浮层

托盘锚点计算、关闭策略与双浮层渲染实现于 [tray.rs](../../crates/zenpie-desktop/src/tray.rs) 与 [tray_popover.rs](../../crates/zenpie-desktop/src/tray_popover.rs)。

- **Windows / macOS 常驻托盘（无原生 `muda` 菜单）**：Windows 与 macOS 仅依赖 `tray-icon` 承载托盘图标事件，所有交互浮层由 GPUI 按当前主题色板自绘磨砂渲染，不引入原生灰色 OS 菜单；Linux 保持零托盘依赖与关闭主窗口即退出的原有行为。
- **左键 `440px` 磨砂迷你浮层（`TrayPopoverView`）**：固定宽 `440px`、自适应高 `340–500px`、`16px` 圆角、原生模糊背景与 `170ms` 入场动效，失焦或按 `Esc` 收起。`打开主窗口` 按钮按托盘停靠边就近放置（macOS 顶部菜单栏置于顶栏，Windows 底部任务栏置于底栏）；内含 3–4 个日常中文胶囊标签页：`AI 工具`、`用量`、`本地服务`，以及仅在 MCP 或技能库启用时显示的 `工具与技能`。
- **右键 `248px` 磨砂快捷菜单（`TrayMenuView`）**：固定宽 `248px`、高 `220–340px`、`14px` 圆角自绘 GPUI 磨砂菜单，提供打开主窗口、本地服务暂停/恢复、复制服务地址、检查更新与双退出选项：`仅退出界面（保持本地服务运行）` 与 `全部退出（含本地服务）`。
- **关闭入托盘与静默自启**：Windows 与 macOS 默认开启 `close_to_tray`，关闭主窗口隐藏到托盘并保持 `zenpie serve` 与 SSE 运行（`--demo`、`--exit-after-ms` 与显式退出除外）；登录自启默认附带 `--gui --minimized` 静默驻留托盘（[win_install.rs](../../crates/zenpie-desktop/src/win_install.rs)）。

---

## 4. 运行时体验边界

- **本地优先、首帧零阻塞**：打开「插件管理」「MCP 工具」「技能库」首帧立即可见本地已装条目与缓存快照，不因等待远端索引遮罩本地列表；后台刷新失败仅轻态提示离线缓存与上次同步时间。
- **配额按需加载**：[usage.rs](../../crates/zenpie-desktop/src/ui/usage.rs) 仅在首次进入「用量与额度」、点击手动刷新或托盘浮层主动刷新时请求 `GET /api/v1/providers/quota`，严禁随 SSE 心跳或配置事件轮询上游额度接口。
- **插件隔离与降级**：社区插件视图外围保留 `1px` 轻边界与来源抬头；未知声明节点 `DeclNode::Unknown` 与未知配置字段 `FieldKind::Unknown` 局部降级为单行提示；单插件超时或崩溃仅在局部报错并提供重试。
- **远端无头节点与只读提示**：远端无头节点作用域下，「AI 工具」与「技能库」页明示本机落盘仅在 `zenpie-agent` 执行并提供返回入口；未配置管理 Key 的只读推理节点隐藏写操作控件。

---

## 5. 代码实现索引

| 关注点 | 真源路径 |
| --- | --- |
| Material 3 主题、强调色、字号与尺寸 | [tokens.rs](../../crates/zenpie-desktop/src/tokens.rs) |
| 桌面外观、字体、缩放与托盘偏好持久化 | [prefs.rs](../../crates/zenpie-desktop/src/prefs.rs) |
| 二级折叠导航、按需显隐与页面模板 | [shell.rs](../../crates/zenpie-desktop/src/shell.rs)、[pages.rs](../../crates/zenpie-desktop/src/pages.rs) |
| `zenpie_desktop::ui` 主壳层、动效与页面渲染 | [ui.rs](../../crates/zenpie-desktop/src/ui.rs)、[crates/zenpie-desktop/src/ui/](../../crates/zenpie-desktop/src/ui/) |
| 系统托盘状态、磨砂双浮层与 Windows 自安装 | [tray.rs](../../crates/zenpie-desktop/src/tray.rs)、[tray_popover.rs](../../crates/zenpie-desktop/src/tray_popover.rs)、[win_install.rs](../../crates/zenpie-desktop/src/win_install.rs) |
| 矩阵、插件与联邦控制器 | [matrix.rs](../../crates/zenpie-desktop/src/matrix.rs)、[plugins.rs](../../crates/zenpie-desktop/src/plugins.rs)、[federation.rs](../../crates/zenpie-desktop/src/federation.rs) |
| 声明式 UI 契约与测试 | [crates/zenpie-decl/](../../crates/zenpie-decl/)、[contract.rs](../../crates/zenpie-decl/tests/contract.rs) |
| WCAG 对比度、布局与防膨胀回归测试 | [layout.rs](../../crates/zenpie-desktop/tests/layout.rs)、[manifest.rs](../../crates/zenpie-host/tests/manifest.rs) |
