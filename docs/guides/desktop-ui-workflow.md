# 桌面端 UI/UX 规范索引与协作流程

本文是 ZenPie 桌面端（`crates/zenpie-desktop`）设计、动效、组件与验收的工具链总索引，用来统一多套上游规范与项目级 skill 的分工，消除 Web 规范与原生 GPUI 桌面端之间的规则冲突。

## 1. 权威优先级（冲突裁决顺位）

不同文档或 skill 提出相互冲突的建议时，按以下顺序裁决，靠前的条目无条件胜出：

1. **[PRODUCT.md](../../PRODUCT.md)**：产品边界、Core 与 Plugin 权责、默认不越界与最小侵入落盘原则。
2. **`docs/adr/`**：已落盘的架构与品牌决策，优先核对 [ADR-0008](../adr/0008-Generate-brand-assets-from-code-with-graphite-li.md)（`graphite-light` 默认图标、Geist 字标、命名 **ZenPie**）、[ADR-0005](../adr/0005-Keep-node-admin-keys-in-the-OS-keyring-with-a-06.md) 与 [ADR-0012](../adr/0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md)。
3. **根目录 DESIGN.md**：锁定的视觉世界、Token 合约、组件规范、信息架构与页面范围（作为全局 UI/UX 规范的单一事实源；不改写维护者负责的 `docs/architecture/` 架构文档）。
4. **`gpui-kit-design-guides` 与 `gpui-kit`**：`gpui-kit`（当前锁定 `0.13.0`）原生桌面交互习惯、组件 API 签名与生命周期红线。
5. **Vercel Geist 与 Web Interface Guidelines 框架无关条款**：单色 10 阶色阶纪律、4px 间距标尺、排版节奏、焦态、表格 `tabular-nums`、微文案与破坏性操作二次确认。
6. **`emilkowalski/skills` 动效与交互技能集（16 项）**：专职负责动效取舍与删减、多元素编排、中途打断、手势物理、掉帧与布局抖动排查、极端数据压测及品味规则沉淀；与负责整体 UI/UX 视觉与信息架构的 `impeccable` 职责解耦，所有动效实现一律映射到 `gpui-kit` 原语。

## 2. 跨规范冲突裁决表

| 主题 | 上游分歧来源 | ZenPie 统一结论 |
| --- | --- | --- |
| 光标与动作控件 | Web 指南习惯给所有按钮设手型光标、用链接触发操作；`gpui-kit-design-guides` 遵循原生桌面习惯 | 按钮统一用默认箭头光标，仅外部 URL/邮件链接用手型光标与 `Link`；应用内动作全部用 `Button`（含 `ghost`/`outline`）。 |
| 导航与状态持久化 | Web 指南要求用 URL Query 承载 Tab/筛选状态；桌面端无地址栏 | 使用持久窗口、侧栏、标签页与菜单；跨重启界面偏好（主题、窗口几何、节点作用域）落盘至 `config/desktop.json`（见 `crates/zenpie-desktop/src/prefs.rs`）。 |
| 色彩克制与识别度 | Vercel 强调极简黑白单色；Impeccable `Operate` 反对“灰底加随机蓝”的敷衍方案 | 默认中性石墨色阶区分壳体层与内容画布；单一强调色只承担焦点、选中与核心签名结构；红/琥珀/绿语义色只表状态，且必须配图标或文字等非色彩线索；文字级状态文案使用满足 WCAG AA 的 `live-fg`/`warn-fg`/`err-fg`。 |
| 品牌与能力图标 | 第三方图标库默认提供彩色品牌 Logo，临时占位容易退化为手绘 SVG 或带框字母块；Vercel Geist Icons 为专有许可 | 采用零手绘三层图标栈：ZenPie 标志唯一自持于 `assets/brand/`（ADR-0008）；Tier 1A AI 品牌取自 LobeHub Icons（`@lobehub/icons-static-svg`，MIT）；Tier 1B 非 AI 开发工具品牌取自 Simple Icons（`simple-icons`，CC0-1.0），两者均由 `scripts/sync-icons.mjs` 归一化为 24×24 单色 `currentColor`；Tier 2 UI 控件与未知小众 MCP 分类兜底统一取自 `gpui-kit-assets` Lucide（ISC/MIT，经 `icon_assets!` 与 `Assets` 提供）。禁止手绘品牌/通用 SVG、彩色品牌图标与 `[OC]`/`[CC]` 带框字母块。 |
| 表面分层与边框 | Web 卡片偏好大圆角加投影；Geist 与 GPUI 桌面端强调克制几何 | 普通内容区用背景色阶 + 单次 1px 细边框分层，禁止卡片套卡片，禁止叠加半透明边框；投影仅用于浮层（Popover、Menu、Dialog、Sheet）。 |
| 动效决策与实现 | `emil-design-eng` / `animate` 示例基于 CSS 与 Framer Motion；桌面端运行在 GPUI GPU 管线 | 采纳 Emil 决策法则（高频键盘动作 0ms 无动画、普通 UI 过渡 `<= 280ms`、入场强 `ease-out`、退出快于入场、可中途打断）；代码实现只使用 `gpui_kit::component::theme::MotionTokens`、`Animation` 与 `Spring`，不照搬 CSS 属性。 |
| 交互文案与多语言 | Web 指南默认英文 Title Case；ZenPie 桌面端以简体中文为主、术语保留英文 | 按钮用具体“动词+宾语”（如“应用配置变更”而非“确定”）；错误提示必须给出原因与下一步；加载态结尾用 `…`；品牌名固定写作 **ZenPie**；技术 ID/路径/命令用等宽字体，其余正文与数值用无衬线 + 等宽数字对齐。 |
| 验证与截图工具 | Impeccable 的 `detect`/`shot` 面向 HTML/CSS 网页；GPUI 为原生二进制 | 视觉决策原型期可用 Impeccable 决策页；进入 Rust 代码后，行为回归用 `#[gpui_kit::test]` / `TestAppContext` / `VisualTestContext`，单进程多状态真窗实拍与遥测用 `cargo ui-shot`（`--snapshot-dir` + `--story`），交互排障用 `cargo ui-inspector`（`⌘⌥I` / `Ctrl+Shift+I`），调色/圆角/动效用 `--watch-tokens` 0 秒热刷；跳过仅针对 HTML/CSS 的 `impeccable detect`。 |

