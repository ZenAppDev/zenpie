<div align="center">
  <h1>
    <img alt="ZenPie" src="assets/banner/zenpie-banner-dotmatrix.png" width="1440">
  </h1>
  <p><strong>面向多款 AI 编程工具的桌面工作台与本地网关</strong></p>
  <p>集中管理模型供应商、加密密钥池、MCP 服务、技能库与全局规则，并以保留原格式的方式同步各款 AI 工具配置。</p>
  <p>
    <a href="https://zenappdev.com/"><img alt="官方网站" src="https://img.shields.io/badge/%E5%AE%98%E7%BD%91-zenappdev.com-1C1C21?style=for-the-badge"></a>
    <a href="https://github.com/ZenAppDev/zenpie/releases"><img alt="下载 ZenPie" src="https://img.shields.io/badge/%E4%B8%8B%E8%BD%BD%20ZenPie-2563EB?style=for-the-badge"></a>
    <br><sub>Windows · macOS · Linux</sub>
  </p>
  <p>
    <a href="https://zenappdev.com/">官方网站</a> ·
    <a href="#下载与安装包">下载</a> ·
    <a href="#远程服务器">远程服务器</a> ·
    <a href="#核心能力">核心能力</a> ·
    <a href="#架构">架构</a> ·
    <a href="https://github.com/ZenAppDev/zenpie-plugins">官方插件</a> ·
    <a href="README.md">English</a>
  </p>
</div>

## 下载与安装包

[官方网站](https://zenappdev.com/) · [GitHub Releases](https://github.com/ZenAppDev/zenpie/releases)

| 平台 | 发布产物 | 说明 |
| --- | --- | --- |
| **macOS**（Apple Silicon） | `zenpie-v<ver>-aarch64-apple-darwin.dmg`<br>`zenpie-v<ver>-aarch64-apple-darwin.tar.gz` | 已签名公证的 `ZenPie.app`（内嵌 `ZenPieTray.app`）与命令行二进制。 |
| **Windows**（x64、ARM64） | `zenpie-v<ver>-*-pc-windows-msvc-setup.exe`<br>`zenpie-v<ver>-*-pc-windows-msvc.zip` | 当前用户 NSIS 安装包（默认 `%LOCALAPPDATA%\Programs\ZenPie`，含开始菜单/桌面快捷方式、可选用户 `PATH`、标准 `Uninstall.exe` 卸载程序）与便携 ZIP。 |
| **Linux**（x64、ARM64） | `zenpie-v<ver>-*-unknown-linux-musl.tar.gz`<br>`ghcr.io/zenappdev/zenpie:latest`<br>`ghcr.io/zenappdev/zenpie:v<ver>` | 静态链接 musl 无头二进制（`zenpie serve --headless`、CLI）与多架构 Docker 镜像（`linux/amd64`、`linux/arm64`）。 |

## 远程服务器

```bash
docker run -d --name zenpie \
  -p 3625:3625 -p 3626:3626 \
  -v zenpie-data:/data \
  ghcr.io/zenappdev/zenpie:latest
```

- 未设置 `ZENPIE_MASTER_KEY` 时，首次启动生成 `/data/master.key`、签发管理密钥与 API 密钥，并输出一次 `zenpie://connect?url=...&key=...` 配对 URI。
- 桌面端通过 `/api/v1/ws` 在「本机」与已配对的「远程服务器」工作区之间切换。
- 密钥管理 CLI：

```bash
zenpie key pair --url https://ai.example.com:3626
zenpie key list
zenpie key add --api --label laptop
zenpie key rotate <key-id>
```

## 核心能力

- **统一推理端点与密钥池**：提供 OpenAI Chat（`/v1/chat/completions`）、OpenAI Responses（`/v1/responses`）、Anthropic Messages（`/v1/messages`）、Gemini（`/v1beta/models/...`）及同格式透传接口（`/v1/embeddings`、`/v1/rerank`、`/v1/images/generations`、`/v1/videos`）。支持多密钥轮换与限流冷却、`enc:v1:` 加密存储、浏览器 OAuth 2.1 PKCE、本机凭据只读导入及跨供应商 `auto/<model>` 自动组网。
- **AI 工具接管**：各工具适配器在保留原注释与格式的前提下写入配置，提供差异预览、写入前备份、变更历史回滚及关闭接管后的基线还原；未开启接管的工具不会被修改。
- **MCP、技能库与全局规则**：按 AI 工具逐格分配 HTTP/SSE/stdio MCP（支持 OAuth 2.1 自动发现与 PKCE）、反射工具插件、按提交锁定的远端技能、本机技能与全局 `AGENTS.md` 规则；支持常驻（`static`）与按需（`dynamic`）渐进加载（`zenpie_find_tools` / `zenpie_call_tool` 与 `zenpie-skills`）以及技能安全自动更新。
- **实时观测、多代理与 OTA**：提供实时请求阶段拓扑、用量/费用/额度统计、上下文构成详情、命名多代理按作用域分流，以及经 SHA-256 校验与启动健康检查的空闲自动更新（失败自动回滚，设置 `ZENPIE_NO_UPDATE=1` 可禁用）。
- **加密多设备同步**：通过私有 GitHub 仓库执行三方合并同步（`tools-git-sync` Wasm 插件直连 HTTPS，无需本地 `git`）。开启凭据同步时使用独立 256 位 `SyncKey`（`AES-256-GCM` + `HKDF-SHA256`，`enc:sync:v1:`）加密上传；本机主密钥、代理配置、插件二进制、缓存、日志与原生 AI 工具配置留在本地。

## 架构

| 运行模式 | Crate | 职责 |
| --- | --- | --- |
| `zenpie serve` | `zenpie-gateway` | 提供 `:3625` 推理与 `/mcp`、`:3626` 鉴权管理 WebSocket（`/api/v1/ws`）、Wasm 插件宿主（`zenpie-host`）、本机 `skills`/`agent` 运行时（`zenpie-agent`）、OTA 后台管理与密钥池。`--headless` 禁用本机桌面专用接口。 |
| `zenpie --tray` | `zenpie-desktop` | 常驻系统托盘图标与按需浮窗/快捷菜单，托管本机 `zenpie serve`，管理开机自启（`--tray`），按需拉起或聚焦 `zenpie --gui`。macOS 以内嵌 `ZenPieTray.app`（`LSUIElement`）运行，不占 Dock。 |
| `zenpie --gui` | `zenpie-desktop` | 薄 `cpui` 主窗口壳，通过 WebSocket 连接本机或远程 `zenpie serve`，按 `zenpie-decl` 渲染插件界面。关闭窗口保存状态并退出界面进程，托盘与网关保持运行。 |

## 插件生态

- 可执行插件编译为 Core Wasm（`.wasm`）并在 `wasmi` 沙箱中运行，安装与权限变更均校验 SHA-256 摘要并需显式确认。
- 插件设置项、状态视图与动作通过 [`crates/zenpie-decl/src/lib.rs`](crates/zenpie-decl/src/lib.rs) 声明。
- 官方插件库：[ZenAppDev/zenpie-plugins](https://github.com/ZenAppDev/zenpie-plugins) · [变更日志](CHANGELOG.md)

## 开发

- 工具链：Rust `stable`
- 检查：`cargo fmt --all --check`、`cargo check --workspace`、`cargo check --target aarch64-apple-darwin -p zenpie-x -p desktop-model -p zenpie-desktop`
- 桌面端：`cargo run --locked -p zenpie -- --gui`
- 无头网关：`cargo run --locked -p zenpie --no-default-features -- --home target/dev-gateway serve`

## 许可证

[MIT](LICENSE)
