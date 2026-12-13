# ZenPie 桌面端界面与布局规范

> 定位：只记录代码与自动化检查表达不了的视觉层级、零黑话交互纪律、导航防膨胀约束与系统托盘行为；具体色板、字号、圆角和组件实现以代码为准。
> 配套文档：[01-architecture.md](01-architecture.md)、[03-plugin-abi.md](03-plugin-abi.md)、[08-multi-instance-federation.md](08-multi-instance-federation.md)、[09-mcp-hub.md](09-mcp-hub.md)、[10-skills-hub.md](10-skills-hub.md)、[11-persistence-and-caching.md](11-persistence-and-caching.md)。

---

## 1. 石墨中性视觉框架、主题与零空闲开销动效

ZenPie 桌面端启动即进入实时工作台，不设欢迎横幅或营销卡片，统一使用直白自然的日常中文文案（零内部架构黑话）。

### 1.1 色调层级与去噪纪律

- **中性石墨默认与工作表分离**：默认 `GraphiteLight`（深色系统对应 `GraphiteDark`，对齐 [ADR-0008](../adr/0008-Generate-brand-assets-from-code-with-graphite-li.md)），冷中性外层壳层包裹纯白抬升卡片画布；色值与同心圆角公式的真源是 [`crates/zenpie-desktop/src/tokens.rs`](../../crates/zenpie-desktop/src/tokens.rs)，本文件不复述。
- **扁平页内展开、拒绝三层弹窗叠弹窗**：多密钥、模型列表、备用路线、模型别名、接口格式兼容矩阵、全局规则编辑与发现黄页均在页内分段标签或可展开面板中完成，不叠加多层模态框。
- **清爽无滚动条与单屏呈现**：全局默认窗口尺寸（`1560×960`）与卡片网格遵循等高拉伸对齐，常用工作台页面（`总览`、`外观与字体`、`全局规则`、全展开侧栏与顶栏浮层）单屏完整容纳；所有可滚动区域均采用无可见滚动条轨道/滑块（`Scrollbar::Never`），保留滚轮/触控板/键盘自然滚动而不出现笨重滚动条。
- **色盲友好状态与单主操作**：错误与异常状态同时绑定语义柔和底色与明确图形符号（不单靠红绿圆点区分）；每个页面或抽屉最多保留 1 个主强调按钮，页面直接以 H1 开篇。

### 1.2 主题、字体按需下载与 `0.0%` 空闲动效

- **对比度由测试守门**：主题与强调色的任意组合都必须满足 WCAG AA，由 [`crates/zenpie-desktop/tests/layout.rs`](../../crates/zenpie-desktop/tests/layout.rs) 校验，加一套配色不需要改本文件。
- **精选字体与全局缩放**：6 套字体方案（检测系统已装字体，可一键下载开源字体到 `~/.zenpie/data/fonts/` 热加载生效）与 5 档文本缩放，清单真源是 [`crates/zenpie-desktop/src/tokens/fonts.rs`](../../crates/zenpie-desktop/src/tokens/fonts.rs) 的 `FontScheme::ALL`。数值列用 `tabular-nums`，等宽字体只用于路径、模型 ID、密钥掩码、接口地址、Diff 与日志。
- **布局绑定动效与零空闲占用**：基于纯 Rust CPU 即时模式渲染（`cpui`），分段标签采用临界阻尼弹簧过渡位置与宽度（首次挂载直接到位不飞入），右侧滑出详情面板与顶栏浮层在退场后彻底停止渲染并释放帧缓冲，加载骨架仅在首次拉取且列表为空时展示；**静止与悬停后绝不持续请求重绘帧，保持 `0.0%` 空闲 CPU/GPU 占用**，并完整遵循 `reduce_motion` 无障碍开关。

---

## 2. 全局主骨架、远程服务器切换与二级侧栏

### 2.1 常驻顶栏 `本机 ▾ / 远程服务器 ▾` 工作区切换器

