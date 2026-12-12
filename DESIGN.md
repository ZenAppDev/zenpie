---
name: ZenPie
description: 本机 Agent 的接入中心。一块沉稳的工作台，上方一台安静运转的天体仪。
colors:
  bench: "#FAFAFA"
  slab: "#FFFFFF"
  cosmos: "#F4F4F5"
  hover: "rgba(0, 0, 0, 0.036)"
  pressed: "rgba(0, 0, 0, 0.068)"
  scrim: "rgba(0, 0, 0, 0.28)"
  line: "#EAEAEA"
  line-strong: "#D4D4D4"
  ink: "#171717"
  ink-2: "#525252"
  ink-3: "#737373"
  ink-4: "#A3A3A3"
  ink-inv: "#FFFFFF"
  live: "#2F9E82"
  live-fg: "#1F6F5B"
  live-soft: "rgba(47, 158, 130, 0.15)"
  warn: "#C5893B"
  warn-fg: "#946017"
  warn-soft: "rgba(197, 137, 59, 0.10)"
  warn-line: "rgba(197, 137, 59, 0.28)"
  err: "#CF6666"
  err-fg: "#9A3F3F"
  err-soft: "rgba(207, 102, 102, 0.09)"
  err-line: "rgba(207, 102, 102, 0.28)"
  diff-add-fg: "#1F6F5B"
  diff-add-bg: "rgba(47, 158, 130, 0.065)"
  diff-del-fg: "#9A3F3F"
  diff-del-bg: "rgba(207, 102, 102, 0.065)"
  bench-dark: "#0A0A0B"
  slab-dark: "#111113"
  cosmos-dark: "#040406"
  hover-dark: "rgba(255, 255, 255, 0.045)"
  pressed-dark: "rgba(255, 255, 255, 0.085)"
  scrim-dark: "rgba(0, 0, 0, 0.45)"
  line-dark: "#1C1C1F"
  line-strong-dark: "#2C2C30"
  ink-dark: "#EDEDED"
  ink-2-dark: "#A1A1A6"
  ink-3-dark: "#7E7E84"
  ink-4-dark: "#4A4A4F"
  ink-inv-dark: "#0A0A0B"
  live-dark: "#4CC3A2"
  live-fg-dark: "#4CC3A2"
  live-soft-dark: "rgba(76, 195, 162, 0.16)"
  warn-dark: "#DCA65C"
  warn-fg-dark: "#DCA65C"
  warn-soft-dark: "rgba(220, 166, 92, 0.12)"
  warn-line-dark: "rgba(220, 166, 92, 0.28)"
  err-dark: "#DF7E7E"
  err-fg-dark: "#DF7E7E"
  err-soft-dark: "rgba(223, 126, 126, 0.11)"
  err-line-dark: "rgba(223, 126, 126, 0.28)"
  diff-add-fg-dark: "#7DD8BE"
  diff-add-bg-dark: "rgba(76, 195, 162, 0.075)"
  diff-del-fg-dark: "#E99D9D"
  diff-del-bg-dark: "rgba(223, 126, 126, 0.075)"
typography:
  readout-hero:
    fontFamily: "Geist Pixel Square, Geist Mono, monospace"
    fontSize: "32px"
    fontWeight: 400
    lineHeight: 1
    letterSpacing: "0em"
  readout:
    fontFamily: "Geist Pixel Square, Geist Mono, monospace"
    fontSize: "24px"
    fontWeight: 400
    lineHeight: 1
    letterSpacing: "0em"
  title:
    fontFamily: "Geist, system-ui, sans-serif"
    fontSize: "18px"
    fontWeight: 600
    lineHeight: 1.2
    letterSpacing: "-0.025em"
  headline:
    fontFamily: "Geist, system-ui, sans-serif"
    fontSize: "15px"
    fontWeight: 500
    lineHeight: 1.3
  name:
    fontFamily: "Geist, system-ui, sans-serif"
    fontSize: "13px"
    fontWeight: 500
    lineHeight: 1.45
    letterSpacing: "-0.01em"
  body:
    fontFamily: "Geist, system-ui, sans-serif"
    fontSize: "13px"
    fontWeight: 400
    lineHeight: 1.45
  control:
    fontFamily: "Geist, system-ui, sans-serif"
    fontSize: "12px"
    fontWeight: 500
    lineHeight: 1.4
  label:
    fontFamily: "Geist, system-ui, sans-serif"
    fontSize: "11px"
    fontWeight: 400
    lineHeight: 1.4
  mono:
    fontFamily: "Geist Mono, ui-monospace, monospace"
    fontSize: "12px"
    fontWeight: 400
    lineHeight: 1.4
rounded:
  px: "1px"
  xs: "2px"
  sm: "4px"
  md: "6px"
  lg: "8px"
  window: "12px"
  full: "9999px"
spacing:
  xxs: "2px"
  xs: "4px"
  sm: "8px"
  md: "12px"
  lg: "16px"
  xl: "24px"
  xxl: "32px"
components:
  button:
    backgroundColor: "{colors.slab}"
    textColor: "{colors.ink}"
    typography: "{typography.control}"
    rounded: "{rounded.md}"
    padding: "0 12px"
    height: "28px"
  button-hover:
    backgroundColor: "{colors.hover}"
  button-primary:
    backgroundColor: "{colors.ink}"
    textColor: "{colors.ink-inv}"
    typography: "{typography.control}"
    rounded: "{rounded.md}"
    padding: "0 12px"
    height: "28px"
  button-ghost:
    backgroundColor: "transparent"
    textColor: "{colors.ink-2}"
    typography: "{typography.control}"
    rounded: "{rounded.md}"
    padding: "0 12px"
    height: "28px"
  button-danger:
    backgroundColor: "{colors.err-soft}"
    textColor: "{colors.err-fg}"
    typography: "{typography.control}"
    rounded: "{rounded.md}"
    padding: "0 12px"
    height: "28px"
  button-small:
    typography: "{typography.control}"
    rounded: "{rounded.md}"
    padding: "0 8px"
    height: "24px"
  icon-button:
    backgroundColor: "transparent"
    textColor: "{colors.ink-2}"
    rounded: "{rounded.md}"
    size: "28px"
  input:
    backgroundColor: "{colors.slab}"
    textColor: "{colors.ink}"
    typography: "{typography.control}"
    rounded: "{rounded.md}"
    padding: "0 8px"
    height: "28px"
  input-small:
    height: "24px"
  topbar:
    backgroundColor: "{colors.bench}"
    padding: "0 16px"
    height: "44px"
  nav-tab:
    textColor: "{colors.ink-3}"
    typography: "{typography.name}"
    padding: "0 16px"
    height: "44px"
  nav-tab-active:
    textColor: "{colors.ink}"
  segmented-underline:
    textColor: "{colors.ink-3}"
    typography: "{typography.control}"
  segmented-underline-active:
    textColor: "{colors.ink}"
  page-head:
    backgroundColor: "{colors.slab}"
    padding: "0 24px"
    height: "86px"
  list-row:
    backgroundColor: "{colors.bench}"
    textColor: "{colors.ink-2}"
    typography: "{typography.name}"
    padding: "0 24px"
    height: "56px"
  list-row-selected:
    backgroundColor: "{colors.slab}"
    textColor: "{colors.ink}"
  grid-cell:
    backgroundColor: "{colors.bench}"
    textColor: "{colors.ink-3}"
    typography: "{typography.name}"
    padding: "0 24px"
    height: "48px"
  dense-row:
    textColor: "{colors.ink-2}"
    typography: "{typography.control}"
    padding: "8px 24px"
    height: "40px"
  checkbox:
    backgroundColor: "transparent"
    rounded: "{rounded.sm}"
    size: "12px"
  checkbox-checked:
    backgroundColor: "{colors.ink}"
    textColor: "{colors.ink-inv}"
  meter-segment:
    backgroundColor: "{colors.ink-2}"
    rounded: "{rounded.px}"
    width: "4px"
    height: "12px"
  meter-segment-large:
    backgroundColor: "{colors.ink}"
    rounded: "{rounded.xs}"
    width: "8px"
    height: "16px"
  drawer:
    backgroundColor: "{colors.slab}"
    padding: "16px 24px"
    width: "468px"
  popover:
    backgroundColor: "{colors.slab}"
    rounded: "{rounded.lg}"
    padding: "12px"
    width: "280px"
  command-palette:
    backgroundColor: "{colors.slab}"
    rounded: "{rounded.lg}"
    width: "480px"
  command-item:
    textColor: "{colors.ink-2}"
    typography: "{typography.name}"
    rounded: "{rounded.sm}"
    padding: "0 12px"
    height: "36px"
  toast:
    backgroundColor: "{colors.ink}"
    textColor: "{colors.ink-inv}"
    typography: "{typography.control}"
    rounded: "{rounded.md}"
    padding: "0 12px"
    height: "28px"
