# Changelog

## [Unreleased]

## [0.3.1] - 2026-12-28

### Added

- 【网关 zenpie】Windows 可执行文件补齐应用图标。

### Changed

- 【发布】移除旧单二进制 OTA 过桥代码、`zenpie-v*` 过桥资产与相关兼容逻辑；新版本发布不再包含 `zenpie-v*` 资产，旧单二进制客户端只会检测到 `v0.2.9` 过桥版本。
- 【发布】网关发版独立为 Gateway CI 流水线与独立版本 tag，与桌面端分开发布。

## [0.3.0] - 2026-12-28

### Added

- 【发布】GUI 与网关改为独立 CI 发版与独立版本 tag（Desktop CI / Gateway CI 各自计划、构建与发布），OTA 继续按资产名分族查询；网关 Windows 可执行文件补齐应用图标。

### Changed

- 【发布】移除旧单二进制 OTA 过桥代码、`zenpie-v*` 过桥资产与相关兼容逻辑；新版本发布不再包含 `zenpie-v*` 资产，旧单二进制客户端只会检测到 `v0.2.9` 过桥版本。

### Fixed

- 【桌面界面 zenpie-gui】修复 Windows NSIS 安装程序在 64 位系统上误报 `This installer requires 64-bit Windows.`。

## [0.2.9] - 2026-12-28

### Added

- 【网关 zenpie】新增 `zenpie autostart enable|disable|status`，支持在 Linux（systemd user）、macOS（LaunchAgent）与 Windows（HKCU Run）管理独立网关开机自启。
- 【网关 zenpie】新增技能安全自动更新与 Git 同名关联，支持按仓库聚合检查已锁定技能新提交、对本机/已纳管技能关联 GitHub 来源，并在静态安全审计无新增风险时原子更新。
- 【网关 zenpie】新增独立外部前端客户端 SDK `zenpie-client`（`AdminClient`、事件流与 `zenpie://connect?...` 配对协议）。
- 【桌面界面 zenpie-gui】新增 Windows 标准安装与卸载程序（NSIS，`zenpie-desktop-*-setup.exe`），默认安装至 `%USERPROFILE%\.zenpie\bin`，含 `zenpie-gui.exe` 与可选 `zenpie.exe`、开始菜单与桌面快捷方式、可选加入用户 `PATH`、标准 `Uninstall.exe` 与卸载时可选清理用户数据。
- 【桌面界面 zenpie-gui】远程节点供应商额度扩展至本机桌面端与系统托盘浮窗，并在节点事件更新时自动刷新。

### Changed

- 【网关 / 桌面界面】彻底分离为两个零跨栈依赖的独立可执行文件：`zenpie`（纯无头网关与 CLI，`crates/gateway/zenpie-gateway`）与 `zenpie-gui`（合并原 `desktop-model` 与 `zenpie-desktop` 为单一包 `crates/gui/zenpie-gui`，含桌面主窗口与系统托盘），并将工作区重组为 `crates/shared/`、`crates/gateway/`、`crates/gui/zenpie-gui`；发布产物拆分为独立纯网关包（`zenpie-gateway-*`）、独立纯 GUI 包（`zenpie-gui-*`）及一站式桌面包（macOS `zenpie-desktop-*.dmg` 内置 `Contents/Helpers/zenpie` 种子并释放至 `$ZENPIE_HOME/bin/zenpie`，Windows `zenpie-desktop-*-setup.exe` 默认同时安装 `zenpie-gui.exe` 与可选 `zenpie.exe`）；本版本附带旧资产名 `zenpie-v*` 过桥包与迁移逻辑，供 `<= v0.2.9-rc.4` 单二进制安装自动升级并切换至双轨 OTA。
- 【网关 / 桌面界面】两端各自通过独立 `AssetFamily` 通道（`zenpie-gateway` / `zenpie-gui`）与隔离暂存目录独立执行 SHA-256 校验 OTA 自动更新；连接本机网关时桌面端分别展示网关与桌面界面更新状态，并支持一键同时更新。
- 【网关 / 桌面界面】全仓移除 `serde`、`serde_json`、`reqwest`、`tokio-tungstenite` 及单二进制旧架构、死代码与冗余兼容层，迁移至 `deser` 与原生 `hyper` + `tokio-rustls` HTTP/WebSocket 客户端，优化流式遥测锁竞争、SVG 样式解析、模型/路由目录索引与界面每帧内存克隆。
- 【桌面界面 zenpie-gui】移除 Windows 启动时自复制到 `~/.zenpie/bin` 的机制，改为原地启动；卸载版本同步、开机自启与用户 `PATH` 读写统一改为原生 Win32 Registry API（`advapi32` / `user32`），不再拉起 `reg.exe`；设置页保留按当前路径重建快捷方式入口；点击「检查更新」自动串行检查、下载并重启应用，默认开启 `auto_download`。

### Fixed

- 【网关 zenpie】修复外部技能扫描/纳管/清理误报按需路由目录 `zenpie-skills`、孤立 `.zenpie-managed.json` 跳过未登记技能、`auto_update_plugins` 关闭后仍轮询插件索引，以及本地导入路径校验、流式响应模式探测与租约生命周期、MCP OAuth 令牌失效判定、管理密钥轮换原子性与推理超时预算透传问题。
- 【桌面界面 zenpie-gui】修复 Windows NSIS 安装程序在 64 位系统上误报 `This installer requires 64-bit Windows.`、托盘右键快捷菜单底部多余空白、下载更新缺少进度条、GitHub 同步配置表单漏读 `owner`、全局规则延迟覆盖草稿、弹窗提交期间异步流状态串扰、用量统计漏计 1 小时缓存写入及工作区切换状态残留问题。

[Unreleased]: https://github.com/ZenAppDev/zenpie/compare/v0.3.1...HEAD
[0.3.1]: https://github.com/ZenAppDev/zenpie/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/ZenAppDev/zenpie/compare/v0.2.9...v0.3.0
[0.2.9]: https://github.com/ZenAppDev/zenpie/releases/tag/v0.2.9