## 3. 项目级 Skill 索引

所有项目 skill 统一位于 `.agents/skills/`，由 `skills-lock.json` 与 `impeccable` 共同托管，仅在对应阶段按需加载：

| 类别 | Skill | 路径 | 来源与维护方式 | 何时加载 |
| --- | --- | --- | --- | --- |
| **视觉系统与 UI/UX** | `impeccable` | `.agents/skills/impeccable/SKILL.md` | `pbakaus/impeccable`（v4.13.2，CLI 管理） | 专职整体 UI/UX：视觉世界选型（`concept-seed`）、界面简报（`shape`）、新建界面、启发式评审与技术审计（`critique`/`audit`/`polish`）、生成或更新 `DESIGN.md` |
| **GPUI 桌面设计** | `gpui-kit-design-guides` | `.agents/skills/gpui-kit-design-guides/SKILL.md` | `longbridge/gpui-kit`（`skills-lock.json`） | 任何桌面端界面布局、组件选型、间距密度、状态反馈、浮层与文案设计之前 |
| **GPUI 工程实现** | `gpui-kit` | `.agents/skills/gpui-kit/SKILL.md` | `longbridge/gpui-kit`（`skills-lock.json`） | 编写或重构 `crates/zenpie-desktop` 代码、查组件签名、`Entity`/`RenderOnce` 拆分、焦点/快捷键、测试与 `gpui_kit::driver` 截图之前 |
| **动效总控与路由** | `emil-design-eng` / `ask-emil` / `animation-vocabulary` | `.agents/skills/emil-design-eng/SKILL.md` 等 | `emilkowalski/skills`（`skills-lock.json`） | 专职动效总控与交互手感（按压/悬停/浮层原点/Tooltip 宽限）、选择合适动效子技能与统一动效术语 |
| **动效构建与编排** | `animate` / `choreograph` / `gestures` / `apple-design` | `.agents/skills/animate/SKILL.md` 等 | `emilkowalski/skills`（`skills-lock.json`） | 从零构建单组件动效、多元素交错编排、拖拽/手势跟手物理、macOS 流体动效原则（映射到 GPUI `MotionTokens` / `Spring`） |
| **动效审计与减法** | `review-animations` / `improve-animations` / `find-animation-opportunities` / `remove-animations` | `.agents/skills/review-animations/SKILL.md` 等 | `emilkowalski/skills`（`skills-lock.json`） | 逐项审查或全仓审计动效、寻找值得加动效的节点、批量清除拖慢高频操作的冗余动效 |
| **动效稳定性与压测** | `interrupt-ui` / `animation-performance` / `fix-layout-shift` / `break-ui` | `.agents/skills/interrupt-ui/SKILL.md` 等 | `emilkowalski/skills`（`skills-lock.json`） | 压测中途打断（连点/快切不跳变）、定位掉帧与主线程卡顿、消除布局抖动、极端数据压测防破版 |
| **设计纠偏沉淀** | `learn-taste` | `.agents/skills/learn-taste/SKILL.md` | `emilkowalski/skills`（`skills-lock.json`） | 评审收到设计或动效修改意见后，把稳定偏好沉淀为 `DESIGN.md` 规则或自动检查 |
| **仓库治理（自研）** | `technical-writing` | `.agents/skills/technical-writing/SKILL.md` | 本仓库自研 | 编写或修改 `docs/`、README、ADR 与 PR 描述之前 |
| **仓库治理（自研）** | `correct` | `.agents/skills/correct/SKILL.md` | 本仓库自研 | 同类 Agent 错误第二次出现时，将其前置为架构、类型、检查或测试 |
| **仓库治理（自研）** | `no-prose` | `.agents/skills/no-prose/SKILL.md` | 本仓库自研 | 审计并清理过长或与代码重复的文档与规则 |