---

# Design System: ZenPie

本文是 ZenPie 桌面端 UI/UX 的全局规范，设计和实现 `crates/zenpie-desktop/` 的界面时以本文为准，冲突裁决顺序见 [docs/guides/desktop-ui-workflow.md](docs/guides/desktop-ui-workflow.md)。文件头部的 YAML 是 token 的唯一数值来源，正文说明在哪里用、为什么这样用。天体仪的完整规格见 [docs/specs/orrery.md](docs/specs/orrery.md)。

状态：已定稿，作为桌面端完整形态基线。顶栏左侧设工作台、模型、能力、插件四个顶级业务页签，顶栏右侧运行状态胶囊承载全画布运行控制台（请求记录与运行日志）；原型中偏离刻度的数值已按本文归并（见 Layout 末尾的对照表），实现时以本文为准，不照抄原型。

## Overview

**Creative North Star: "天球和谐（Harmonia Mundi）"**

ZenPie 的界面由两部分组成：一块沉稳的工作台，和工作台上方一台正在运转的天体仪。工作台承担全部高频操作；天体仪用真实的路由状态驱动，是产品唯一的表现性元素。名字取自开普勒的《世界的和谐》：他在寻找行星运动中的音乐比例时发现了第三定律。ZenPie 想表达的正是这件事：让许多 Agent、模型和工具按少数几条规律协调运转。

天球和谐重在神，不在形。天体仪里，它体现为 1:2:4 的共振周期、开普勒半径和黄金角排布，这些推导写在天体仪规格里。天体仪之外的页面不复制星环、点阵或光效，和谐体现为有限的刻度和一致的系统：间距只取 4px 网格上的七档，字号只取九个角色，一个概念在所有页面只用一个组件，状态直接体现在组件形态上。用户不看标题也知道这是同一个产品。

界面密度偏高，面向每天打开很多次的开发者。中性色占绝大部分画面，有彩色只表示状态。整体气质是一台精密仪器：安静、准确、只在有事发生时才亮。

**The One Spectacle Rule.** 天体仪是整个产品唯一的表现性元素。模型、能力以及以后新增的页面不做第二处亮点，而是和工作台共用同一套组件和规则。

**The Real Event Rule.** 每一个会动、会亮的东西都对应一个真实的系统事件或系统状态。不对应真实状态的装饰性数据、假日志、假仪表一律不做。

**The Subtraction Rule.** 宏大感来自秩序、比例、空间、光线和细节，不来自特效的数量。每个屏幕、每个组件、每个框架都问一遍：能不能移除？能，就移除。不需要在那里的东西就不应该存在，界面上不留妥协出来的、不三不四的东西。

**The Self-Evident Rule.** 界面自己说明自己怎么用。用户靠位置、形态和状态就能知道看哪里、点哪里、点了会怎样，不需要读说明。不加多余的副标签和描述文字，让布局来解释。一处界面需要说明文字才能看懂时，改布局，不补说明。

**The Jobs Rule.** 遇到产品和设计取舍时，问一句：乔布斯会容忍这个吗？框中框、用分隔符或并排的文字做视觉区分、为了解释界面而加的说明文字，都过不了这一关。

**The Predictability Rule.** 动与静是心智上的概念，不是有没有动画。可预测的、符合直觉和物理或数学规律的运动，在心智上是静的：天体仪一直在转，但用户知道它下一刻会怎样，所以它只是一个动态元素，不增加负担。不可预测的变化才是心智上的动：操作之后元素换了位置、列表顺序跳了、按钮时有时无。心智上的动越多，用户越要分出注意力去重新寻找和确认；位置稳定时，大脑会自己养成视觉和操作习惯，用户一眼就能找到要看和要操作的东西。所以界面要尽量“静”，具体规则见 Layout 的 The Fixed Position Rule。

**Key Characteristics:**

- 以 Agent 为核心实体：模型、MCP、Skills、CLI 都为 Agent 服务。
- 界面自明：靠布局、形态和状态说明用法，不靠说明文字。
- 位置稳定：常驻的元素不随操作移动，变化只发生在为变化预留的位置。
- 两种表面：沉稳的工作台和唯一会运转的天体仪。
- 三种材质：实、虚、光，见 Elevation & Depth。
- 中性色阶加三种状态色，状态色只染在发生状态的对象上。
- 有限刻度：7 档间距、9 个字号角色、5 档圆角。
- 一个概念一个组件；列表铺满，详情用抽屉。
- 动效短而克制，高频操作不做动画。

### 运动语法

动效只用于说明状态变化从哪里来、到哪里去。全局只有两条曲线：`ease-out` 是 `cubic-bezier(0.23, 1, 0.32, 1)`，用于进场和状态反馈；`ease-drawer` 是 `cubic-bezier(0.32, 0.72, 0, 1)`，用于抽屉和 Hero 的姿态切换。

| 场景 | 时长和曲线 |
| --- | --- |
| 键盘触发的高频操作、命令面板开关 | 0ms，不做动画 |
| 按下反馈 | 缩放到 0.97，120ms，`ease-out` |
| 悬停、颜色和透明度变化 | 110 到 140ms |
| 浮层弹出 | 沿触发方向展开（下方 `-6px → 0`，向上翻转 `+6px → 0`），透明度在前 60% 内升至 1.0，160ms `ease-out`；退场 110ms `ease-out`（零回弹） |
| 导航下划线移动 | 200ms `ease-out` |
| 普通界面过渡 | 不超过 280ms，进场用 `ease-out`，退场快于进场 |
| 详情抽屉与确认面板 | 进场 240ms、退场 180ms，曲线 `ease-drawer`（零回弹）；透明度在前 60% 内先于位移落定；抽屉内原地切换内容 160ms `ease-out` |
| 提示条 | 220ms `ease-out` 进场（透明先于位移落定），140ms `ease-out` 退场 |
| 微小控件触感反馈（勾选框对勾） | 140ms 微弹落定，不施加于抽屉或大面积容器 |
| 游标刻度尺的指针 | 读数变化时约 550ms 停稳，过冲 9.5%，见 Components |
| 事件亮起（如测活结果） | 1.4 秒褪回中性色 |
| 天体仪 | 收起、展开、路由、星芒、开场的时长见 [docs/specs/orrery.md](docs/specs/orrery.md) |

动效只写明确的属性（transform、opacity、颜色），不用 `all`。所有位移动效禁用裸 `linear`；进场不用 `ease-in`，退场快于进场且不回弹；浮层不从 0 倍缩放出现。系统开启减少动态效果时，所有位移和缩放改为直接切换，天体仪的背景噪声和公转静止，不自动发出路由。

## Colors

色彩沿用 Vercel Geist 的中性色阶，界面里只有三种有彩色，而且只表示状态。每个颜色都有浅色和深色两个值，深色值的 token 名带 `-dark` 后缀；实现时两套值挂在同一个语义名下，视图里不写原始色值。

