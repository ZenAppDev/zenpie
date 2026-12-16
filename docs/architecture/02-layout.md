# 桌面端界面规则

## 这篇讲什么

这篇只写代码表达不了的界面规则：页面怎么摆、操作放在哪里、连着远程服务器时哪些页面不能用。颜色、字号、尺寸和组件的写法都在代码里。写界面或者改导航的人先读这篇，再看 [`crates/zenpie-desktop/src/`](../../crates/zenpie-desktop/src/) 下的实现文件。

桌面端一打开就是工作台，没有欢迎页，也不放营销卡片。界面上的文字用日常说法，不出现内部叫法。每页直接从标题开始，主操作只有一个。下面几节逐条说清楚。

## 默认外观与主题

默认外观是石墨浅色，系统是深色模式时用石墨深色。界面分两层：外层是冷色调的壳，里面是白色的抬起工作区。为什么默认这样，见 [ADR-0008](../adr/0008-Generate-brand-assets-from-code-with-graphite-li.md)。颜色值、圆角公式和主题清单定义在 [`crates/zenpie-desktop/src/tokens.rs`](../../crates/zenpie-desktop/src/tokens.rs) 里。

主题和强调色任意组合，都必须满足对比度要求。这条由测试 [`crates/zenpie-desktop/tests/layout.rs`](../../crates/zenpie-desktop/tests/layout.rs) 检查，所以加一套配色不用改这篇文档。

字体方案和缩放档位的清单在 [`crates/zenpie-desktop/src/tokens/fonts.rs`](../../crates/zenpie-desktop/src/tokens/fonts.rs) 里。数字列用等宽数字对齐。等宽字体只用在路径、模型名、密钥掩码、接口地址、修改对照和日志上，因为只有这些地方需要逐字对齐。在 100%–125% 字号缩放下，表单、协议兼容矩阵、托盘底部栏和 `580px` 请求详情抽屉（[`crates/zenpie-desktop/src/ui/usage/trace_drawer.rs`](../../crates/zenpie-desktop/src/ui/usage/trace_drawer.rs)）必须自适应换行而不裁切正文，超长等宽标识用悬浮提示补全。

错误状态不只靠颜色区分。每个错误同时有柔和的底色和明确的图形符号，色弱用户也认得出来。

动效跟着内容走，不为了动而动。页面静止或者鼠标停住时不持续重绘。面板退场后停止渲染。加载骨架只在第一次拉取、而且列表完全为空时出现，列表里已经有内容时不闪骨架。具体过渡方式以 [`crates/zenpie-desktop/src/ui/motion.rs`](../../crates/zenpie-desktop/src/ui/motion.rs) 为准。

所有会滚动的区域都不显示可见的滚动条，鼠标滚轮、触控板和键盘照常滚动。实现见 [`crates/zenpie-desktop/src/ui/components.rs`](../../crates/zenpie-desktop/src/ui/components.rs)。

## 每页只有一个主操作

每个页面最多有一个主强调按钮，页面直接以标题开头。

多密钥、模型列表、备用路线、模型别名、全局规则编辑、「服务与密钥」三标签工作区（`密钥与访问规则`、整合了统一端点与 4×4 协议兼容矩阵的 `快速接入代码`、集中管理请求处理顺序与统计插件的 `请求处理与统计`，见 [`crates/zenpie-desktop/src/ui/settings/gateway.rs`](../../crates/zenpie-desktop/src/ui/settings/gateway.rs)）、「设置 → 备份与同步」（[`crates/zenpie-desktop/src/ui/settings/sync.rs`](../../crates/zenpie-desktop/src/ui/settings/sync.rs)）与独立拆分的「设置 → 远程服务器」（[`crates/zenpie-desktop/src/ui/settings/remote_peers.rs`](../../crates/zenpie-desktop/src/ui/settings/remote_peers.rs)），以及「设置 → 网络与代理」里的「系统功能 / 模型供应商 / AI 工具」三标签分流面板（[`crates/zenpie-desktop/src/ui/settings/network_routing.rs`](../../crates/zenpie-desktop/src/ui/settings/network_routing.rs)，界面隐藏内部插件 ID），这些操作都在页面内用分段标签、页内浮动抽屉或可展开面板完成。不允许弹窗套弹窗，更不允许三层弹窗叠在一起。在页内展开的好处是退一步就能看见上下文，关掉面板也不会丢当前页面。

## 侧栏不随插件数量变长

侧栏分两级，可以折叠成只剩图标。导航项由代码定义，见 [`crates/zenpie-desktop/src/shell.rs`](../../crates/zenpie-desktop/src/shell.rs)。其中「AI 工具」作为二级折叠组展开为「工具配置」（按工具独立配置的主从双栏）与「默认策略」（全局上下文限制、默认联网搜索方式与默认接入策略的唯一入口，「设置 → 系统与常规」不再重复放置联网搜索卡片）；侧栏展开时页内不重复绘制二级标签，折叠为图标栏时才在页头自动提供切换条，见 [`crates/zenpie-desktop/src/ui/agents.rs`](../../crates/zenpie-desktop/src/ui/agents.rs)。

下面这条规则没有例外：这些插件不许往一级侧栏加菜单项。

- 扩展插件：模型供应商、AI 工具适配、实用工具、请求处理、用量统计。
- 核心组件里的 `router`、`protocol`，以及在插件管理中归入核心组件分类的模型目录插件（`catalog` / `*-model-catalog`）。

理由很直接：这些插件可以装很多个。装一个加一项，侧栏很快就看不到头。所以它们只能出现在固定页面的配置、动作和状态区域里。