- 顶栏固定高度，左侧常驻工作区切换胶囊（即使尚未添加远程服务器也始终可见）：
  - 本机模式显示 `● 本机 ▾`；展开浮层底部直接提供 **`+ 连接远程服务器…`**（支持一键粘贴 Docker 首启或 `zenpie key pair` 输出的 `zenpie://connect?...` 配对串，自动识别地址与管理密钥、测试连通性并保存至 `.zenpie/data/desktop-nodes.json` `0600` 文件，见 [ADR-0022](../adr/0022-Store-all-secrets-as-0600-files-under-zenpie-dat.md)）。
  - 切换到远程 Linux Docker 服务器后，顶栏切换为醒目的远程服务器胶囊并展示单行提示条与一键 **`切回本机`** 入口，直接管理该服务器的模型供应商、密钥、路由、插件、MCP 服务与运行日志；同时支持在 `Ctrl/Cmd + K` 命令面板直接粘贴 `zenpie://connect?...` 配对串。
- 顶栏右侧提供侧栏折叠切换、隐私掩码开关与快捷外观浮层；操作反馈以顶栏下方 3 秒自动收起的悬浮气泡提示（Bubble Toast）展示。

### 2.2 二级可折叠侧栏与防膨胀硬规则

侧栏在展开态与紧凑图标轨之间切换（支持 `Ctrl/Cmd + B` 及窄窗口自动收起），导航结构由 [`crates/zenpie-desktop/src/shell.rs`](../../crates/zenpie-desktop/src/shell.rs)、[`crates/zenpie-desktop/tests/layout.rs`](../../crates/zenpie-desktop/tests/layout.rs) 与 [`crates/zenpie-host/tests/manifest.rs`](../../crates/zenpie-host/tests/manifest.rs) 守卫。导航项由代码定义，本文件不复述侧栏树。

**防膨胀与零手调 API 红线**：

- 多例扩展插件（`provider`、`agent`、`tools`、`middleware`、`observer`）以及 `router`、`protocol` 严禁向一级侧栏插入菜单项。
- `MCP 服务` 与 `技能库` 页内统一提供 **`已添加与分配 | 发现黄页`** 顶栏切换、全宽二维按 AI 工具启用矩阵与**按能力严格隔离的粘贴导入**（`MCP 服务` 导入 HTTP/stdio `mcpServers` JSON 与 HTTP(S) URL，明文 HTTP 仅限回环 IP，`技能库` 仅导入 GitHub 仓库 / `npx skills add` 并提供「本机全局技能」扫描、一键挪入共管/复制与失效链接清理）；任何空状态严禁引导用户手敲 `curl` 或手调 `/api/v1/...`。

---

## 3. 系统托盘、自绘磨砂浮层与低内存驻留

实现真源见 [`crates/zenpie-desktop/src/tray.rs`](../../crates/zenpie-desktop/src/tray.rs) 与 [`crates/zenpie-desktop/src/tray_popover.rs`](../../crates/zenpie-desktop/src/tray_popover.rs)：

- **Windows / macOS 常驻托盘（零原生灰色菜单）**：左键打开零滚动快捷浮层，右键打开快捷菜单，两层浮层都由 CPUI 按当前主题自绘，点击外部或按 `Esc` 收起；尺寸真源见 [`crates/zenpie-desktop/src/tray_popover.rs`](../../crates/zenpie-desktop/src/tray_popover.rs)。
- **清晰区分两种退出**：右键菜单明确区分 **`仅退出界面（保持本地服务运行）`** 与 **`全部退出（含本地服务）`**。
- **关闭到托盘低内存回收与静默自启**：默认关闭主窗口时销毁窗口并脱离 GPU/VSync 进入低内存驻留，保持后台 `zenpie serve` 运行；登录自启传入 `--gui --minimized` 静默驻留托盘（[`crates/zenpie-desktop/src/win_install.rs`](../../crates/zenpie-desktop/src/win_install.rs)）。

---

## 4. 运行时体验边界

- **本地优先首帧零阻塞**：打开「插件管理」「MCP 服务」「技能库」首帧直接渲染本地已装资产与缓存快照，后台刷新不遮罩已有列表。
- **额度按需与短缓存查询**：进入「用量与额度」或启动后按 1 分钟冷却缓存刷新 `GET /api/v1/providers/quota`（页面切换直接展示已有缓存不闪烁），用户点击「刷新额度」时立即强制拉取。
- **远程服务器作用域边界**：切换到远程服务器工作区时，仅在本机执行的页面（`AI 工具`、本机 `技能库`）清晰说明原因并提供一键将本机 AI 工具接入该远程服务器的快捷入口；仅配置了 AI 调用密钥而无管理密钥的服务器自动以只读模式展示。