### Primary

ZenPie 没有品牌强调色。主色就是最深一级墨色 `ink`：主按钮的底色、选中项的文字、导航下划线、勾选框的实心态都用它。

### Neutral

- **工作台底（`bench`）**：页面和列表的底色，最常见的表面。
- **实面（`slab`）**：实材质表面，包括页头、选中的行、抽屉、浮层和操作态的仪表底板。比 `bench` 亮一级（深色主题下也是亮一级）。
- **天体仪空间（`cosmos`）**：只用于 Hero 的背景空间。
- **悬停和按下（`hover`、`pressed`）**：叠加在当前表面上的半透明层，不是独立的底色。
- **遮罩（`scrim`）**：只用于确认类面板和命令面板；浅色模式使用 `rgba(0, 0, 0, 0.28)` 保证与底层工作台清晰分离，深色模式使用 `rgba(0, 0, 0, 0.45)`。
- **发丝线（`line`、`line-strong`）**：`line` 用于同层内的分隔，`line-strong` 用于控件描边和抽屉左边缘。
- **墨色四级（`ink`、`ink-2`、`ink-3`、`ink-4`）**：`ink` 是主文字和选中态；`ink-2` 是次要文字和未选中的名称；`ink-3` 是键名、单位、未使用的对象；`ink-4` 是占位符和停用的图标。`ink-inv` 是深底上的文字。

### Status

- **运行（`live` / `live-fg`）**：只表示正在运行、正在路由的请求，以及刚刚发生的事件（亮起后 1.4 秒褪回）。
- **警示（`warn` / `warn-fg`）**：待同步、限流、故障转移、配额偏低。
- **错误（`err` / `err-fg`）**：冲突、失败、不可逆操作的按钮。
- `live`、`warn`、`err` 用于图形元素（状态圆点、计量竖条、游标尖端、指示器）；需要承载可读文字的状态标签与危险按钮文案统一使用 `live-fg`、`warn-fg`、`err-fg`，保证浅色与深色主题在 `bench` 与 `slab` 表面均达到 WCAG AA（`>= 4.5:1`）对比度。
- 每种状态色配一个 `-soft` 底色和一个 `-line` 描边，用于状态底板和危险按钮。Diff 视图用 `diff-add-*` 和 `diff-del-*`。

**The Status-Only Color Rule.** 有彩色只表示状态，饱和度保持在 token 的水平，不引入新的高饱和色。类型、分类、品牌都不用颜色区分。

**The Object-Scoped Status Rule.** 状态色只染在发生状态的那个对象上。某个密钥池返回 429 时，只有它自己和经过它的路由变成 `warn`，其他节点保持中性色。

**The Second Cue Rule.** 状态色必须配一个非色彩线索：文字（`429`）、形状（空心、虚线、角上的方点）或位置。

## Typography

**Body Font:** Geist（回退到系统无衬线字体）
**Mono Font:** Geist Mono，用于技术标识（模型 ID、路径、端口）和需要对齐的数字
**Readout Font:** Geist Pixel Square，只用于主读数

**Character:** Geist 和 Geist Mono 负责清楚地说明事实，Geist Pixel Square 负责每页唯一的那个读数，三者共用竖向度量，可以在一行里混排。Geist Pixel 是 Vercel 在 2026 年 2 月发布的 Geist 像素变体，随 `geist` 包以 OFL 许可分发；桌面端随安装包分发这三款字体和 OFL 许可文本。

### Hierarchy

- **Readout Hero**（Geist Pixel Square 400，32px，行高 1）：展开态天体仪的 TPS 读数。
- **Readout**（Geist Pixel Square 400，24px，行高 1）：页头的主读数、操作态天体仪的 TPS 读数。
- **Title**（600，18px，行高 1.2，字距 -0.025em）：抽屉和详情区的对象标题，单行不换行。
- **Headline**（500，15px，行高 1.3）：抽屉内分区的对象名，例如供应商名。
- **Name**（500，13px，字距 -0.01em）：列表里的对象名称、顶部导航、命令面板条目。
- **Body**（400，13px，行高 1.45）：正文和说明文字，界面的基准字号。
- **Control**（500，12px）：按钮、分段控件、行内次要信息、提示条。
- **Label**（400，11px）：键名、单位、行尾操作、计数，通常用 `ink-3`。
- **Mono**（400，12px）：模型 ID、文件路径、端口、密钥尾号。

**The One Pixel Readout Rule.** 每页只有一个像素字读数。像素字不排正文、标签和按钮。

**The 11px Floor Rule.** 界面最小字号是 11px。比 Label 更弱的信息靠颜色（`ink-3`、`ink-4`）区分，不靠更小的字号。

**The Precision CJK–Latin & Tabular Rule.** 中英混排与数字对齐遵循四条硬约束：

- **中英间距与标点一致**：中文与拉丁字母或数字间保留单个半角空格（如 `8 / 9 可用密钥`、`超限 142%`），紧贴数值的单位不留空格（如 `38ms`、`58%`）；中文文案统一用全角括号 `（）`，不混用半角 `()`。
- **按钮永不折行**：所有按钮与交互标签统一设置 `nowrap`，窄宽容器内绝不折成两行。
- **动态数字等宽对齐**：计数、延迟、配额、版本号、Diff 行数与时间戳统一启用 `tabular-nums`（`tnum`），数值更新时不抖动相邻文本。
- **弹性截断必带 `min-w-0`**：凡允许单行省略的弹性容器必须声明 `min-w-0`，确保溢出检测与省略号可靠生效。

## Layout

ZenPie 是固定在一个原生窗口里的桌面应用，不做网页式的响应式断点。窗口顶部是 44px 的顶栏，顶栏下面是 Hero，Hero 下面是当前页面。工作台页面左侧是 256px 的 Agent 侧栏，右侧是详情区。

所有间距取 4px 网格上的七档：`xxs` 2px、`xs` 4px、`sm` 8px、`md` 12px、`lg` 16px、`xl` 24px、`xxl` 32px。页面左右边距统一是 `xl`（24px），列表行、页头和抽屉内容都对齐到这条边。控件内图标和文字的间距是 `xs` 或 `sm`；同组控件之间是 `sm`；不同组之间是 `lg` 或 `xl`。

高度也取固定档位：

| 高度 | 用途 |
| --- | --- |
| 24px | 小按钮、筛选输入框 |
| 28px | 按钮、输入框、图标按钮、提示条 |
| 32px | 列表的分组标题 |
| 36px | 命令面板条目 |
| 40px | 抽屉内的密集行（例如每把密钥）、设置行 |
| 44px | 顶栏、页面内的输入条 |
| 48px | 网格单元，例如工作台的能力格 |
| 56px | 列表里的对象行、详情区标题栏 |
| 86px | 页头，与操作态 Hero 等高 |
| 344px | 展开态 Hero |

86px 和 344px 由天体仪的几何推导，不落在 4px 网格上，其余高度都在网格上。

**The Agent-First Rule.** 信息架构以 Agent 为中心，原则见 `PRODUCT.md` 的“以 Agent 为核心实体”。

1. 工作台以 Agent 列表为入口。选中一个 Agent 后，它的模型路由和可用工具都在同一个详情区里。
2. 模型页和能力页是资源库，不是独立的功能模块。每个资源都用 Agent 图标标明它在为哪些 Agent 服务；在资源页上的操作，结果都是改变某个 Agent 能用什么。
3. 不为每种资源类型（MCP、Skills、CLI）单开顶层页签。新增一种资源时，归入已有的资源页，用分类筛选区分。

**The Fixed Position Rule.** 常驻的元素放在固定位置，会变的内容放在为变化预留的位置。一次操作不改变其他元素的位置。

