---
name: ZenPie Desktop
description: Clean, calm local Agent Harness control plane anchored by crisp 12-column pixel companions and 4×4 Bayer ordered-dither motion.
colors:
  paper-canvas: "oklch(1 0 0)"
  sidebar-mist: "oklch(0.975 0.003 250)"
  muted-surface: "oklch(0.965 0.003 250)"
  hairline-border: "oklch(0.90 0.004 250)"
  ink-primary: "oklch(0.21 0.006 260)"
  ink-muted: "oklch(0.49 0.012 256)"
  action-ink: "oklch(0.23 0.006 260)"
  action-ink-foreground: "oklch(0.985 0 0)"
  dark-canvas: "oklch(0.185 0.006 260)"
  dark-sidebar: "oklch(0.16 0.006 260)"
  dark-card: "oklch(0.215 0.007 260)"
  dark-border: "oklch(0.32 0.008 260)"
  dark-ink: "oklch(0.945 0.004 255)"
  dark-ink-muted: "oklch(0.68 0.01 255)"
  signal-success: "oklch(0.5 0.085 158)"
  signal-warning: "oklch(0.52 0.095 72)"
  signal-danger: "oklch(0.51 0.13 33)"
  signal-info: "oklch(0.55 0.17 258)"
  focus-ring: "oklch(0.6 0.16 258)"
  sprite-claude: "#d97757"
  sprite-codex: "#7f94f5"
  sprite-gemini: "#45a8c9"
  sprite-pi: "#e3ab3a"
  sprite-neutral-light: "oklch(0.28 0.01 260)"
  sprite-neutral-dark: "oklch(0.85 0.008 255)"
typography:
  page-title:
    fontFamily: "Inter Variable, PingFang SC, Microsoft YaHei, Noto Sans CJK SC, system-ui, sans-serif"
    fontSize: "1.25rem"
    fontWeight: 600
    lineHeight: 1.3
    letterSpacing: "-0.015em"
  row-title:
    fontFamily: "Inter Variable, PingFang SC, Microsoft YaHei, Noto Sans CJK SC, system-ui, sans-serif"
    fontSize: "0.9375rem"
    fontWeight: 600
    lineHeight: 1.35
    letterSpacing: "-0.01em"
  body:
    fontFamily: "Inter Variable, PingFang SC, Microsoft YaHei, Noto Sans CJK SC, system-ui, sans-serif"
    fontSize: "0.875rem"
    fontWeight: 400
    lineHeight: 1.45
  meta:
    fontFamily: "Inter Variable, PingFang SC, Microsoft YaHei, Noto Sans CJK SC, system-ui, sans-serif"
    fontSize: "0.8125rem"
    fontWeight: 400
    lineHeight: 1.4
  caption:
    fontFamily: "Inter Variable, PingFang SC, Microsoft YaHei, Noto Sans CJK SC, system-ui, sans-serif"
    fontSize: "0.75rem"
    fontWeight: 500
    lineHeight: 1.3
rounded:
  pixel: "0px"
  xs: "2px"
  sm: "7.2px"
  md: "9.2px"
  lg: "11.2px"
  xl: "15.2px"
  drawer: "20px"
  pill: "9999px"
spacing:
  xs: "4px"
  sm: "8px"
  md: "12px"
  lg: "16px"
  xl: "24px"