这条规则由测试检查。插件清单的校验在 [`crates/zenpie-host/tests/manifest.rs`](../../crates/zenpie-host/tests/manifest.rs) 的 `multi_slot_plugin_cannot_enter_capability_sidebar`，插件想声明进侧栏会被拒绝。侧栏结构本身的检查在 [`crates/zenpie-desktop/tests/layout.rs`](../../crates/zenpie-desktop/tests/layout.rs) 里。

「MCPs」和「技能库」两页里的分配表、发现页和导入方式，见 [07-mcp-hub.md](07-mcp-hub.md) 和 [08-skills-hub.md](08-skills-hub.md)。

## 顶栏：本机与远程服务器切换

顶栏左侧固定有一个工作区切换器。一台远程服务器都没加的时候，它也一直显示。

在本机工作时，切换器上写着「本机」。展开浮层，底部直接给「+ 连接远程服务器…」。把配对链接粘进去就能连上。链接自带地址和管理密钥，粘贴后自动识别、测试连通性并保存。保存格式见 [ADR-0022](../adr/0022-Store-all-secrets-as-0600-files-under-zenpie-dat.md)。

切到远程服务器之后，顶栏换成醒目的远程模式，展示当前工作区实例状态与版本号，下面显示一行提示并给一键「切回本机」。在远程模式下，你直接管理那台服务器的模型供应商、密钥、路由、插件、MCPs（仅限 HTTP / SSE 远程服务与 OAuth，自动拦截本机命令行 `stdio`）、远程技能库和运行日志，且绝不触碰本机 AI 工具配置。命令面板里也能直接粘贴配对链接，不必先打开切换器。

顶栏右侧有侧栏折叠、隐私掩码和快捷外观入口；更新包就绪时还会显示「重启以更新」胶囊按钮（不附加悬浮提示，避免与提示气泡重复），点击直接重启应用更新。操作完成后的反馈是顶栏下方一个会自己收起的气泡提示，不挡住页面。

## 托盘与两种退出

关闭主窗口不等于退出程序。窗口关掉后程序留在系统托盘，本地服务继续运行，AI 工具照常调用。托盘浮层和右键菜单都由界面自己绘制，点击外部或者按 `Esc` 收起。浮层里的 AI 工具状态结合本机已同步配置与网关实时流量刷新，底部操作栏在放大字号下不裁切文字。实现见 [`crates/zenpie-desktop/src/tray.rs`](../../crates/zenpie-desktop/src/tray.rs)、[`crates/zenpie-desktop/src/tray/worker.rs`](../../crates/zenpie-desktop/src/tray/worker.rs)、[`crates/zenpie-desktop/src/tray_popover/chrome.rs`](../../crates/zenpie-desktop/src/tray_popover/chrome.rs) 和 [`crates/zenpie-desktop/src/tray_popover/menu.rs`](../../crates/zenpie-desktop/src/tray_popover/menu.rs)。

退出分两种，菜单里必须区分清楚。一个是「仅退出界面」，旁边的小字是「保持本地服务在后台运行」：只关界面，本地服务继续跑，本机 AI 工具不受影响。另一个是「全部退出（含本地服务）」：停止本地服务并完全退出。文案以 [`crates/zenpie-desktop/src/tray_popover/menu.rs`](../../crates/zenpie-desktop/src/tray_popover/menu.rs) 为准。

开机自启时程序静默留在托盘，不弹主窗口。

## 先显示本地内容，再后台刷新

打开「插件管理」「MCPs」「技能库」时，第一帧先显示本地已有的内容和缓存快照，不等网络返回。后台刷新完了再更新列表，刷新过程中不遮住已有列表，也不闪白。

额度查询同理。各供应商的套餐额度与账户余额统一在「用量与额度」页（[`crates/zenpie-desktop/src/ui/usage/overview/quota_cards.rs`](../../crates/zenpie-desktop/src/ui/usage/overview/quota_cards.rs)）和系统托盘浮窗展示，不在「模型供应商」页重复展示；启用用量统计插件后同时以紧凑指标条和响应式小卡片汇总（指标附注按完整短语分块流式换行，不把数字和标签拆断），打开页面先显示已有缓存，点「刷新额度」才强制拉取最新值。未启用用量统计插件时，「用量与额度」保留简洁的安装引导，不展示空白图表。本地存储占用拆分、一键清理缓存与清理日志归入「设置 → 日志与存储」。

## 连着远程服务器时哪些页面只能在本机用

切到远程服务器工作区后，有些页面只能在本机用。界面上会写清原因，并给出接入入口。

- 「AI 工具」（含「工具配置」与「默认策略」）与本机「全局规则」主要服务本机工作区；连着远程服务器时，「AI 工具」会锁住本机配置文件写入并说明原因，并提供把本机 AI 工具接到该远程服务器的入口。
- 「MCPs」与「技能库」在远程工作区均可直接管理当前远程服务器的受管条目（MCP 拦截本机 `stdio`；技能库在本地完成市场检索与安全审阅后直接安装、预览 `SKILL.md`、调整分配或删除远程技能，且不修改任何本机 AI 工具配置）。

另一类情况是权限不足。一台服务器只配了 AI 调用密钥、没有管理密钥时，只能以只读模式展示：可以调用模型，不能改它的配置。这台服务器在界面上显示为「仅调用（只读）」，改配置时会提示未填写管理密钥，见 [`crates/zenpie-desktop/src/federation.rs`](../../crates/zenpie-desktop/src/federation.rs) 的 `ReadOnlyNode`。
