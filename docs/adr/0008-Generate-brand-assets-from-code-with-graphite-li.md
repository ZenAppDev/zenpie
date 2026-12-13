---
sources: ["assets/brand/**", scripts/release/package.py, scripts/release/make_dmg.sh]
recheck-when: rebranding or adopting a dedicated design tool pipeline or switching the default desktop accent/icon theme
created: 2026-12-08
---

# Generate brand assets from code with graphite-light default

品牌资产由 `assets/brand/build.py` 参数化代码单源生成，不手绘位图也不直接描摹 AI 概念稿；字标采用 Geist SemiBold 600（SIL OFL 1.1）转轮廓，命名统一为 **ZenPie**（P 大写）。

默认配色采用 `graphite` 纯石墨色阶，默认 App 图标与 favicon 采用 **light**（纸白底 + 石墨符号）。视觉资产按 2D 平涂主 logo、2.5D 渐变大图与图标、`≤32px` 加宽通道小尺寸几何三档分层。2026-12-08 与 Cursor 2D/2.5D 图标并排货架实测（128/64/32/16px）发现，石墨深色图标在 32px 下极易与对方混淆。改用 `graphite-light` 可在视觉上反向区分。仓库默认提交 5 套标准纯色阶（`graphite`、`cobalt`、`indigo`、`ocean`、`midnight`）的全部 SVG，加上 `graphite` 默认配色的栅格，共 148 个文件 3.86 MB；其余配色的栅格与混色款 `signature` 按需生成。

被否决的方案：直接描摹 ChatGPT 生图（路径锚点杂乱、文字变形）；以 Rust 橙为主品牌色（与克制工具气质不搭）；默认采用石墨深色图标（32px 下与 Cursor 混淆）；将 6 套配色全量栅格提交入库（占 11 MB）。
