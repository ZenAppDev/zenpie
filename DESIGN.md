# Design System: ZenPie

本文只记录代码与静态检查覆盖不了的 `crates/zenpie-desktop/` UI/UX 设计判断，冲突裁决见 [docs/guides/desktop-ui-workflow.md](docs/guides/desktop-ui-workflow.md)。

## 代码真源

- **Token 与主题（唯一数值真源）**：`crates/zenpie-desktop/src/tokens.rs`、`crates/zenpie-desktop/src/theme.rs`（对比度与动效边界见 `crates/zenpie-desktop/src/tokens/tests.rs`；输入占位符用满足 WCAG AA 的 `ink_3`）。
- **图标栈**：`crates/zenpie-desktop/src/icons.rs`、`scripts/sync-icons.mjs`（零手绘单色 `currentColor` 栈，由 `npm run icons:check` 与单元测试守门）。
- **组件与静态卫生**：`crates/zenpie-desktop/src/ui/components/`、`tests/deps/src/ui_hygiene.rs`。
- **天体仪**：`crates/zenpie-desktop/src/orrery/`、`crates/zenpie-desktop/src/ui/orrery_hero/`（已归档规格见 [docs/archive/orrery.md](docs/archive/orrery.md)）。
- **桌面 ADR**：[ADR-0008](docs/adr/0008-Generate-brand-assets-from-code-with-graphite-li.md)、[ADR-0016](docs/adr/0016-Keep-desktop-single-workbench-with-tray-close-an.md)、[ADR-0017](docs/adr/0017-Keep-desktop-on-gpui-kit-GPU-rendering-instead-o.md)、[ADR-0018](docs/adr/0018-Unify-desktop-and-gateway-into-single-zenpie-bin.md)（统一 `zenpie` 单二进制、单工作台与托盘生命周期）。

## 视觉北极星与克制法则

**天球和谐（Harmonia Mundi）：** 界面由沉稳工作台与上方运转的天体仪构成，像一台安静、高密度的精密仪器，只在真实事件发生时亮起。天体仪外不复制星环、点阵或光效，以有限刻度与一致组件维持统一感。

- **The One Spectacle Rule**：天体仪是全产品唯一表现性元素，其余页面不做第二处亮点或装饰动效。
- **The Real Event Rule**：每个会动、会亮的元素必须对应真实系统状态或事件，禁止假日志、假仪表与装饰数据。
- **The Subtraction Rule**：每个屏幕、组件和边框先问能否移除，能就移除。
- **The Self-Evident Rule**：靠布局、形态和状态自明用法；看不懂时改布局，不补副标题或解释文字（空状态和不支持原因除外）。
- **视觉红线**：禁止霓虹渐变、发光描边、glow、blur、毛玻璃、CRT/HUD/故障风、星空壁纸、框中框与卡片套卡片；天体仪核心由点云构成，禁止把 Logo 放进圆形底座或套自转环；实与虚衔接走半色调方点过渡，不用分隔线、阴影或模糊。
- **浮层零双框**：浮层使用 `overlay_shadows()` 时不得叠加 `.border_1()`，阴影已内置 `overlay_ring`。

## 色彩与状态语义

- **The Status-Only Color Rule**：无品牌强调色，主色为中性 `ink`；有彩色只表运行、警示、错误，绝不区分类型、分类或品牌。
- **The Object-Scoped Status Rule**：状态色只染在出问题的对象及其经过的路由上，周围节点保持中性。
- **The Second Cue Rule**：状态色必须配文字（如 `429`）、形状（空心、虚线、角点）或位置等非色彩线索。

## 信息架构、空间稳定与动线

- **The Agent-First Rule**：工作台以 Agent 为入口，模型页与能力页是为 Agent 服务的资源库，不为 MCP、Skills、CLI 单开顶层页签；禁止“工具 × Agent”二维勾选矩阵。
- **The Predictability & Fixed Position Rule**：可预测的规律运动（天体仪）在心智上是静的，跳位才是噪音。顶栏、页头、列位、操作槽与抽屉头尾固定；时有时无的状态点、标签和按钮必须预留槽位用透明度显隐，禁止行内插删文案挤动相邻元素；按钮换文案保持定宽；状态变化不重排列表；浮层与 Tooltip 在视口内自动翻转钳制。
- **溢出不推挤**：工具栏与列表条条目溢出用浮层 `BasePopover`（`open(presence.should_render())`）或水平 `ScrollEdgeFade`，禁止展开内联面板把下方列表向下挤动。
- **The Cursor Path Rule**：看到问题就地处理，一件事一处做完；可见按钮的操作在原位反馈结果，Toast 只用于键盘、命令面板或视野外结果。保留完整键盘路径：`↑↓` 选择、`Enter` 打开、`Esc` 按 **Topmost First** 逐层关闭并归还焦点；输入框聚焦画 `ink` 内描边（`crates/zenpie-desktop/src/ui/components/button_input.rs`）。
- **The Comparison Test & Drawer Zone Rule**：跨行比较的状态与单点操作放列表行（置于抽屉打开后仍可见的左侧）；单对象细节与需辨认操作放右侧抽屉（窄窗自适应见 `crates/zenpie-desktop/src/ui/components/motion.rs`、`crates/zenpie-desktop/src/ui/models.rs`）。列表行不放不可逆操作，不并排铺列表与详情；无额外细节不开抽屉。
- **The Last-Resort Truncation Rule**：省略号是最后手段：先简化符号化 → 消除共享前缀并永不截断精确数字（改紧凑单位） → 滚动区单侧渐隐（`crates/zenpie-desktop/src/ui/components/overflow_fade.rs`） → 仅溢出弹 Tooltip（同组 0ms 瞬切）。
- **The Tooltip Rule**：只补界面看不到的信息——纯图标按钮名、快捷键“名字（快捷键）”、截断原文、禁用原因、图形读数（逗号短句，不用 `/`）。带文字且无快捷键按钮不加 Tooltip；名词或“动词 + 对象”，一行无句号；规则、后果与关键状态不藏进 Tooltip。

