---
sources: [crates/zenpie-desktop/Cargo.toml, "crates/zenpie-desktop/src/**"]
recheck-when: "ZenPie targets VMs, remote desktops or GPU-less machines as a primary scene, or CPUI ships spring motion, reduced-motion API and image painting at a stable release"
created: 2026-12-12
---

# Keep desktop on gpui-kit GPU rendering instead of migrating to CPUI

## 背景

上游 0.0.3 把桌面端从 gpui-kit（显卡绘制）迁到了 CPUI（`cpui` 0.2.1，git 开发分支，CPU 立即模式绘制）。本项目的桌面端仍在 `gpui-kit = "=0.13.0"` 上，产品方向以本项目的 `PRODUCT.md` 和 `DESIGN.md` 为准，不以与上游保持一致为目标。

## 结论

桌面端继续使用 gpui-kit，不迁移到 CPUI。

依据是 2026-12-12 在 macOS、120Hz 屏幕上做的对比实验，复现目录为 `/tmp/cpui-spike`：

- CPUI 渲染动画首页时达到 119 帧/秒、43MB 内存，但持续动画占约 64% 单核 CPU，测试窗口为 1400×847。
- CPU 绘制的开销随像素数增长，高分屏和大窗口下更高。
- gpui-kit 的同场景为约 60 帧/秒、约 50% 单核、188MB。这组是 debug 构建，release 构建未测。
- CPUI 缺少弹簧动画、系统“减弱动态效果”接口和画布图片绘制。

ZenPie 常驻托盘、整天开着，用户多用高分屏，设计规范依赖动效语法和现成组件。因此耗电、大屏表现、动效与组件生态比内存占用更重要。

## 否决的方案

- **迁移到 CPUI 以便合并上游界面代码**：要重写整个桌面端界面层并自补三项缺失能力；与上游一致不是本项目的目标。
- **为降低内存改用 CPU 绘制**：内存优势对开发者工具不是关键，换来的是持续 CPU 占用和高分屏下更高的绘制开销。
