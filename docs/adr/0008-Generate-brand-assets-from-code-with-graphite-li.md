---
sources: ["assets/brand/**", scripts/release/package.py, scripts/release/make_dmg.sh]
recheck-when: rebranding or adopting a dedicated design tool pipeline or switching the default desktop accent/icon theme
created: 2026-12-08
---

# Generate brand assets from code with graphite-light default

品牌资产由 [`assets/brand/build.py`](../../assets/brand/build.py) 用代码生成。符号几何、色阶、字标和 App 图标都定义在这个脚本里，`svg/`、`png/`、`icons/`、`web/` 都由它产出，不手绘位图，也不直接描摹 AI 概念稿。字标用 Geist SemiBold 600（SIL OFL 1.1）转成轮廓。名字统一写作 **ZenPie**（P 大写）。

默认配色是 `graphite` 纯石墨色阶，默认 App 图标和 favicon 用 **light**（纸白底加石墨符号）。视觉资产分三档：2D 平涂主 logo、2.5D 渐变大图与图标、32px 以下加宽通道的小尺寸几何。

2026-12-08 把图标和 Cursor 的 2D/2.5D 图标并排看（128/64/32/16px），石墨深色图标在 32px 下容易和对方混淆，改用 `graphite-light` 才能从颜色上分开。

仓库只提交 5 套标准纯色阶（`graphite`、`cobalt`、`indigo`、`ocean`、`midnight`）的 SVG，加上 `graphite` 默认配色的栅格。其余配色的栅格和混色款 `signature` 按需生成：`uv run assets/brand/build.py --all-rasters` 生成所有选中配色的栅格，`--extra signature` 追加扩展配色。

被否决的方案：直接描摹 ChatGPT 生图（路径锚点杂乱，文字变形）；以 Rust 橙为主品牌色（和克制的工具气质不搭）；默认用石墨深色图标（32px 下和 Cursor 混淆）；把 6 套配色的栅格全部提交入库。
