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
| **macOS**（Apple Silicon） | `zenpie-desktop-v<ver>-aarch64-apple-darwin.dmg`<br>`zenpie-gui-v<ver>-aarch64-apple-darwin.dmg`<br>`zenpie-gui-v<ver>-aarch64-apple-darwin.tar.gz`<br>`zenpie-gateway-v<ver>-aarch64-apple-darwin.tar.gz` | 已签名公证的一站式桌面包 `ZenPie.app`（含 `zenpie-gui`、`ZenPieTray.app` 与内置 `zenpie` 网关种子）、独立纯 GUI 包（DMG / 压缩包）与独立 `zenpie` 纯网关二进制。 |
| **Windows**（x64、ARM64） | `zenpie-desktop-v<ver>-*-pc-windows-msvc-setup.exe`<br>`zenpie-gui-v<ver>-*-pc-windows-msvc.zip`<br>`zenpie-gateway-v<ver>-*-pc-windows-msvc.zip` | 当前用户 NSIS 安装包（默认 `%USERPROFILE%\.zenpie\bin`，含 `zenpie-gui.exe` 与可选 `zenpie.exe`、快捷方式、可选用户 `PATH` 与 `Uninstall.exe`）、独立纯 GUI ZIP 与独立 `zenpie.exe` 纯网关 ZIP。 |
| **Linux**（x64、ARM64） | `zenpie-gateway-v<ver>-*-unknown-linux-musl.tar.gz`<br>`zenpie-gui-v<ver>-*-unknown-linux-gnu.tar.gz`<br>`ghcr.io/zenappdev/zenpie:latest`<br>`ghcr.io/zenappdev/zenpie:v<ver>` | 静态链接 musl 纯网关 `zenpie` 二进制、glibc 桌面 `zenpie-gui` 二进制与多架构 Docker 网关镜像（`linux/amd64`、`linux/arm64`）。 |

## 远程服务器

```bash
docker run -d --name zenpie \
  -p 3625:3625 -p 3626:3626 \
  -v zenpie-data:/data \
  ghcr.io/zenappdev/zenpie:latest
```

- 未设置 `ZENPIE_MASTER_KEY` 时，首次启动生成 `/data/master.key`、签发管理密钥与 API 密钥，并输出一次 `zenpie://connect?url=...&token=...` 配对 URI。
- `zenpie-gui` 通过 `/api/v1/ws` 在本机与已配对的远程 `zenpie` 网关实例之间切换。
- 密钥管理与开机自启 CLI：

```bash
zenpie key pair --url https://ai.example.com:3626
zenpie key list
zenpie key add --api --label laptop
zenpie key rotate <key-id>
zenpie autostart enable
zenpie autostart status
zenpie autostart disable
```

## 核心能力

- **统一推理端点与密钥池**：提供 OpenAI Chat（`/v1/chat/completions`）、OpenAI Responses（`/v1/responses`）、Anthropic Messages（`/v1/messages`）、Gemini（`/v1beta/models/...`）及同格式透传接口（`/v1/embeddings`、`/v1/rerank`、`/v1/images/generations`、`/v1/videos`）。支持多密钥轮换与限流冷却、`enc:v1:` 加密存储、浏览器 OAuth 2.1 PKCE、本机凭据只读导入及跨供应商 `auto/<model>` 自动组网。
- **AI 工具接管**：各工具适配器在保留原注释与格式的前提下写入配置，提供差异预览、写入前备份、变更历史回滚及关闭接管后的基线还原；未开启接管的工具不会被修改。
- **MCP、技能库与全局规则**：按 AI 工具逐格分配 HTTP/SSE/stdio MCP（支持 OAuth 2.1 自动发现与 PKCE）、反射工具插件、按提交锁定的远端技能、本机技能与全局 `AGENTS.md` 规则；支持常驻（`static`）与按需（`dynamic`）渐进加载（`zenpie_find_tools` / `zenpie_call_tool` 与 `zenpie-skills`）以及技能安全自动更新。
- **实时观测、多代理与独立 OTA**：提供实时请求阶段拓扑、用量/费用/额度统计、上下文构成详情、命名多代理按作用域分流，以及针对 `zenpie` 网关与 `zenpie-gui` 各自独立的 SHA-256 校验空闲自动更新与启动健康回滚（设置 `ZENPIE_NO_UPDATE=1` 可禁用）。
- **加密多设备同步**：通过私有 GitHub 仓库执行三方合并同步（`tools-git-sync` Wasm 插件直连 HTTPS，无需本地 `git`）。开启凭据同步时使用独立 256 位 `SyncKey`（`AES-256-GCM` + `HKDF-SHA256`，`enc:sync:v1:`）加密上传；本机主密钥、代理配置、插件二进制、缓存、日志与原生 AI 工具配置留在本地。

## 架构

工作区目录：`crates/shared/`（`zenpie-abi`、`zenpie-decl`、`zenpie-plugin`、`zenpie-api`、`zenpie-x`、`zenpie-client`）、`crates/gateway/`（`zenpie-core`、`zenpie-host`、`zenpie-agent`、`zenpie-gateway`）与 `crates/gui/zenpie-gui`。

| 组件 | Package | 职责 |
| --- | --- | --- |
| `zenpie` | `zenpie-gateway` | 无头网关守护进程与命令行：`:3625` 推理与 `/mcp`、`:3626` 鉴权管理 WebSocket（`/api/v1/ws`）、Wasm 插件宿主（`zenpie-host`）、本机 `skills`/`agent` 运行时（`zenpie-agent`）、密钥池与独立网关 OTA，零 GUI/托盘依赖。 |
| `zenpie-gui` | `zenpie-gui` | 独立 `cpui` 桌面主窗口与常驻系统托盘（`--tray`，macOS 内嵌 `ZenPieTray.app`），通过 `/api/v1/ws` 连接本机或远程 `zenpie` 网关，按 `zenpie-decl` 渲染插件界面，负责本机网关发现/释放与独立 GUI OTA，零网关运行时依赖。 |
| `zenpie-client` | `zenpie-client` | 外部 GUI 强类型客户端 SDK（`AdminClient`、事件流、`zenpie://connect?...` 配对 URI），供第三方或自定义前端接入 `zenpie` 网关。 |

## 插件生态

- 可执行插件编译为 Core Wasm（`.wasm`）并在 `wasmi` 沙箱中运行，安装与权限变更均校验 SHA-256 摘要并需显式确认。
- 插件设置项、状态视图与动作通过 [`crates/shared/zenpie-decl/src/lib.rs`](crates/shared/zenpie-decl/src/lib.rs) 声明。
- 官方插件库：[ZenAppDev/zenpie-plugins](https://github.com/ZenAppDev/zenpie-plugins) · [变更日志](CHANGELOG.md)

## 开发

- 工具链：Rust `stable`
- 检查：`cargo fmt --all --check`、`cargo check --workspace`、`cargo clippy --workspace --all-targets`、`cargo check --target aarch64-apple-darwin -p zenpie-x -p zenpie-client -p zenpie-gui`
- 网关：`cargo run --locked -p zenpie-gateway --bin zenpie -- --home target/dev-gateway serve`
- 桌面界面：`cargo run --locked -p zenpie-gui --bin zenpie-gui`

## 许可证

[MIT](LICENSE)