1. 位置固定的有：顶栏导航、页头的主读数和全局控制、列表的列、每行的操作位、抽屉的标题栏和底部操作，以及天体仪上可点击的对象。用户靠位置记住它们，位置一变就要重新找。
2. 会变的内容放在预留的位置，包括抽屉内容、提示条、计数和状态读数。变化时用动效说明从哪里来、到哪里去。
3. 时有时无的按钮、状态圆点、标签和行尾操作必须使用预留固定槽位，用透明度显隐，严禁在行内动态插入或移除 `待写入`、`1 待写入` 这类文案来挤动相邻元素。按钮与状态读数在切换状态或换文案时保持固定宽度。
4. 状态变化不重排列表。停用、限流或待写入的对象留在原位，只改变它自身的形态；顺序只在用户主动调整或选择排序时改变。
5. 浮层、弹出菜单与 Tooltip 定位在安全视口内自动翻转与钳制，避开顶栏与底部提示栏，不遮挡触发控件也不溢出窗口边缘。

**The Cursor Path Rule.** 动线以光标轨迹衡量：完成一个高频任务时，光标走的路越短、折返越少、跨越的区域越少越好。

1. 看到问题的地方就是处理问题的地方。对象的状态槽放在行的最右侧，点击它打开的抽屉也在右侧；抽屉里的待处理事项放在顶部的固定位置。
2. 一件事在一个地方做完。启用一个资源和决定分给哪些 Agent 在同一处完成，不为一项任务跨页往返。
3. 结果出现在操作的地方。按钮执行完成后在原位显示结果，视线和光标都不需要移开。
4. 常用路径都有键盘路径：对象列表用 ↑↓ 选择、回车打开抽屉，Esc 关闭最上层，输入框回车提交。折叠标题、行内编辑这类低频操作可以只支持鼠标。键盘焦点必须清楚可见，输入框聚焦时同样画 `ink` 内描边。
5. 调整页面结构前后，用可交互原型测量高频任务的光标路径长度、点击次数、长距离跳跃（相邻两次点击相距超过 500px）和区域往返次数，高频任务的数字不能变差。低频任务为了减少界面噪音可以多一次点击，但要写明取舍。

**The Comparison Test Rule.** 一条信息放在列表行还是抽屉，只看它需不需要跨行比较。

| 放在列表行 | 放在抽屉 |
| --- | --- |
| 需要在多个对象之间比较的状态：密钥可用数、谁在用、配额、延迟、分配情况 | 只属于这个对象的细节：每把密钥的身份、顺序、请求数和最近的报错，写入的文件和字段，路由到这里的 Agent 和备用模型 |
| 一次点击、不需要辨认对象的快捷操作，例如点 Agent 图标切换分配 | 需要先认清对象再做的操作：停用某一把密钥、调整顺序、测活、刷新配额、移除 |

列表行不放删除这类不可逆操作。一个对象如果没有列表放不下、且只属于它的信息或操作，就不为它做抽屉，直接在行内完成。

**The Drawer Zone Rule.** 抽屉会盖住列表右侧 468px。浏览时需要横向比较的信息（如 Agent 条）放在名称列右侧，不放在行尾；行尾只放抽屉里也能看到的次要信息。

**The Last-Resort Truncation Rule.** 省略号（`…`）是空间不足时的最后手段，不得作为默认布局策略。空间受限时严格按以下四步顺序处理：

1. **先简化与符号化**：次要状态文字先降级为图标、状态圆点或紧凑计数，避免长句挤占名称与操作列。
2. **先消除重复，永不截断精确数字**：相邻项或同列共享的前缀、目录路径和版本后缀按上下文动态省略；精确数值、延迟、配额和计数严禁截断（绝不出现 `3000…`），空间紧时改用紧凑单位（如 `>= 10_000ms` 记为 `12.5s`）或由次要文本让位。
3. **可滚动处用边缘渐变渐隐遮罩**：横向或纵向可滚动区域使用边缘渐变渐隐遮罩（gradient fade mask）配合可选箭头提示溢出，且仅在仍有更多内容的一侧显示。
4. **仅文本溢出时显示 Tooltip，同组 0ms 瞬切**：未截断的文本不弹重复 Tooltip；同组相邻控件共享悬浮状态，首次预热 500ms，300ms 切换宽限内移至相邻项以 0ms 无动画瞬切。

**The Tooltip Rule.** 悬停说明只补界面上看不到的那一点信息，不解释界面怎么用。