components:
  button-primary:
    backgroundColor: "{colors.action-ink}"
    textColor: "{colors.action-ink-foreground}"
    rounded: "{rounded.md}"
    padding: "6px 12px"
    height: "32px"
  button-secondary:
    backgroundColor: "{colors.muted-surface}"
    textColor: "{colors.ink-primary}"
    rounded: "{rounded.md}"
    padding: "6px 12px"
    height: "32px"
  switch-primary:
    backgroundColor: "{colors.action-ink}"
    textColor: "{colors.action-ink-foreground}"
    rounded: "{rounded.pill}"
    width: "36px"
    height: "20px"
  agent-row:
    backgroundColor: "{colors.paper-canvas}"
    textColor: "{colors.ink-primary}"
    padding: "0px 12px"
    height: "80px"
  agent-row-dense:
    backgroundColor: "{colors.paper-canvas}"
    textColor: "{colors.ink-primary}"
    padding: "0px 12px"
    height: "64px"
  form-row:
    backgroundColor: "{colors.paper-canvas}"
    textColor: "{colors.ink-primary}"
    padding: "10px 0px"
    height: "52px"
  matrix-row:
    backgroundColor: "{colors.paper-canvas}"
    textColor: "{colors.ink-primary}"
    height: "44px"
  detail-row:
    backgroundColor: "{colors.paper-canvas}"
    textColor: "{colors.ink-primary}"
    padding: "8px 14px"
    height: "52px"
  matrix-cell:
    backgroundColor: "{colors.paper-canvas}"
    textColor: "{colors.ink-primary}"
    rounded: "{rounded.md}"
    height: "40px"
  drawer-shell:
    backgroundColor: "{colors.paper-canvas}"
    textColor: "{colors.ink-primary}"
    rounded: "{rounded.drawer}"
    width: "440px"
  toast-card:
    backgroundColor: "{colors.paper-canvas}"
    textColor: "{colors.ink-primary}"
    rounded: "{rounded.xl}"
    padding: "10px 10px 10px 16px"
---

# Design System: ZenPie Desktop

## Overview

**Creative North Star: "The Quiet Workbench"**

ZenPie Desktop is an engineering control plane built to stay calm, airy, and legible across 2 to 9+ concurrent AI coding agents. Every screen strips away decorative boxes, marketing banners, and dashboard chrome in favor of neutral paper-and-slate surfaces, crisp hairline structure, and self-evident inline controls.

Its unmistakable personality comes from one focused craft seam: **12-column pixel-art Agent companions paired with 4×4 Bayer ordered-dither motion**. At rest, the window is completely still (0% CPU, zero running timers) and reads like a precision native utility. When an operator flips a switch, toggles a capability in the Tools matrix, or routes a live request, the pixel sprites and ordered-dither ripples respond with tactile, weight-matched feedback—ceremonial and nostalgic on heavyweight Agent power-ups, brisk and crisp on lightweight matrix cells.

**Key Characteristics:**
- Neutral OKLCH paper (Light) and charcoal-slate (Dark) canvases where color is reserved for pixel agents and semantic status.
- Unboxed pixel-art switches and hairline-separated list rows instead of dense bordered card grids.
- Strict 4×4 Bayer ordered-dither grammar unifying toasts, waiting indicators, Agent boot/sleep rituals, and matrix pops.
- Zero-idle-CPU discipline: `off` and `idle` states run zero animation frames or timers; `prefers-reduced-motion: reduce` collapses all transitions cleanly.
- Transparent, reversible controls: destructive actions carry an 8-second undoable dither toast (`⌘Z`), first-time agent takeover previews config diffs before writing, and local stdio MCP defaults to zero agents enabled.

## Colors

The palette is strictly monochrome-neutral for all structural chrome so the curated pixel agent hues and semantic alerts carry immediate visual weight in both Light and Dark themes.

### Primary & Action Ink
- **Action Ink** (`oklch(0.23 0.006 260)` Light / `oklch(0.945 0.004 255)` Dark): Primary buttons, active switch tracks, and filled quota bars. Uses high-polarity inverted foreground (`oklch(0.985 0 0)` Light / `oklch(0.185 0.006 260)` Dark) so active switches stay unmistakable in Dark mode.
- **Focus Ring** (`oklch(0.6 0.16 258)` Light / `oklch(0.66 0.16 258)` Dark): Drawn inside scrollable surfaces (`outline-offset: -2px`) so focus rings are never clipped at container edges.

### Neutral Surfaces
- **Paper Canvas** (`oklch(1 0 0)` Light / `oklch(0.185 0.006 260)` Dark): Primary workspace background.
- **Sidebar Mist** (`oklch(0.975 0.003 250)` Light / `oklch(0.16 0.006 260)` Dark): Left navigation rail and subtle secondary chrome.
- **Muted Surface** (`oklch(0.965 0.003 250)` Light / `oklch(0.25 0.008 260)` Dark): Secondary buttons, inactive pills, hover states, and progress track troughs.
- **Hairline Border** (`oklch(0.90 0.004 250)` Light / `oklch(0.32 0.008 260)` Dark): Single-pixel dividers between rows and drawers.
- **Primary & Muted Ink** (`oklch(0.21 0.006 260)` / `oklch(0.49 0.012 256)` Light; `oklch(0.945 0.004 255)` / `oklch(0.68 0.01 255)` Dark): High-contrast primary labels paired with calm metadata text.

