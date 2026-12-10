---
sources: [DESIGN.md, "crates/desktop/src/**"]
recheck-when: "desktop needs multi-server fleet ops without local agents, or OS daemon lifecycle rules change"
created: 2026-12-10
---

# Keep desktop single-workbench with tray close and full quit

## 背景

桌面端进入完整形态收口阶段，需要将无头桥接层（`session.rs`、`hub.rs`、`plugins.rs`）的全部能力接入界面。同时需要解决早期草案与 `PRODUCT.md`、`DESIGN.md` 在首次扫描、跨供应商路由、多机互联和双进程退出上的分歧。

## 结论

1. 完整桌面端维持「三页签 + 468px 右侧抽屉 + 落盘 Diff 面板 + 托盘」单一骨架，不新增顶层页签。设置抽屉内的六个分区全部补齐为可配置闭环。
2. 首次启动不在后台自动扫盘，在工作台左栏原位点击后才只读检测公开配置路径，扫出的 Agent 默认全部为「不接管」。
3. 模型页主列表只展示供应商密钥池。跨供应商替补在工作台按 Agent 直接选「主模型 + 备用模型」，自定义路由别名与动态选模收进高级抽屉。
4. 远程节点（界面不再称「联邦」）的模型与 MCP 直接并入本机列表，以单色图标加节点名标记来源。主窗口不做整窗实例切换，不再启用 `FederationWorkspace` 作用域切换。
5. 关闭窗口（`⌘W`）释放窗口并保留 `zenpied` 与托盘图标（无托盘 Linux 直接全退）；退出应用（`⌘Q`）同步停止本机 `zenpied`。

## 否决的方案

- **平铺多页签或同屏混排路由表（调研 `yetone/magpie` 11 页结构）**：供应商与路由组列结构不同，混排或拆页会破坏 Agent 中心动线。
- **顶栏切换整窗到远程节点视角**：切到远端节点会让本机工作台整页变灰只读，且易混淆本机与远端密钥操作。
- **退出应用后仍保留 `zenpied` 静默运行**：明确退出后仍留无提示后台进程，违背 `PRODUCT.md` 干净生命周期原则。