> **外部参考入口（不入库，按需检索）**：
> - GPUI Kit 官方机器可读索引：`https://gpui-kit.com/llms.txt`（组件 API 支持 `/component/<name>.md`；Context7 ID 为 `/longbridge/gpui-kit`、`/websites/rs_gpui-component_gpui_component`、`/websites/rs_gpui-pre`；离线可选 stdio MCP `npx -y @dishuyl/gpui-kit-mcp`）。
> - Vercel Geist 设计基础：`https://vercel.com/geist/colors.md`、`https://vercel.com/geist/typography.md`、`https://vercel.com/geist/materials.md`。
> - LobeHub Icons（Tier 1A AI 品牌单色图标，MIT 许可）：目录 `https://icons.lobehub.com/`、机器可读技能索引 `https://icons.lobehub.com/skills.md`、静态包 `@lobehub/icons-static-svg`。
> - Simple Icons（Tier 1B 非 AI 开发工具品牌单色图标，CC0-1.0 许可）：目录 `https://simpleicons.org/`、静态包 `simple-icons`。以上两层由 `scripts/sync-icons.mjs` 按锁定版本同步并归一化至 `crates/zenpie-desktop/assets/icons/`，经 `crates/zenpie-desktop/src/icons.rs` 暴露；Tier 2 UI 控件与分类兜底由 `gpui-kit-assets` 内置 Lucide（ISC/MIT，经 `icon_assets!` 与 `Assets`）提供（Vercel Geist Icons 为专有许可，不引入）。

## 4. 标准研发与验收流程

1. **定方向与简报**：按 `impeccable` 的 `Operate` 模式完成视觉世界选型与界面简报（落盘于 Impeccable 工作目录）。
2. **先立 Token 再写组件**：全部色值、字号、圆角、边框、间距与动效参数统一收拢到 `crates/zenpie-desktop/src/tokens.rs` 与主题桥接层，业务视图不出现裸 hex/rgb 字面量。
3. **查真实签名再写视图**：调用 `gpui_kit::component` 前先核对 `gpui-kit` skill 或 `~/.cargo/registry` 源码签名，禁止凭记忆翻译 Web/React API。
4. **行为 + 极端数据 + 真实渲染三重验证**：
   - 运行 `cargo test -p zenpie-desktop` 验证无头状态机、偏好持久化与交互逻辑。
   - 按 `break-ui` 准备极端数据夹具检查截断、换行、零态与窄宽（`960x640` 最小窗口）表现。
   - 使用 `cargo ui-shot`（支持 `--story "workbench,models:drawer,dark:workbench,worst:models"`）在单个进程内连拍浅/深双主题与抽屉态真实窗口 PNG 并输出 `manifest.json` 供逐屏审查；调样式时可配合 `cargo ui-inspector`（`⌘⌥I` / `Ctrl+Shift+I`）与 `cargo ui -- --watch-tokens target/tokens.dev.json` 实现 0 秒免重编热刷。
5. **沉淀规范与运行仓库门禁**：界面成型后生成并同步根目录 DESIGN.md 与 Impeccable 设计元数据，提交前运行：

```bash
npm run context:index
npm run context:test
npm run context:check
```

## 5. 团队成员环境同步

仓库已提交 `.agents/skills/` 与 `skills-lock.json`，克隆后无需重复安装即可在支持 `.agents/skills/` 的工具中使用。需要更新或补齐个人工具（如 Claude Code）时运行：

```bash
# 按 skills-lock.json 校验或恢复托管技能
npx skills install

# 同步或升级 Impeccable 到项目锁定版本
npx impeccable@4.13.2 install -y --scope=project --providers=agents --no-hooks
```

`scripts/context-lint.mjs` 自动豁免 `impeccable` 与 `skills-lock.json` 中登记的第三方托管 skill，其余自研项目 skill 仍强制校验 `disable-model-invocation: true` 与路径有效性。