### Semantic Status
- **Signal Success** (`oklch(0.5 0.085 158)` Light / `oklch(0.75 0.095 158)` Dark): Backup/restore confirmation receipts, `completed` sparkle, and healthy states (paired with soft tint backgrounds).
- **Signal Warning** (`oklch(0.52 0.095 72)` Light / `oklch(0.8 0.095 80)` Dark): Local process execution notices, plugin permission warnings, and pending edits.
- **Signal Danger** (`oklch(0.51 0.13 33)` Light / `oklch(0.72 0.12 33)` Dark text; solid button fill `--destructive-solid`: `oklch(0.49 0.16 28)` Dark for ≥ 4.5:1 WCAG AA contrast with white text): Failed requests (`× ×` + `!`), low quota (`< 20%` remaining), and destructive actions.
- **Signal Info** (`oklch(0.55 0.17 258)` Light / `oklch(0.68 0.16 258)` Dark): Loading marks and informational toasts.

### Curated Pixel Companion Hues
- Hand-tuned calm brand colors for core agents (`#d97757` Claude, `#7f94f5` Codex, `#45a8c9` Gemini, `#e3ab3a` Pi, `#6e8fe8` Copilot, `#7d78e6` Qwen, `#5b8fd9` Kimi, `#5da684` Aider, `#d69054` Goose, `#cc7496` Crush, `#6b9ec2` Cline, `#4f93e6` Antigravity, `#a27be8` Kiro, `#45bd86` Trae, `#5f7fd6` Zed, `#e0679a` Oh My Pi, `#e58a4f` Freehand), plus adaptive dark-ink/light-silver polarity (`oklch(0.28 0.01 260)` Light / `oklch(0.85 0.008 255)` Dark) for monochrome agents (`OpenCode`, `Cursor`, `Roo Code`, and neutral fallbacks).

### Named Rules
**The Unboxed Polarity Rule.** Never wrap pixel agent switches in boxes, borders, or green checkmarks to force legibility; differentiate states through solid fill versus quiet `4px` dormant pixel dot and theme-adaptive tonal polarity.

**The Color Restraint Rule.** Keep structural UI strictly neutral; chromatic color enters the page only through pixel agent sprites, vendor marks, and semantic notices.

## Typography

**Display / Body / Meta Fonts:** `Inter Variable` with native Simplified Chinese fallbacks (`PingFang SC`, `Microsoft YaHei`, `Noto Sans CJK SC`, `system-ui`, `sans-serif`). Crisp optical hierarchy relies on weight and subtle size steps rather than oversized hero display text.

### Hierarchy
- **Page Title** (600 weight, 20px / 1.3 line-height, -0.015em tracking): Top-level page headers (`Agent`, `工具`, `供应商`), concise factual labels of ≤ 10 Chinese characters.
- **Row Title** (600 weight, 15.5px / 1.35 line-height, -0.01em tracking): Primary entity names in Agent, Vendor, and model-group rows; 14px in dense lists. Matrix rows use 13.5px, and two-line detail rows use 13px over 12px.
- **Body** (400 weight, 14px / 1.45 line-height): Default workspace text, form labels, drawer body copy, and buttons.
- **Meta** (400 weight, 13px / 1.4 line-height): Row subtitles, quota readouts (`剩余 78% · 5小时`), config paths, and notices.
- **Caption** (500 weight, 12px / 1.3 line-height): Tool counts (`5 个工具`), dense table column headers, and filter counts; never drop below 12px.

### Named Rules
**The Tabular Stability Rule.** Every live counter, elapsed second, quota percentage, token count, and sync count uses `tabular-nums` so dynamic updates never jitter neighboring columns.

**The Standardized Copy & Structure Rule.** Use complete, standard Simplified Chinese technical terms (`输入` / `输出`, `首字延迟`, `生成速度`, `节省`) rather than distorted shorthand (`入` / `出`, `P50 首字`, `首字 TTFT`), and never expose internal UI design metaphors (such as `像素公仔` or `开机涟漪`) in user-facing copy. Convey multi-dimensional data through aligned columns, generous spacing, and structured floating readout cards instead of chaining values with `·` delimiters, and never repeat an explanation on the same carrier or leave empty-state placeholders visible beneath an active creation form.

