---
version: 1
slug: "crates-zenpie-desktop-src-ui-shell-rs"
primary_target: "crates/zenpie-desktop/src/ui/shell.rs"
related_targets: ["crates/zenpie-desktop/src/ui/workbench.rs","crates/zenpie-desktop/src/ui/models.rs","crates/zenpie-desktop/src/ui/capabilities.rs","crates/zenpie-desktop/src/ui/plugins_view.rs","crates/zenpie-desktop/src/ui/runtime_console.rs","crates/zenpie-desktop/src/ui/system_drawer.rs","crates/zenpie-desktop/src/ui/sync_modal.rs"]
---

# ZenPie Desktop Workbench Surface Brief

- **Visitor mode:** Operate
- **Platform:** Native Rust GPUI desktop application (`crates/zenpie-desktop`, `gpui-kit` 0.13.0)
- **Visual truth loop:** `cargo ui-shot` multi-state 2× Retina window captures into the gitignored local review directory + `cargo ui-inspector` + `--watch-tokens` hot-reload (HTML/CSS `impeccable detect` and browser overlays do not apply to native Rust GPUI code; see `docs/guides/desktop-ui-workflow.md`).

## Scope & Primary Tasks
Single-workbench desktop control plane (`crates/zenpie-desktop/src/ui/shell.rs`) with four top-level tabs (`工作台 / 模型 / 能力 / 插件`), a top-right Runtime Console status capsule (`runtime_console.rs`), a right-edge System Drawer (`system_drawer.rs`), a bottom floating Global Staging Bar triggering `SyncDiffModal` (`sync_modal.rs`), and a Command Palette (`⌘K`). Developers manage local multi-Agent takeover (`workbench.rs`), provider key pools and fallback routing (`models.rs`), MCP/Skills/CLI/Global Rules assignments (`capabilities.rs`), and official/community plugins (`plugins_view.rs`).

## Direction contract

- **THESIS:** A quiet precision instrument workbench (`工作台`) anchored by a single real-event Orrery (`天体仪`), refusing card-grid dashboards, per-resource-type top tabs, and decorative telemetry.
- **OWN-WORLD:** Monochrome graphite surfaces (`bench` `#FAFAFA` / `#0A0A0B`, `slab` `#FFFFFF` / `#111113`, `cosmos` `#F4F4F5` / `#040406`), 1px `line` hairlines, status-only semantics (`live` / `warn` / `err` paired with WCAG AA `*-fg` text and second cues), Geist + Geist Mono + one Geist Pixel Square readout per page, and zero-hand-drawn 3-layer monochrome icons (`DESIGN.md`).
- **STORY:** Developers immediately read live routing health in the Orrery, pick an Agent to configure primary/fallback models and capabilities in <=3 steps, preview exact native config diffs in the global staging flow before writing disk, and drill across views with `⌘[` return context.
- **FIRST VIEWPORT:** 44px top bar (4 left tabs + right live status capsule + theme/system/command triggers), top Orrery Hero (`expanded` or `operational` pose with halftone dot seam), and below it the split Agent sidebar + single-box 2D model picker + capability checkbox matrix, with a fixed-slot bottom staging bar only when staged changes exist.
- **FORM:** Code-led native GPUI desktop workbench (`seed: none (pinned)` — `"天球和谐（Harmonia Mundi）"` in `DESIGN.md`).
- **FINISH:** unreviewed and undocumented is unfinished; this build ends with the finish review, the verdict, DESIGN.md, and every shipping raster carrying its provenance.