| 什么时候给 | 写什么 | 例子 |
| --- | --- | --- |
| 只有图标的按钮 | 这个操作的名字 | “系统设置” |
| 有快捷键的命令 | 名字加全角括号里的快捷键 | “返回上一页（⌘[）” |
| 被截断的文本 | 完整原文 | 完整的仓库地址 |
| 被禁用的控件 | 为什么不能用 | “至少保留一把密钥” |
| 图形承载的读数（竖条、刻度尖端） | 该点的具体数值，写成短句 | “剩余 60%，余额 $12” |

1. 带文字标签的按钮不再给悬停说明，除非它有快捷键。标签已经说清的事不重复。
2. 写名词或“动词 + 对象”的短语，一行写完，不加句号。同一个命令在全应用只用一种说法。
3. 不用“/”或空格拼接几项内容；几项数值写成用“，”连接的短句。
4. 规则、后果和操作说明不放进悬停说明。确实需要用户知道的，写进界面固定位置（例如危险操作武装后的底栏说明），否则删掉。
5. 必须看见才能做判断的状态不能只放在悬停说明里。

### 页面原型

工作台之外的每个界面都属于下面四种原型之一，按原型的固定骨架搭建。动手之前先写下五件事：主要任务、被操作的对象、必须随手可及的操作、空/加载/错误/离线/只读五种状态各显示什么、键盘路径。写不出来，说明设计还没想清楚。

| 原型 | 用在哪里 | 固定骨架 |
| --- | --- | --- |
| 对象列表页 | 模型、能力、插件、运行控制台 | 页头 → 页面内输入条 → 分组标题 → 对象行 |
| 对象抽屉 | 点开任意一个对象行 | 标题栏 → 概要键值 → 分区 → 底栏 |
| 设置面板 | 系统设置抽屉 | 分区标签 → 设置行 |
| 确认面板 | 同步 Diff、不可逆操作的确认 | 见 Components 的 Overlays |

工作台是 Agent 侧栏加详情区的专用结构，不套用这四种原型。

**The One Row Grammar Rule.** 同一个列表里的对象行共用一套列。从左到右依次是：图标（20px，居中放在 24px 槽位里）；名称（Name）和标识（Mono，`ink-3`），两行、定宽；需要跨行比较的列和 Agent 条，都放在抽屉打开后仍然可见的左侧区域（见 The Drawer Zone Rule），同一列的值对齐、用等宽数字；弹性留白；状态槽；行尾操作槽。某一列对某个对象不适用时留空占位，不换成别的内容。列不同的对象分到不同的分组，一个分组里只有一套行。行里不放描述句子。

**The One Object, One Row Rule.** 一个对象在一个页面上只出现一次。它同时有几种身份时（例如一个插件既占用槽位又在运行），把这些身份写成同一行的列或状态，不拆成几行放进几个分组。

**页头。** 左侧一个主读数加最多两组键值；右侧最多一组分段控件和一个筛选输入框。其余操作放进页面内输入条的右端、命令面板或抽屉。页头不放带计数的按钮（例如“安全更新 (1)”），待处理事项由页签提示点和对象行的状态槽表达。

**页面内输入条。** 高 44px，无边框，只在下方画一条 `line`。每个资源页都用它承接“粘贴或输入一样东西来新增对象”。右端最多两个按钮，都用默认按钮。

**分组标题。** 高 32px，左侧是 Label 字号、`ink-3` 的分组名加计数，右侧只放这一组整体的状态（例如“MCP 服务已停用”），不放按钮。

**对象抽屉。** 标题栏（图标、Title、Mono 标识）下面是一行概要键值，最多 4 组，Label 键名加 Name 值。再往下的分区按“内容 → 配置 → 为哪些 Agent 服务 → 高级”排列，没有的分区直接省略：打开某个对象的抽屉，是为了处理这个对象本身，所以它自己的内容和配置排在前面；“谁在用它”在列表行的 Agent 条上已经能看到。分区标题统一用分区标签带（32px、Label 字号、`ink-3`、上下各一条 `line`），与设置面板相同，不用 Headline。底栏右侧只放这个对象的不可逆操作（危险按钮，点两次确认），左侧平时留空，武装后写出这次操作的影响范围。

**设置面板。** 每一项是一个设置行，见 Components 的 Setting Row。分区之间用 Label 字号、`ink-3` 的分区标签和一条 `line` 分隔，不再加分区大标题。低频或不可逆的项放进最后一个默认折叠的“高级”分区。

**观测面板。** 运行控制台的指标区同样只有一个像素字读数。其余指标用 Label 键名加仪表读数（Mono 18px、600 字重，只用于观测面板），每个指标最多配一个图形：游标刻度尺表示水平量，计量竖条表示计数，同一类指标只用同一种图形。聚合数字保持中性色，只在旁边用 `warn-fg` 或 `err-fg` 写出异常条数（例如“异常 2”）；状态色只染在出问题的那几行请求上。

**The Silent Footer Rule.** 页面和抽屉的底部不放解释或安抚的句子，例如“密钥经本机网关加密保存”“停用或卸载均不留后台残留进程”。这些承诺由产品行为兑现，不靠文案说明。

原型里有一些偏离刻度的数值，实现时按下表归并：

| 原型中的值 | 归并为 |
| --- | --- |
| 间距 3px | 4px |
| 间距 6px、7px | 8px（控件内图标和文字之间可取 4px） |
| 间距 10px、11px、14px | 12px 或 16px，取较近的一档 |
| 间距 18px、20px | 16px 或 24px；抽屉内边距统一为上下 16px、左右 24px |
| 字号 10px、10.5px | 11px |
| 字号 11.5px | 12px |
| 字号 12.5px、13.5px | 13px |
| 字号 19px | 18px |
| 字号 22px | 24px |
| 圆角 3px | 4px |
| 圆角 5px | 6px |
| 圆角 10px | 8px |
| 图标按钮 26px | 28px |
| 列表行 54px | 56px |
| 能力格 46px | 48px |
| 命令面板条目 35px | 36px |
| 浮层内边距 14px | 12px |
| 命令面板遮罩 | 与确认面板共用 `scrim` |
| 计量竖条 4.5×11px、9×18px | 4×12px、8×16px |
| token `--active` | `pressed` |

## Elevation & Depth

界面上的每个元素都属于三种材质之一。同一层内的层级只靠背景色阶和 1px 发丝线，不用阴影。

| 材质 | 用在哪里 | 表现 |
| --- | --- | --- |
| 实 | 工作台、侧栏、页头、浮层、操作态的仪表底板 | 中性色平面，`bench` 和 `slab` 两级色阶加发丝线 |
| 虚 | 天体仪的背景空间 | 10px 网格上的方形点阵，类比宇宙微波背景 |
| 光 | 运动的请求光点、工具被调用时的星芒、事件亮起的数字 | 只在真实事件发生时出现，事件结束后熄灭 |

点阵是天体仪的测量单位，不是贴图纹理。网格间距固定为 10px，点是方形的，吸附到设备像素，边长只用 1px、1.5px、2px 三档。点的明暗变化规则见天体仪规格。

### Shadow Vocabulary

- **浮层阴影**（浅色 `0 18px 46px -10px rgba(0,0,0,0.14), 0 0 0 1px rgba(0,0,0,0.08)`；深色 `0 24px 60px -10px rgba(0,0,0,0.80), 0 0 0 1px rgba(255,255,255,0.11)`）：浮层和命令面板。阴影自带 1px 描边，浮层本身不再加边框。
- **抽屉阴影**（浅色 `-20px 0 48px -12px rgba(0,0,0,0.10)`；深色 `-24px 0 60px -12px rgba(0,0,0,0.68)`）：从右侧滑出的抽屉，配合左侧一条 `line-strong` 发丝线。
- 窗口外框的阴影由操作系统绘制，不在应用里画。

**The Hairline Within, Shadow Above Rule.** 同一层内用发丝线分隔，阴影只给叠在上方的浮层和抽屉。卡片、列表行、页头都没有阴影。

**The Halftone Seam Rule.** 实和虚相邻时，用半色调过渡：同一个点阵网格里的方点逐格放大，直到相接成实面。禁止用分隔线、阴影或模糊渐变来切分实和虚。

**The No Glow Rule.** 工作台、所有常规组件及天体仪内的节点、路由与星芒一律禁止 glow、blur、径向光晕和毛玻璃；连续明暗变化用点的尺寸、透明度与细锐渐细衍射星芒表达。天体仪展开态仅允许背景层使用预烘焙宇宙呼吸场调制点阵潮汐明暗，详见 [docs/specs/orrery.md](docs/specs/orrery.md)。

## Shapes

形状语言是“仪器面板”：直边、小圆角、细线，圆形只留给状态点。

| 圆角 | 用途 |
| --- | --- |
| 0 | 点阵的点、Agent 像素、工具星点、刻度线 |
| `px` 1px | 小计量竖条 |
| `xs` 2px | 大计量竖条、配额轨道 |
| `sm` 4px | 勾选框、Agent 图标格、路径标签、浮层与命令面板内的嵌套条目与按钮 |
| `md` 6px | 按钮、输入框、图标按钮、提示条 |
| `lg` 8px | 浮层、命令面板 |
| `window` 12px | 窗口外框 |
| `full` | 状态圆点、导航上的提示点 |

描边一律 1px。按钮用 `line-strong` 描边，输入框平时用 `line`，聚焦后换成 `line-strong`。键盘聚焦时在控件内侧画 1.5px 的 `ink` 描边；列表的键盘焦点由选中的行表示，不另画框。

**The Square Pixel Rule.** 点、像素和刻度是方的，不加圆角。圆形只用于状态点。

**The Finite Radius Rule.** 圆角只取上表的档位。大圆角、胶囊形按钮和卡片圆角不出现在工作台上。

**The Concentric Radius Rule.** 嵌套容器满足 `内圆角 = max(4px, 外圆角 - 内边距)` 并对齐有限圆角刻度，状态圆点保持全圆（`full`），同层并列控件共用一致圆角。例如 `8px`（`lg`）浮层与命令面板内的条目、输入框和按钮统一取 `4px`（`sm`），避免嵌套内角发紧或失配。

## Iconography

ZenPie 的图标体系只服务于快速识别对象和动作，服从 **The Status-Only Color Rule**，采用**零手绘三层图标栈**：所有图标均为单色矢量，不允许彩色品牌标志破坏中性仪器界面，也不允许在桌面端手绘品牌或通用能力 SVG。

- **项目唯一自持标志（Project Mark）**：ZenPie 自身品牌标以 `assets/brand/` 为唯一真源（[ADR-0008](docs/adr/0008-Generate-brand-assets-from-code-with-graphite-li.md)），桌面端内联图标使用归一化后的单色版 `crates/zenpie-desktop/assets/icons/zenpie-mark.svg`。这是仓库内唯一项目自持绘制的图标。
- **Tier 1A AI 品牌与生态图标**：本机 Agent、模型供应商、AI MCP 服务、联网搜索源与协议图标取自 **LobeHub Icons**（`@lobehub/icons-static-svg` / [icons.lobehub.com](https://icons.lobehub.com/)，MIT 许可），采用单色 `currentColor` 变体。
- **Tier 1B 非 AI 开发工具品牌**：数据库、编辑器、问题追踪与可观测等非 AI 工具品牌（如 Zed、Linear、Sentry、PostgreSQL、Upstash / Context7）取自 **Simple Icons**（`simple-icons` / [simpleicons.org](https://simpleicons.org/)，CC0-1.0 许可），统一归一化为 24×24 实心单色 `currentColor`。
- **Tier 2 UI 控件与通用兜底**：常规操作、导航与通用能力兜底图标统一来自 `gpui-kit-assets` 内置 **Lucide**（ISC/MIT 许可，通过 `icon_assets!` 与 `gpui_kit::assets::Assets` 随包嵌入）。说明：Vercel Geist Icons 为专有许可，不引入桌面端，Lucide 与 `gpui-component` 视觉语言一致，作为规范 UI 控件层。未知小众 MCP 与自定义工具按分类回退至标准图标（MCP 协议标 `mcp`、网络抓取 `globe`、搜索 `search`、技能 `book-open`、AI 能力 `sparkles`、终端/CLI `terminal`、通用供应商 `box`）。
- **同步与严禁形态**：Tier 1A / 1B 品牌 SVG 及对应许可文本统一由 `scripts/sync-icons.mjs` 按锁定 npm 版本同步至 `crates/zenpie-desktop/assets/icons/` 并归一化（显式 `width="24" height="24"`、数值 `viewBox`、`fill="currentColor"`，剥离硬编码 hex、`style` 与 `<filter>`），经 `crates/zenpie-desktop/src/icons.rs` 的 `DesktopAssets` 统一提供。**严禁手绘品牌或通用 SVG，严禁用带边框的两字母方框（如 `[OC]`、`[CC]`）或彩色品牌图标替代**。

## Components

**The One Concept, One Component Rule.** 一个概念在所有页面只用一个组件：

| 概念 | 组件 | 出现位置 |
| --- | --- | --- |
| Agent 是谁 | 工作台侧栏的 Agent 图标 | 侧栏、能力列表的 Agent 条、分配面板 |
| API Key 的状态 | 计量竖条 | 工作台路由条、模型页 |
| 某个 Agent 能用哪些工具 | 勾选框网格 | 工作台 |
| 某个工具分给了哪些 Agent | Agent 条 | 能力页 |
| 一个水平量（TPS、配额） | 游标刻度尺 | 天体仪仪表、模型页 |
| 选中的行 | 实面底色、上下两条发丝线、左侧 2px `ink` 竖条 | Agent 列表、密钥池列表、能力列表 |
| 分类筛选和搜索 | 带下划线的分段控件、筛选输入框 | 工作台、能力页 |

工作台和能力页展示同一份分配数据的两个方向：工作台从 Agent 看工具，能力页从工具看 Agent。两边的改动互相同步。

### Buttons

- **形状：** 6px 圆角，高 28px，左右内边距 12px，图标和文字间距 4px 到 8px。
- **默认：** `slab` 底、`ink` 字、`line-strong` 描边。悬停时底色换成 `hover`。
- **主按钮：** `ink` 底、`ink-inv` 字，每个区域最多一个。悬停时透明度降到 0.88，禁用时 0.30。
- **幽灵按钮：** 无底无框，`ink-2` 字；悬停时出现 `hover` 底，文字变 `ink`。
- **危险按钮：** 只用于不可逆操作，并且需要点两次确认。平时用幽灵按钮样式，避免每个抽屉底部常驻一块红色；第一次点击后换成 `err-soft` 底、`err-line` 描边、`err-fg` 字，文案改为“确认 + 动词”（如“确认卸载”），4 秒内没有第二次点击就自动恢复。
- **小按钮：** 高 24px，左右内边距 8px，用在页头和行内。
- **按下：** 所有按钮缩放到 0.97。
- 按钮执行动作，链接只做跳转。按钮文案见 Copy。

### Inputs / Fields

- **样式：** `slab` 底、`line` 描边、6px 圆角、12px 字；占位符用 `ink-4`。
- **聚焦：** 描边换成 `line-strong`，不加光晕。
- **筛选输入框与页面内输入条：** 筛选输入框高 24px，放在页头或列表上方。模型页与能力页在页头正下方提供高 44px 的无边框页面内输入条（仅下方一条 `line` 发丝线），直接承接粘贴 API Key / `curl` / `.env` 或 `mcpServers` JSON 配置；命令面板输入框采用相同无边框语言。

### Setting Row

设置行是设置面板和对象抽屉“配置”分区里唯一的行。

- 高 40px，左侧是 Body 字号的设置名，右侧是控件，两端对齐到 24px 页边。
- 按作用选控件：立即生效的二选一用开关（Switch），少量选项里选一个用带下划线的分段控件，数值用步进器，文本用输入框（按回车或失焦时提交）。
- 改动立即生效，不设分区“保存”按钮。会写入 Agent 原生配置的改动照常进入全局暂存台。
- 执行一次性动作（测试连通、检查更新）的按钮用默认样式放在行尾，结果写在同一行的状态槽里，不另起一行。
- 开关只出现在设置行里，不出现在对象列表行里。对象的启用状态在列表行里由状态槽表达，在抽屉里切换。

### Navigation

- **顶部导航：** 顶栏左侧一排 4 个顶级业务标签（`工作台 / 模型 / 能力 / 插件`），Name 字体。未选中 `ink-3`，悬停 `ink-2`，选中 `ink`。选中标签下方一条 1.5px 的 `ink` 下划线，切换时滑到新位置。顶栏右侧运行状态胶囊（`• 运行中 / • 故障转移 / • 未连接`）作为非顶级动态观测入口，点击展开全画布「运行控制台」（内设 `请求记录 | 运行日志` 二级页签），激活时左侧顶级下划线退隐，点击任一顶级页签或按 `⌘[` 立即返回原现场。
- **提示点：** 页面有待处理事项时，标签右上角出现 5px 的 `warn` 或 `err` 圆点。
- **分段控件：** 用于分类筛选、接管方式、单框模型选择器的 `主模型 | 备用模型` 维度及二级页签切换。文字标签加 1.5px 下划线，样式与顶部导航相同，字号用 Control。不用带底色的胶囊分段。

### Page Head

页头是实材质，高度 86px，与操作态 Hero 等高。左侧是一个主读数（分子采用 24px `Readout` 像素字，出现 429 等警示态时切换为 `warn`；分母与单位采用 11px `ink-3`，例如 `13` + `/ 16 可用密钥`）和两组键值（Label 键名加 Name 值）；右侧是这一页最常用的全局控制，例如路由策略和能力筛选。

### List Row

- 对象行高 56px，`bench` 底，名称用 Name 字体、`ink-2`。悬停叠加 `hover`，名称变 `ink`。
- **选中：** 底色换成 `slab`，上下各一条 `line` 发丝线，左边缘一条 2px 的 `ink` 竖条，名称变 `ink`。浅色主题下 `slab` 与 `bench` 只差一级，竖条保证打开的是哪一行一眼可辨。
- 没有被任何激活 Agent 使用的密钥池和工具，名称降为 `ink-3`，密钥池另标“未使用”。
- 行尾的次要操作平时隐藏，悬停或键盘聚焦到这一行时出现。

### Detail Drawer

列表铺满整页，每行一个对象，只展示概要状态。点击一行，从右侧滑出详情抽屉，依次列出这个对象的来源、分配情况和写入位置。不把列表和详情并排铺在同一页上。

- 宽 468px，实材质，左侧一条 `line-strong` 发丝线加抽屉阴影。进场 240ms、退场 180ms，曲线 `ease-drawer`。
- 详情抽屉不加遮罩，列表保持可点。抽屉打开时点击另一行，内容原地切换（160ms），不重新滑入。
- 全局系统设置抽屉（`网络 / 同步 / 远程节点 / 更新`）独立于当前页面列表，点击主界面非抽屉区域立即自动弹回（180ms `ease-drawer`）且不误触底层控件。
- 确认类面板（如同步 Diff）保留遮罩，叠在抽屉上方。
- 关闭方式：再点同一行、点列表空白处、点关闭按钮或按 Esc。

**The Topmost First Rule.** 按 Esc 只关最上层：有确认面板时先关它，再按一次才收起抽屉。关闭后焦点回到打开它的那一行。

### Meter Segments

计量竖条表示一个密钥池里每把 API Key 的状态，每把一格。承接请求为实心；故障转移时的备用 Key 变淡（透明度 0.28）；停用为空心（`line-strong` 描边）；限流为 `warn`。工作台用 4×12px 的小号，模型页用 8×16px 的大号，格间距 2px。

切换路由策略后，工作台和模型页的竖条同时改变：故障转移时只有承接请求的那一把是实心，其余变淡；均衡轮询时所有可用 Key 都是实心。

### Checkbox Grid

工作台能力工具栏按就近原则将分类分段（`全部 / MCP / 联网搜索 / Skills / 规则`）与筛选输入框并排置左，右侧提供已启用计数、三档视图切换（双列网格 / 单列详情列表 / 紧凑平铺）与 `+ 添加能力`。双列网格每格高 48px，左侧是 12px 的方形勾选框（4px 圆角）、工具图标和名称；已分配的格子底色换成 `slab`，勾选框变成 `ink` 实心加对勾，按下时勾选框缩放到 0.84。三档视图均基于虚拟化滚动并按「已启用优先 → 名称」稳定排序，点击勾选当下保持原位不瞬移跳行。

### Agent Strip

能力页与模型页用 Agent 条表示一个资源分配给了哪些 Agent。每个接管的 Agent 占一格无边框命中区（22px 见方，4px 圆角），内嵌单色品牌 SVG 图标（禁止画 1px 外框或用两字母方框替代），严格按工作台侧栏自定义顺序排列。已写入为实色图标（`ink`），未分配为淡色图标（`ink-3` 叠加 0.45 透明度）；待写入或待移除在右上角加一个 `warn` 方点；不支持的组合显示无边框居中短横线（7×1px），悬停说明原因。宽屏按可用空间动态容纳更多槽位，且已分配/待写入项优先前置；超出槽位时以可交互 `+N` 汇总胶囊承接（悬停预览、点击原地弹出完整 Harness 分配小浮层直接切换），消除截断断层。

### Vernier Scale

游标刻度尺表示一个水平量。刻度是 1.5px 宽的竖线，间距 2.5px，主刻度高 7px，普通刻度高 4px，全部沿中轴垂直居中对齐（`align-items: center`）。未点亮刻度保持弱化（`0.55` 透明度），点亮刻度延伸至当前读数（`ink-2`），尖端高 8px 标出读数。天体仪的 TPS 尖端用 `live`，因为它表示正在运行的请求；配额的尖端用 `ink`，配额低于 45% 时用 `warn`。

读数变化时，指针按动圈式电表的物理模型运动：一个二阶阻尼振子，满足 x'' = ω²(目标 − x) − 2ζωx'，其中 ω = 12 rad/s，ζ = 0.6。

1. 过冲量是变化量的 e^(−πζ/√(1−ζ²)) ≈ 9.5%，约 0.55 秒内静止。
2. 新读数在运动途中到来时，指针保留当前位置和速度继续追，不跳变。
3. 运动期间数字跟随指针滚动，静止后显示准确读数。整数计数（如可用密钥数）直接跳到新值，不滚动。系统开启减少动态效果时直接跳到新值。

### Overlays

- **浮层：** 宽 280px，8px 圆角，内边距 12px，浮层阴影。从触发点所在的角缩放进入。
- **全局悬浮暂存胶囊（Global Floating Staging Bar）：** 替代各页零散的 `预览 Diff` 按钮，锚定于未遮挡画布底部居中（快捷键 `⌘⇧D`），具备 `Clean`（静默隐藏）、`Dirty`（展示涉及 Agent 图标、待写入计数、`撤销暂存` 与 `预览 Diff`）、`Conflict`（外部手改漂移琥珀警示）、`Applying`（锁定写入中）与 `Applied`（完成确认与 `还原快照`）五态状态机。
- **同步 Diff 确认面板（Sync Diff Proof Sheet）：** 叠在抽屉上方并带 `scrim` 遮罩。涉及多个待写入 Agent 时顶部提供脏 Agent 切换栏，确认写入后自动衔接下一位。顶部先呈现简洁的语义变更摘要（含接管模式下本机既有私有配置的保留/覆盖影响），下方提供可折叠的原始 Diff（增删行左侧带 `2px` 语义色竖条，分别配 `diff-add-*` / `diff-del-*`），底部固定提供写入确认与回滚快照动作（`还原接入前快照`）。
- **命令面板：** 宽 480px，8px 圆角，居中偏上，带 `scrim` 遮罩。输入框高 44px，条目高 36px。开关不做动画。
- **提示条：** `ink` 底、`ink-inv` 字，高 28px，6px 圆角，出现在窗口底部居中，用于确认一次已完成的操作。有可见按钮的操作在按钮原位显示结果，不再弹提示条；提示条只用于键盘或命令面板触发、或结果不在当前视野内的操作（见 The Cursor Path Rule）。

### Orrery

天体仪是 Hero 区域的唯一组件，有展开（344px）和操作（86px）两种镜头姿态。它的数学依据、结构、点阵与涟漪、路由、仪表、开场和 GPUI 实现方式见 [docs/specs/orrery.md](docs/specs/orrery.md)。要点如下：

- 按请求流转顺序由内向外：ZenPie 核心 → I 环（模型）→ II 环（MCP 和联网工具）→ III 环（Skills 和 CLI），本机 Agent 在西侧子午弧上。
- 只出现激活的对象：接管中的 Agent、被它们使用的密钥池和工具。停用的 Key 只计入 `可用/总数`。
- ZenPie 核心是由点云构成的标志，没有底座和外环。
- 可点击的对象不漂移。
- 点击密钥池打开模型页上这个供应商的抽屉。

### Copy

**The Plain and Formal Rule.** 文案让人一眼看懂是什么功能、什么意思，同时保持专业和正式。清楚不等于随意。

1. 控件用对象名或“动词 + 对象”命名，例如“预览 Diff”“刷新配额”“停用此密钥”。不用“确定”“好的”这类看不出结果的词。
2. 一个概念在所有页面只用一个直白规范的中文名字，和 The One Concept, One Component Rule 一致：同一个对象不在这里叫“密钥”、那里叫“Token”；故障替补统一叫“备用 / 备用模型”（不用“备援”）；其他机器上的 ZenPie 实例统一叫“远程节点”（不用“联邦 / 对等节点”）。
3. 不用口语、网络用语、感叹号、表情符号和拟人化的语气。
4. 状态和错误写事实：发生了什么、影响谁、接下来会怎样，例如“ZenMux 返回 429，Claude Code 将改用备用模型”。
5. 不为解释界面而加副标题和说明文字。空状态和不支持的原因除外：它们说明原因并给出出路，见 Interaction Conventions。

### Interaction Conventions

以下约定适用于所有页面，部分参考了 [HarnessKit](https://github.com/RealZST/HarnessKit) 的工具管理界面（只借鉴交互，不借鉴视觉）。

1. **“能不能”只由一处判定。** 某个 Agent 能否接收某个工具，由同一个判定给出结论和原因。列表、抽屉和批量操作都使用这个判定，因此结论一致。不支持的组合显示原因，例如“Zed 没有 Skills 机制”；不静默禁用，也不静默跳过。
2. **批量操作不预选。** 多选后，抽屉切换为批量模式。每个 Agent 一行，显示“已有 / 可分配”的数量，点击一次才执行。跳过的组合会列出原因。这与 `PRODUCT.md` 中“新增资源不会自动放宽已有白名单”的原则一致。
3. **多选的手势和桌面原生应用一致。** 单击选一项，⌘ 单击增减一项，Shift 单击按显示顺序选一段，方向键 ↑↓ 移动选择。方向键只移动选择，回车打开抽屉；抽屉打开后，方向键让抽屉内容跟着选择切换。
4. **先改状态，写盘前由全局悬浮暂存台统一看 Diff。** 分配与策略改动立即生效于 ZenPie 内存暂存态，并统一汇聚到底部全局悬浮暂存胶囊（不再在各页头零散重复放置不同命名的按钮）。写入 Agent 原生配置前，统一在同步面板里预览 Diff。删除服务、移除供应商这类不可逆操作，需要点两次确认。
5. **空状态说明原因并给出出路。** 筛选没有结果时，提供“清除筛选”；工具还没分配给任何 Agent 时，说明新增能力默认对已有 Agent 不可见。
6. **光只用于真实事件。** 测活返回新的延迟时，数字以 `live` 色亮起，在 1.4 秒内褪回中性色。
7. **只为参与分配的对象占位置，拖拽排序全局同序。** 能力页与模型页的 Agent 条只包含接管方式不是“不接管”的 Agent，页头显示“接管的 Agent 5 / 6”；工作台侧栏支持手动拖拽调整 Harness 顺序（含恢复默认），并实时同步至天体仪子午弧行星顺序与全应用 `AgentStrip`。全局规则（`AGENTS.md`）作为能力下的「规则」分类统一分配与编辑，不在工作台底栏常驻私有文件噪音。
8. **页面之间跳转时保留上下文并可原路返回。** 在天体仪上点击单条请求跳转至全画布「运行控制台」并定位展开该请求；点击密钥池或工作台计量竖条打开模型页该供应商抽屉；点击外环工具星点或能力详情入口打开能力页对应抽屉；跨页钻取均记录返回栈，支持 `⌘[` 或左上角 `← 返回` 秒回原页面上下文。
9. **首次启动原位确认只读检测。** 新环境首次启动不弹窗、不自动扫描磁盘与钥匙串；工作台左栏原位提供“检测本机 Agent”触发器，用户点击后仅只读检测公开配置路径，检出的 Agent 默认全部为“不接管”，经用户切换接管并在同步面板确认 Diff 后才首次写盘。
10. **主模型与备用模型在工作台单框双维配置，模型页只列供应商。** 模型页主列表保持单一供应商密钥池结构，不混排路由规则表；工作台通过单一复合模型选择框（浮层顶部切换 `主模型 | 备用模型`、左侧竖向供应商轨）配置主备模型，同名模型默认跨供应商故障转移，自定义路由别名与动态选模收归低频高级抽屉。
11. **远程节点资源并入本机列表，不做整窗实例切换。** 主窗口始终代表本机工作台，顶栏不设实例切换器；远程节点暴露的模型与 MCP 工具直接并入本机选择器与能力列表，以单色节点图标与节点名标记来源（不着色），节点的增删改收归系统抽屉的“远程节点”分区。
12. **关窗转菜单栏驻留，退出应用同步停止本机网关。** 点击窗口关闭按钮（或 `⌘W`）仅关闭主窗口，保留后台 `zenpied` 与系统菜单栏/托盘图标（无系统托盘的 Linux 桌面直接完整退出防锁死）；执行“退出 ZenPie”（或 `⌘Q`）时排空并停止本机托管的 `zenpied`，前后台一并干净退出。

HarnessKit 的以下做法不采纳：信任评分和审计页（超出 ZenPie 的范围，插件权限由 Core 的权限门禁处理）；扩展市场和套装（属于 `PRODUCT.md` 要克制的功能堆砌）；每日提示和卡片墙式的概览页（营销挂件，不承载高频操作）；彩色的类型徽章（有彩色只用来表示状态）。

## Do's and Don'ts

### Do:

- **Do** 让每个会动、会亮的元素对应一个真实的系统事件或状态。
- **Do** 每个屏幕、组件和框架都问一遍能不能移除，能就移除。
- **Do** 常驻的元素放在固定位置；时有时无的状态圆点、标签和按钮预留固定槽位，用透明度显隐，状态变化时保持宽度不变，浮层在安全视口内自动翻转与钳制。
- **Do** 空间受限时先简化与符号化、再消除共享前缀，精确数字改紧凑单位绝不截断；可滚动区用单侧渐隐遮罩，仅文本溢出时显示 Tooltip 且同组 0ms 瞬切。
- **Do** 控件用对象名或“动词 + 对象”命名，同一个概念全应用只用一个名字。
- **Do** 只从 frontmatter 的 token 取颜色、字号、圆角和间距，视图里不写原始色值和零散数值。
- **Do** 把页面左右边距对齐到 24px，间距只取 2、4、8、12、16、24、32px。
- **Do** 状态色配一个非色彩线索：文字、形状或位置。
- **Do** 采用零手绘三层图标栈：ZenPie 品牌标取自 `assets/brand/`，AI 品牌取自 LobeHub Icons（`@lobehub/icons-static-svg`），非 AI 工具品牌取自 `simple-icons`，通用控件与兜底取自 `gpui-kit-assets` Lucide，统一单色 `currentColor` 染色。
- **Do** 按“要不要跨行比较”决定信息放在列表行还是抽屉。
- **Do** 写入 Agent 原生配置前先展示 Diff，不可逆操作点两次确认。
- **Do** 键盘触发的高频操作不做动画，退场比进场快。
- **Do** 系统开启减少动态效果时，把位移和缩放改为直接切换。

### Don't:

- **Don't** 使用霓虹渐变、发光描边、CRT 扫描线、HUD 角标和准星、故障风效果。
- **Don't** 使用全屏星空壁纸、中央发光球、能量环。
- **Don't** 卡片套卡片、框中框、毛玻璃、大圆角加彩色阴影。
- **Don't** 用副标签、副标题或说明文字解释界面怎么用。
- **Don't** 让一次操作挤动或重排其他元素，或在行内动态插入/移除状态文字（如 `待写入` / `1 待写入`）顶开相邻控件。
- **Don't** 截断精确数字、延迟、配额或计数（如 `3000…`），也不对未溢出文本滥用重复 Tooltip。
- **Don't** 为每种资源类型（MCP、Skills、CLI）单开顶层页签。
- **Don't** 在文案里用口语、网络用语、感叹号或表情符号。
- **Don't** 用分隔符或并排的文字做视觉区分。
- **Don't** 放不对应真实状态的装饰性数据、假日志、假仪表。
- **Don't** 用像素字排正文。
- **Don't** 把 Logo 图片放进圆形底座当作核心，或给核心套上环绕它的环，让它看起来像一颗自转的恒星。
- **Don't** 让未激活的 Agent、密钥池或工具出现在天体仪上。
- **Don't** 在天体仪之外再做第二个表现性元素，例如动画背景、星图或粒子。
- **Don't** 同一个概念在不同页面用不同的组件表示。
- **Don't** 用“工具 × Agent”的勾选矩阵管理分配。
- **Don't** 把列表和详情并排铺在同一页上。
- **Don't** 在一个分组里混用多套行布局，或让同一个对象在一个页面上出现多次。
- **Don't** 在设置面板里放分区“保存”按钮，或在对象列表行里放开关。
- **Don't** 在页面或抽屉底部放解释、安抚性质的句子。
- **Don't** 对进场动效用 `ease-in`、对位移动效用裸 `linear`，或让元素从 0 倍缩放出现。
- **Don't** 手绘品牌或通用能力 SVG，或用带边框的两字母方框（如 `[OC]`、`[CC]`）、彩色品牌图标替代单色矢量图标。