## Layout

- **Application Shell:** Two-column desktop frame with a `176px` left navigation rail (`--sidebar`, housing the `ZenPie` wordmark with its version, the `WorkspaceSwitcher`, and the navigation items on one shared left edge, with no logo mark) and a fluid scrollable main canvas (`--background`), collapsing to a responsive horizontal top navigation strip at `≤ 960px` so the minimum `860×520` window retains full workspace width.
- **Unit Grid (`AgentsPage` & `VendorsPage`):** 7-column aligned grid (`56px` mascot stage, flexible name/status, model picker, channel/quota, `78px` tool-count link + optional partial-sync cue, `74px` configure button, `40px` switch) with `12px` column gaps; below `940px` the `extra` column hides cleanly since it lives in the drawer. Model specs (such as `1M` context) stay inside the Model Picker rather than mixing under the channel column.
- **Row Scale:** Every list row belongs to one of these tiers (`src/row-scale.ts` holds the first). Heights are minimums, so a row grows when its text wraps.

  | Tier | Rows | Height | Title | Sprite box |
  | --- | --- | --- | --- | --- |
  | Entity | Agents, vendors, model groups | `80px` (`64px` dense) | `15.5px` (`14px` dense) | `38px` (`30px` dense) |
  | Form | Settings and form rows | `52px` | `14px` | none |
  | Detail (two lines) | Live request logs, usage tables | `52px` | `13px` over `12px`, `2px` apart | none |
  | Matrix (one line) | Tools | `44px` | `13.5px` | none |

- **Adaptive Density:** An entity list turns dense once it shows `≥ 6` rows. On `AgentsPage` only **added** agents count; agents that were only detected never shrink the ones in use.
- **Detected Agents (`AgentsPage`):** Once an agent is in use the list holds only agents that were added. Everything that can still be added lives in one borderless strip below it (`bg-secondary/55`): `本机可用`, up to 4 pixel capsules (best-known agents first) that open the add confirmation, and `+N 更多与添加 ›` for the full drawer, where a detected agent can also be hidden. Before the first agent is added, detected ones show as rows with a primary `添加`: 4 at first, the rest behind an inline switch.
- **Tool Matrix (`ToolsPage`):** Fluid left type/kit sidebar paired with a horizontally resilient capability matrix (`AGENT_MIN = 52px` per agent column) supporting 9+ agents without clipping.
- **Scrollbars:** Native scrollbars are hidden everywhere, so no platform ever draws a grey gutter. Every long vertical box (`Scroll`, the navigation rail, the kit rail, `Menu`, the model list, `Select`, `Sheet`, `Dialog`) scrolls inside a `ScrollArea`, whose thin thumb floats over the content and takes no width: invisible at rest, it fades in while the box scrolls or the pointer is at its right edge. Horizontal strips and short menus (fewer than 8 options shown, even when they scroll) show none.
- **Scroll Anchoring:** Folding/expanding sections or opening drawers never shifts the user's vertical anchor point.

## Elevation & Depth