## 页面原型、抽屉与组件映射

工作台为“Agent 侧栏 + 详情区”；其余页面归入四类原型：**对象列表页**（页头 → 页内输入条 → 分组标题 → 对象行）、**对象抽屉**（标题栏 → 概要键值 → 分区 → 底栏）、**设置面板**（分区标签 → 设置行）、**确认面板**（同步 Diff / 不可逆确认）。设计前先明确五件事：主要任务、对象、随手操作、空/加载/错误/离线/只读五态、键盘路径。

- **列表与页头**：同对象一页只占一行（**One Object, One Row**）；页头不放带计数按钮；分组标题右侧只写组态不放按钮；设置行立即生效无“保存”按钮，对象行不放 `Switch`。
- **对象抽屉顺序**：标题栏与最多 4 组概要键值下，分区按 `内容 → 配置 → 为哪些 Agent 服务 → 高级` 排列，空分区省略；底栏右侧放两次点击武装确认的不可逆操作（覆盖上游 `AlertDialog`），左侧仅武装后写影响范围。
- **The Silent Footer Rule**：页面与抽屉底部不放解释或安抚句子，承诺靠行为兑现。
- **One Concept, One Component**：同一概念全应用只用一个组件，工作台与能力页双向同步。

| 概念 | 组件实现 |
| --- | --- |
| 按钮与输入框 | `crates/zenpie-desktop/src/ui/components/button_input.rs` |
| 选中行（左侧 `2px` `ink` 竖条，覆盖上游禁边条条款）、设置行、计量竖条 | `crates/zenpie-desktop/src/ui/components/list_meter.rs` |
| 能力勾选框网格 | `crates/zenpie-desktop/src/ui/components/checkbox.rs` |
| Agent 条与游标刻度尺 | `crates/zenpie-desktop/src/ui/components/vernier_agent.rs` |
| 页头、顶部导航与下划线分段 | `crates/zenpie-desktop/src/ui/components/header_tabs.rs` |
| 抽屉、命令面板与提示条 | `crates/zenpie-desktop/src/ui/components/drawer_palette.rs` |

## 动效判断与可打断性

时长、曲线与浮层沿触发方向 `±6px → 0` 滑入（非角落缩放）以 `crates/zenpie-desktop/src/tokens.rs` 与 `crates/zenpie-desktop/src/ui/components/motion.rs` 为准。

1. **高频零延迟**：键盘高频操作与命令面板开关 `0ms` 瞬切，不给列表加装饰性交错延迟（stagger）。
2. **全程可打断**：过渡从当前实时呈现值平滑折返，动画期间不阻塞输入，点击即翻转状态。
3. **减少动态效果**：系统开启时位移与缩放改为直接切换，天体仪静止且不自动触发路由。

## 文案语气与交互边界

- **The Plain and Formal Rule**：直白、专业、正式的简体中文，术语保留英文，品牌写作 **ZenPie**。控件用对象名或“动词 + 对象”，同一概念全应用统一中文名（如“备用”“远程节点”）；状态与错误写事实（发生了什么、影响谁、接下来怎样）；空状态给原因与恢复动作（如“清除筛选”）；禁用口语、热词与拟人化语气。
- **统一判定与写盘边界**：兼容性仅由 `crates/zenpie-desktop/src/matrix.rs` 单处判定并给原因，不静默禁用或跳过；批量分配不预选；写本机 Agent 配置前必经内存暂存、Diff 预览与显式确认（见 [PRODUCT.md](PRODUCT.md) 与 ADR-0016）。
- **明确不采纳（HarnessKit 反范围）**：不做信任评分与审计页、扩展市场与套装、每日提示与卡片墙概览、彩色类型徽章。