Main surfaces are flat and separated by tonal steps (`--sidebar` vs `--background`) and `1px` hairlines (`--border`). Structural shadows are reserved exclusively for floating layers above the workspace:
- **Drawer & Toast Elevation:** Soft directional drop shadow (`0 10px 15px -3px rgba(0,0,0,0.05)` Light / `rgba(0,0,0,0.30)` Dark) paired with a crisp `1px` `--border` outline.
- **Row Hover & Active Selection:** Pure tonal tint (`bg-accent/45` on hover, `bg-accent` when the row's drawer is open) with zero shadow change.

## Shapes

- **Base Radius (`0.7rem` / `11.2px`):** Calm industrial geometry scaling cleanly from `7.2px` (small controls) and `9.2px` (buttons, inputs, matrix cells) to `11.2px` / `15.2px` (cards, toasts), `20px` (floating right-hand drawer), and full pills (`9999px`) for toggle switches.
- **Concentric Corners:** A rounded box inside another takes the outer radius minus the padding between them (`r = R - p`), and never less than `4px`.
- **Zero-Radius Pixel Grammar (`0px`):** All pixel sprites (`shape-rendering: crispEdges`), `4px` dormant matrix dots (`1px` corner), progress bar tracks (`2px`), and `4×4` Bayer dither cells keep crisp rectilinear edges to contrast cleanly against the softly rounded chrome.

## Components

### Buttons (`Button`)
Clean tactile controls with zero drop shadows and subtle active compression (`scale(0.97)`).
- **Primary:** Action Ink fill with inverted foreground (`height: 32px`, `padding: 6px 12px`, `9.2px` radius).
- **Secondary:** Muted Surface fill with Primary Ink label; used for row-level `配置 >` triggers and non-destructive actions.
- **Ghost & Destructive:** Transparent hover-tint actions for drawer footers (`停用并还原`, `删除`).

### Toggle Switch (`Switch`)
Pill track (`36×20px`) with smooth `cubic-bezier(0.22, 1, 0.36, 1)` travel and zero overshoot bounce. In Dark mode, the checked track switches to bright primary ink while the thumb flips to deep charcoal (`dark:not-data-checked:bg-foreground/75`) for unmistakable contrast.

### Pixel Agent Companion (`AgentPic` + `sprites.ts` + `motion.ts`)
Our signature visual anchor: 20 curated 12-column pixel sprites (`Claude`, `Codex`, `Pi`, `Gemini`, `OpenCode`, `Copilot`, `Qwen`, `Kimi`, `Aider`, `Goose`, `Crush`, `Cursor`, `Cline`, `Antigravity`, `Kiro`, `Trae`, `Zed`, `Roo Code`, `Oh My Pi`, `Freehand`) plus a cohesive 6-body brand-color-extracted fallback family for arbitrary third-party plugins.
- **Non-Overlapping Stage:** In list rows and drawer headers (`stage={true}`), sprites render inside a dedicated `18×13.5` `viewBox` so routing accessories (`thinking` bubbles, `tool` gear, `answering` wave bars, `completed` sparkle, `failed` `!`, sleep `z`) never collide with adjacent agent names.
- **Routing Lifecycle States:** `off` (outline + closed eyes, 0 CPU), `idle` (solid + vertical eyes, 0 CPU, clickable idle-poke Easter egg), `routing` (eye scan + 3 stepped signal dots), `thinking` (3 stepped thought bubbles), `tool` (0.45px tap + stepped 3×3 pixel block), `answering` (talking mouth + dual wave bars), `completed` (900ms `^ ^` smile + green sparkle + micro-hop), `failed` (185ms horizontal shake then static `× ×` + red `!`, held 8s or until next request). Active routing phases share one 135ms stepped heartbeat (`0` timers when all agents are idle/off) with an 800ms minimum dwell floor.

### Weight-Matched Switch Rituals
**The Proportional Ritual Rule.** Animation duration and choreography scale strictly to the operational weight of the switch, never blocking rapid clicks and always reversing smoothly from mid-flight progress.
- **Heavyweight Agent Power Switch (~560ms boot / ~470ms sleep):** Turning an Agent ON sweeps a subtle `4×4` Bayer ordered-dither wave across the row canvas in the agent's color while its sprite materializes pixel-by-pixel bottom-to-top (`closed → drowsy → awake → blink` + spring settle) and row details (`ModelPicker`, `QuotaBar` fill, sync summary) ride the wave into place. Turning OFF reverses the Bayer dissolve with drowsy eyes and a tiny rising pixel `z`, followed by a green restore confirmation receipt.
- **Lightweight Tool Matrix Switch (`AgentSwitch`, Variant A, ~230ms boot / ~170ms sleep):** Unenabled cells rest as quiet `4px` pixel dots, reveal a seam-free translucent ghost silhouette on row/cell hover, emit a crisp 8-pixel outward micro-ripple + 4-step Bayer materialize + satisfied blink on enable, and dissolve briskly back to a dot on disable. Kits are strictly binary ON/OFF (no partial-kit badge).

### Quota Bar (`QuotaBar`)
Compact `6px` progress bar (`role="progressbar"`, max width `164px`) paired with unified remaining-percentage copy (`剩余 X% · 窗口`), turning `Signal Danger` below `20%` remaining. Shared semantics across Main Window and native Menu Bar.

**Reset times** are local clock times, never countdowns, so they stay true without a timer: `13:00 重置` today, `明日 02:15 重置` when it falls past midnight within 24 hours, `1月3日 09:00 重置` beyond that (`Resets 13:00`, `Resets tomorrow, 02:15`, `Resets Jan 3, 09:00`). The exact time left is in the desktop `title` only. They sit a shade below the percentage: `muted-foreground` at 75% on light, 90% on dark to stay at or above 4.5:1.

### Slide-Over Drawer (`Drawer`)
Single persistent right-hand panel (`max-width: 440px`) sliding via GPU `translate` (`240ms/280ms cubic-bezier(0.32, 0.72, 0, 1)`) with in-place content swap (`140ms`). Houses agent takeover scope (`接管范围` with direct `管理规则与工具` jump) and diffs, vendor keys, MCP connection/manual probe (`测试连接` / `重新测试` / `可用工具`), and dirty-guarded global rules (`⌘S` save + unsaved leave prompt). Async refreshes keep existing lists visible in place at reduced opacity with an inline 9-cell dither indicator instead of wiping the surface blank; closing drawers keep their content frozen until the 260ms exit slide completes.

**No scrim.** The page beside an open drawer stays live. `DrawerHost` sorts each press outside the drawer at the top of the document (`placeOfPress` and `resolvePagePress` in `src/drawer-state.ts`):
- A control (navigation, switch, picker, search) does its own work.
- Another row swaps the content in one press while the frame stays still.
- Blank ground or the page header closes the drawer. Dragging the window by the header does not.
- A menu, dialog, or toast above the page never closes the drawer.

**Drafts.** Text that was typed but not saved holds the drawer. Closing, swapping, or leaving the page first asks `继续编辑` or `放弃` inside the drawer. A form reports its draft through `useDraft`. Every create drawer closes itself once the item is created.

### Three-Layer Disclosure (`Facts` + `Fold`)
Drawers and settings sections never list more than 6 `Label: Value` rows of equal weight in a row. They read top to bottom in three layers:
1. **Primary controls:** What people come to change, such as the model or the agents a tool is on for, always visible.
2. **Status block (`Facts`):** 2 or 3 columns of current state on a borderless soft fill (`bg-secondary/40`). A value that leads somewhere is a button.
3. **Folds (`Fold`, grouped by `Folds`):** Rarely used groups, closed at rest, set apart by a soft line and a quieter `13px` title. The header carries a summary, so the current value reads without opening it.

Errors and warnings never go inside a closed fold. A fold that holds something required and missing opens by itself.

Folding is for groups that are long or rare. Before adding a fold, check these cases:
- **A setting has a home.** Put it with its topic instead: `减弱动态` is under appearance and `隐私保护` is under system.
- **The group belongs to a card.** Make it the last row of that card, and open it inside the card. `更新策略` is the last row of the update card.
- **The value is a short list.** Show it as chips with a quiet `编辑` that turns the same row into a field. The no-proxy list works this way, and it is hidden while the mode is `直连`.

**Fixed above, growing below.** In the vendor drawer, the models, the quota and the connection settings come first. The keys or accounts and their strategy follow below a soft line. A list that grows never moves a setting that does not.

### Ordered-Dither Toast (`Toast`)
Bottom-center floating notification (`376px` uniform stack width, `limit: 3`) whose title resolves through `4×4` Bayer dither cells with a live countdown bar (`8s` undo window backed by Rust `remaining_ms` + global `⌘Z` shortcut). Every animated glyph sits inside an anchor-width `inline-grid` slot (`whitespace-pre-wrap break-words`) so 1-line and multi-line CJK/Latin toasts maintain identical line wraps across enter, update, settle, and exit with zero line-count jumping; the 2×2 Bayer status mark locks to line 1 while close/undo controls stay vertically centered.

### State Scope Boundary (Multi-Node Switching)
Every piece of desktop state belongs strictly to one of three tiers:
1. **App-Local (global to this desktop client, persisted locally, never overwritten by remote nodes):** appearance theme (`light`/`dark`/`system`), reduced motion, privacy masking (`hideAccounts`), close-to-tray, autostart, CLI installation, app OTA updates, Git sync, saved remote node registry, favorite models, and tool kits.
2. **Per-Workspace Working Context (remembered per node for the session):** active primary tab (local defaults to `Agent`; remote defaults to `供应商`) and sub-view (`工具` filter, `供应商`/`模型路由`, `设置` section excluding the transient `节点与同步` switcher page).
3. **Stateless Transient UI (always cleared on node switch):** open drawers, unsaved form drafts, search/filter inputs, pagination, expanded trace rows, inline delete confirmations, and transient notices.

### Unified Notice & Signal System (`Notice`)
Grounded in Vercel Geist's `<Note>` / `<Banner>` discipline so alerts never shout or turn into dead-end yellow banners:
- **Neutral Guidance (`tone="muted"`):** Missing optional capabilities or setup prerequisites (e.g., usage tracker plugin or router plugin not installed, no provider configured yet). Rendered on a calm `border bg-muted/45` hairline row with an `InfoIcon`—never amber warning color—and paired with a **single inline CTA** (`安装用量插件`, `安装路由插件`, `添加供应商`). When a page remains partially useful without the plugin (such as `实时` showing live in-flight requests), tuck the guidance cleanly inside the affected subsection's empty state rather than floating an orphan top banner.
  A missing local gateway is the one prerequisite that blocks every page, so its guidance sits at the top of the page (`danger` once an install failed) and steps aside in `设置 → 本机应用`, which has its own install row.
- **Risk Warning (`tone="warn"`):** Reserved strictly for genuine security boundaries or irreversible prerequisites (e.g., local stdio MCP running outside the plugin sandbox, missing `git` binary for sync). Placed inline beside the affected control or drawer, never as a page-wide top banner.
- **Active Error (`tone="danger"`):** Reserved strictly for failed operations or blocking errors (HTTP 4xx/5xx traces, model fetch failures, plugin install errors, validation faults). Placed beside the failing source and cleared automatically once resolved.
- **Transient Receipts (`Toast` / inline 2s text):** Completed saves, restores, and additions report via the 4×4 dither Toast or inline `已保存` text rather than persistent green blocks. Only the pre-takeover backup guarantee inside the Agent confirmation drawer keeps a calm `tone="ok"` note.
- **Non-Dismissible Rule:** Never add ad-hoc `×` dismiss buttons to `<Notice>`. If a notice can be dismissed without changing the underlying state, it does not belong as a notice; fold it into empty-state copy or remove it. Limit each card or section to at most one `<Notice>`.

### Model Routing & Observability IA
- **Model Routing (`供应商` → `模型路由`):** Model routes orchestrate multiple vendor models into one resilient virtual model for agents. They live under a segmented tab inside `供应商` (`供应商 | 模型路由`)—never mixed flat into the vendor list and never buried under system `设置`—and appear as a dedicated `模型路由` group inside `AgentModelPicker` with a direct footer jump (`管理模型路由`).
- **Live Requests (`实时`) & Usage (`用量`):** Modeled on Vercel AI Gateway Logs/Observability with quiet monochrome precision: aligned tabular columns, `200 ↻` fallback marker, live & per-request `TPS` (calculated from first token to end, excluding TTFT), `TTFT`, `输入 / 输出`, `缓存 %`, mini `Context Window` fill bar, inline row expansion with routing hops waterfall, and unified 4-cell hairlined KPI strips.
- **Break-UI Resilience (High-Volume & Sparse States):** Progressive disclosure keeps light states calm and heavy states operable—`实时` hides search/Agent filter below 6 logs and pagination below 16 logs, caps concurrent in-flight containers above 3 requests with compact rows + internal scroll; `用量` normalizes `今日` to 24 fixed hourly slots (`00:00`–`23:00` with faint 2px empty-slot baselines) and `近 7 天` / `近 30 天` to full calendar-day slots so sparse and continuous loads share one truthful timeline, and folds breakdown tables beyond 10 rows behind an inline `展开全部` footer.

### Native Menu Bar Panel (`zenpie --tray`, B+ Cross-Platform Architecture)
Cross-platform pure-Rust telemetry and unified `QuotaAdapter` layer (`TraySummary`) shared across macOS, Windows, and Linux; macOS renders a zero-WebView native AppKit + CoreGraphics popover (`372pt` wide, `< 5ms` toggle, `~25 MiB` idle, `NSVisualEffectView` vibrancy live, Light/Dark adaptive), while Windows/Linux stay lightweight with native system tray menus reading the same `TraySummary`:
- **Apple-Level Native Polish & 3-Tier Icon Ecosystem:** Built-in curated `@lobehub` 64×64 Retina PNGs cover the top 10 mainstream providers (template-tinted for monochrome marks like OpenAI/OpenRouter/Kimi); any other official or third-party plugin's `icon.svg` from `UiSnapshot.marks` is dynamically rasterized & cached at runtime via pure-Rust `resvg` (default features disabled, zero C deps) with automatic monochrome dark-mode tinting; unbranded custom relay URLs fall back to a calm monogram badge. Paired with fine-stroke (`Light`) SF Symbol top-right icon buttons (`刷新数据`, `打开 ZenPie`, `退出 ZenPie`) with `NSTrackingArea` soft hover pills, true `SF Mono` model/telemetry typography, and 10%-tinted semantic status micro-pills (`回答中`, `调用工具`, `200 ↻`, `429`).
- **Live Routing with Input & Cache (`InFlightRequest`):** Displays up to **3** active requests (20 curated + deterministic fallback pixel sprites) with `tok/s`, `TTFT`, live `↑输入 缓存X%` (whenever emitted by the stream protocol, e.g. Anthropic `message_start`, never fabricated when absent), `↓~输出`, and elapsed time; caps overflow behind clickable `还有 N 个 ›`, and falls back to latest **2** traces or a single quiet idle line.
- **Unified Multi-Window `QuotaAdapter`:** Maps any plugin's `ProviderQuotaSnapshot` into 3 canonical display primitives without per-vendor UI code: (1) `Meters` (single or multi-window subscription bars such as `5小时` + `本周` with their reset times, aligned on one fixed vertical rail, capped at 2 primary windows + `+N` in tray and full windows on `UsagePage`); (2) `Balance` (prepaid wallet figures like `¥86.40` / `$23.75` without fake progress bars); (3) `Fallback` (configured model count or error). Sorted by `< 20%` warning first, then ascending remaining %, capped at 4 providers (`查看全部 N 个 ›`).
- **1-Click Range Cycler Footer:** Optional whisper footer shown only when usage observer is active and `requests > 0`; clicking the left pill cycles `今日 → 近 7 天 → 近 30 天` in place without popup dropdown chrome, paired with `$费用  总Token  缓存 X%  N 次`.

## Do's and Don'ts

### Do:
- **Do** keep `off` and `idle` states at strictly 0% CPU with zero active `setInterval` or `requestAnimationFrame` loops.
- **Do** honor `prefers-reduced-motion: reduce` across every CSS transition, canvas ripple, WAAPI impulse, and pixel heartbeat.
- **Do** keep all matrix pixel switches unboxed, resting OFF cells as `4px` pixel dots (`--face-dot`) that reveal a translucent ghost silhouette on row/cell hover.
- **Do** preview config diffs before writing on first-time agent takeover, default local stdio MCP servers to `0` enabled agents, and require explicit user action before probing local MCP commands.
- **Do** add new mainstream Agent Harnesses to the curated 12-column sprite registry (`apps/desktop-ui/src/sprites.ts`) rather than letting complex thin-stroke SVGs rasterize into jagged blobs.
- **Do** keep all copy aligned with `scripts/check-words.py` (Simplified Chinese primary, no `'它'`, no trailing periods on short notices, unified `剩余 X%` quota phrasing).

### Don't:
- **Don't** replace pixel-character matrix switches with generic checkboxes, or wrap them in bordered tiles or green checkmark badges.
- **Don't** put a scrim, visible or transparent, behind the drawer; it costs a second click to reach the next row.
- **Don't** introduce a "partially enabled kit" state; kits apply binary ON/OFF semantics per agent.
- **Don't** allow third-party plugins to supply executable animation code or custom render scripts; the desktop core owns 100% of sprite rendering and motion.
- **Don't** hide risk-relevant paths or commands inside hover-only `title` tooltips; render them inline or in expandable disclosures.
- **Don't** display hardcoded placeholder metrics (such as `$0.00 / 0 / 0`) when real backend data is unavailable; omit or switch to truthful empty/fallback copy.
