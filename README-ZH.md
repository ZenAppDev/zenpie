<div align="center">
  <h1>
    <img alt="ZenPie" src="assets/banner/zenpie-banner-dotmatrix.png" width="1440">
  </h1>
  <p><strong>面向多款 AI 工具的轻量桌面工作台</strong></p>
  <p>ZenPie 把模型供应商、API 密钥、MCP 工具、技能库与全局规则集中在一处，并安全地替你写好各款 AI 工具的配置文件。</p>
  <p>
    <a href="https://zenappdev.com/"><img alt="官方网站" src="https://img.shields.io/badge/%E5%AE%98%E7%BD%91-zenappdev.com-1C1C21?style=for-the-badge"></a>
    <a href="https://github.com/ZenAppDev/zenpie/releases"><img alt="下载 ZenPie" src="https://img.shields.io/badge/%E4%B8%8B%E8%BD%BD%20ZenPie-2563EB?style=for-the-badge"></a>
    <br><sub>Windows · macOS · Linux</sub>
  </p>
  <p>
    <a href="https://zenappdev.com/">官方网站</a> ·
    <a href="#快速开始">快速开始</a> ·
    <a href="#连接远程-docker-服务器">远程服务器</a> ·
    <a href="#总体架构">总体架构</a> ·
    <a href="https://github.com/ZenAppDev/zenpie-plugins">官方插件</a> ·
    <a href="README.md">英文版</a>
  </p>
</div>

## 快速开始

### 安装 ZenPie

**macOS**、**Windows** 与 **Linux** 采用双二进制分离架构：`zenpie`（`zenpie-gateway`）是纯 Rust 无头网关与命令行程序（`zenpie serve`），`zenpie-gui` 是独立桌面宿主，按两种进程模式运行——`zenpie-gui --tray` 常驻原生菜单栏/系统托盘（macOS 仅菜单栏图标，不占 Dock），`zenpie-gui` 按需启动主窗口（关闭窗口即提交待执行操作并退出主界面进程，彻底回收 WebView 内存，托盘与网关继续在后台运行）。

桌面端安装包默认同时内置 `zenpie-gui` 与 `zenpie`；同时提供独立的无头网关归档（`zenpie-gateway`，Linux 版为静态链接 musl 二进制，无 X11/Wayland 与 glibc 版本依赖）以及官方多架构 Docker 镜像 `ghcr.io/zenappdev/zenpie`（支持 `linux/amd64` 与 `linux/arm64`）。

[官方网站](https://zenappdev.com/) · [GitHub 发布页](https://github.com/ZenAppDev/zenpie/releases)

| 平台 | 桌面端一体包（含网关） | 独立无头网关 / 镜像 | 怎么装、怎么开 |
| --- | --- | --- | --- |
| **macOS**（Apple 芯片） | `zenpie-desktop-v<ver>-aarch64-apple-darwin.dmg` | `zenpie-gateway-v<ver>-aarch64-apple-darwin.zip` | 把 `ZenPie.app` 拖进「应用程序」再打开（已内置 `zenpie-gui` 与 `zenpie`）。也可在终端运行 `zenpie-gui`、`zenpie-gui --tray` 或 `zenpie serve`。 |
| **Windows**（x64 或 ARM64） | `zenpie-desktop-v<ver>-*-pc-windows-msvc-setup.exe` | `zenpie-gateway-v<ver>-*-pc-windows-msvc.zip` | 运行 NSIS 安装程序（同时安装 `zenpie-gui.exe` 与 `zenpie.exe` 并创建快捷方式），或解压网关 ZIP 后运行 `.\zenpie.exe serve`。 |
| **Linux**（x64 或 ARM64） | `zenpie-desktop-v<ver>-*-unknown-linux-gnu.deb`<br>`zenpie-desktop-v<ver>-*-unknown-linux-gnu.rpm` | `zenpie-gateway-v<ver>-*-unknown-linux-musl.zip`<br>`ghcr.io/zenappdev/zenpie:latest` | 安装 `.deb` / `.rpm` 桌面端包后运行 `zenpie-gui`，或解压静态 musl 网关 ZIP 运行 `./zenpie serve --headless`（或直接用 Docker 运行）。通过 `zenpie://connect?...` 配对码连到任意桌面端。 |

### 接入第一款 AI 工具

1. **添加模型供应商。** 打开「供应商」页，从官方插件市场安装所需供应商（安装前核对权限清单），或直接添加自定义中转地址并填写 API 密钥。
2. **启用接管开关。** 打开「Agent」页，为检测到的 AI 编程工具选择模型并启用接管。首次接管前会预览逐项配置差异，写入前自动备份原文件并保留注释与格式，停用接管后无损还原；未启用的 AI 工具不会被改动。

## 连接远程 Docker 服务器

在家里的 NAS、局域网里的 GPU 主机或云端 Linux 服务器上运行 ZenPie：

```bash
docker run -d --name zenpie \
  -p 3625:3625 -p 3626:3626 \
  -v zenpie-data:/data \
  ghcr.io/zenappdev/zenpie:latest
```

- **配对码只打印一次。** 首次启动时，若未设置 `ZENPIE_MASTER_KEY`，`zenpie serve` 会自动生成 `/data/master.key`，签发一把**管理密钥**和一把 **AI 调用密钥**，并在 `docker logs zenpie` 里输出一次包含 `zenpie://connect?url=...&key=...` 的连接信息框。
- **在桌面端直接管理服务器。** 在「设置」页的远程工作区区域粘贴 `zenpie://connect?...` 配对码，即可在本机与远程工作区之间切换，管理远端供应商、密钥、路由、插件、MCP 与日志，同时将本机 AI 请求转发至该服务器。
- **随时用命令行管理和轮换密钥。** 在容器内或任意本地服务上执行：

```bash
zenpie key pair --url https://ai.example.com:3626
zenpie key list
zenpie key add --api --label laptop
zenpie key rotate <key-id>
```

## 能做什么

### 共用模型供应商、轮换密钥，并用一套接口服务所有工具

- **按品牌分组、多密钥池、浏览器登录与本机凭据导入。** 供应商按品牌归类，支持单独启停开关与指定优先上游协议。同一供应商可添加多把密钥按轮询或优先级调度，触发限流自动冷却；同时支持浏览器 OAuth 2.1 PKCE 登录（本机回环自动回调）与经用户路径确认的本机凭据只读导入。模型能力目录由 `tools-model-catalog` 插件按需补全，订阅额度与按量余额统一在「用量与额度」与系统托盘浮窗中查看。
- **一套统一接口对接各款工具。** 宿主提供 OpenAI Chat（`/v1/chat/completions`）、OpenAI Responses（`/v1/responses`）、Anthropic Messages（`/v1/messages`）、Gemini（`/v1beta/models/...`）以及同格式透传基线接口（`/v1/embeddings`、`/v1/rerank`、`/v1/images/generations`、`/v1/videos`），协议与供应商插件还可动态注册更多端点。入站格式与上游一致时，宿主原样转发字节不做改写；智能选路、回退路由（「供应商 → 回退路由」）与跨格式互转交给 `router` 和 `protocol` 插件，未安装这两个插件时 `{provider}/{model}` 直连照常可用。

### 按 AI 工具分配 MCPs、技能库与全局规则

- **本机助手。** 在「工具 → 本机助手」管理浏览器桥接程序和会话助手。启用 `mcp-hub` 与对应插件后，[浏览器桥接程序](https://github.com/ZenAppDev/zenpie-plugins/tree/main/tools/browser) 可连接 Chrome 或 Edge 扩展。[会话助手](https://github.com/ZenAppDev/zenpie-plugins/tree/main/tools/sessions) 使用 Node.js 22.15+，选择会话来源并启动后，分配了会话工具的本机 Agent 即可跨项目检索历史对话。访问权限由 MCP 工具分配管理。助手随网关停止。
- **一张矩阵表管好全部工具。** 安装 `mcp` 与 `skills` 核心组件后，在一张全宽表格里管理远程 HTTP 或本地 stdio MCP 服务、自动反射的 `tools` 插件以及 `SKILL.md` 技能。每一列对应一款已安装的 AI 工具，点一格即可为该 AI 工具单独开关，点列头可整列切换。MCP 接口列表默认折叠显示，两个核心组件会按规范标识自动去重。
- **MCP OAuth 2.1 与按需展开。** 远程 MCP 支持 OAuth 2.1 自动发现（RFC 9728 / RFC 8414）、动态客户端注册（RFC 7591）、浏览器 PKCE 登录及加密令牌自动续期，令牌统一由宿主密钥池加密保管。每项能力可设为常驻或按需加载，工具数量较多时先向 AI 暴露名称与简介，用到再展开完整定义（`zenpie_find_tools` / `zenpie_call_tool` 与 `zenpie-skills`）。
- **逛精选目录、粘贴导入与全局规则。** 同一页面即可浏览活跃插件提供的精选目录与多技能 Git 仓库，也支持直接粘贴 `mcpServers` JSON、MCP 地址或 `owner/repo` 链接。粘贴内容中的密钥会自动打码，远端技能按提交哈希锁定并在安装前审阅；全局 `AGENTS.md` 指令可在「全局规则」中编辑，并自动同步到已接管的 AI 工具。

### 安静原生工作台、实时观测、多代理分流与加密同步

- **C2 混合架构工作台、实时观测与原生菜单栏。** 主窗口采用中性 OKLCH 浅色/深色工作台（Tauri 2 + React 19 + Tailwind CSS 4），以 12 列像素 Agent 角色与 4×4 Bayer 有序抖动呈现状态变化，空闲态保持 `0% CPU`。日常高频查看与切换由零 WebView 的 macOS 原生 AppKit 菜单栏面板承接（常驻约 `25 MiB`，展示实时路由、输入与缓存命中、多窗口供应商额度及一键切换「今日 / 近 7 天 / 近 30 天」）。主窗口提供 6 个管理页面（**Agent、供应商、工具、实时、用量、设置**）：「实时」页跟踪在途请求阶段、生成速度（TPS）、首字延迟（TTFT）、缓存占比、上下文填充与路由跳转明细；「用量」页提供 4 格 KPI、固定时间槽 `今日 / 近 7 天 / 近 30 天` 趋势图与多维度明细；「设置」页集中管理插件、多代理分流、加密 Git 同步与空闲自动更新（Docker 镜像默认通过 `ZENPIE_NO_UPDATE=1` 禁用）。
- **用自己的私有 GitHub 仓库全量同步多台电脑。** 你的路由、别名、模型与上下文策略、联网搜索策略、供应商与模型可见性、密钥池拓扑、MCP 配置、中间件与观察者管线、协议配置、期望插件清单、配置方案、全局规则（`AGENTS.md`）、技能清单、本机自建技能、AI 工具同步策略、桌面外观偏好以及可选的远程服务器列表，都会统一同步到你自己的私有仓库。开启凭据同步后，供应商 API 密钥（以及可选的远程服务器密钥）会由独立的 256 位 `SyncKey` 在宿主机端到端加密（`AES-256-GCM` + `HKDF-SHA256`，`enc:sync:v1:`）并写入 `secrets/secrets.enc.json` 一并上传，另一台电脑拉取后再用本机 `MasterKey` 重新封装保存。仅本机主密钥、同步恢复口令、上传令牌、本机网关访问密钥、每款 AI 工具的自动接入密钥、权限信任账本、本机代理配置（`config/network.toml`）、插件二进制、缓存、日志、窗口坐标和原生 AI 工具配置文件留在本地不上传。传输与三方合并规划由 `tools-git-sync` Wasm 插件经 HTTPS 直连 `api.github.com` 完成，有冲突先预览再决定，无需安装系统 `git` 或注册第三方云账号。

## 总体架构

| 运行模式 | 职责范围 |
| --- | --- |
| **`zenpie-gui --tray`**（`zenpie-gui`） | 独立常驻托盘进程：只运行原生托盘图标与按需弹出的浮窗/快捷菜单，确保本地 `zenpie serve` 网关运行并处理托盘侧更新；开机自启注册为 `--tray`；点击浮窗入口时拉起或聚焦独立 `zenpie-gui` 主界面进程。macOS 下为 Accessory 模式（`ZenPieTray.app`，仅菜单栏，不占 Dock）。 |
| **`zenpie-gui`**（`zenpie-gui`） | 独立 Tauri 2 主界面进程（macOS Regular 模式，打开时显示 Dock 图标）：由 Rust 侧 `AppActor` 与 `UiSnapshot` 托管业务状态、8 秒撤销定时与密钥脱敏，仅通过 `zenpie-client` 与本地或远程网关通信，承载 6 个管理页面（**Agent、供应商、工具、实时、用量、设置**）并自动连接本地 `zenpie serve`（未运行时自动拉起）。关闭主窗口先同步提交待执行删除再退出进程，彻底回收 WebKit XPC 辅助进程，不停止托盘和网关。 |
| **`zenpie serve`**（`zenpie-gateway`） | 纯 Rust 无头网关与命令行程序（零 GUI/WebView 依赖）：在 `:3625` 提供 AI 推理接口与 `/mcp`，在 `:3626` 提供带密钥鉴权的管理接口，负责本机技能库与配置无损差异写入备份，并在 `wasmi` 沙箱中运行各类插件。宿主只保留底层基础能力：动态协议表、`{provider}/{model}` 直连、基于 `enc:v1:` 加密的供应商密钥池，以及同格式零改写透传。 |

## 插件生态

- **已安装、插件市场与权限变更确认。** 提供**已安装**与**插件市场**两个视图，按**全部**、**核心组件**、**模型供应商**、**AI 工具**、**实用工具**、**请求处理**和**用量统计**七类筛选。每次安装以及每次新增权限，都需要核对取自插件源码的 SHA-256 摘要并逐项确认。[官方插件仓库](https://github.com/ZenAppDev/zenpie-plugins)
- **Wasm 沙箱与声明式界面契约。** 可执行插件编译为 `.wasm` 文件，在 `wasmi` 沙箱中运行。插件不自带任意界面代码，而是通过 `zenpie-decl` 契约（[`crates/shared/zenpie-decl/src/lib.rs`](crates/shared/zenpie-decl/src/lib.rs)）声明设置字段、快捷动作与状态条目，由桌面端统一原生绘制。[变更日志](CHANGELOG.md)

## 开发指引

通过 `rustup` 安装 Rust `stable`（`1.100.1+`）并安装 Node.js `22+`（用于构建 `apps/desktop-ui`）。新拉代码先跑 `./scripts/dev.sh setup`（Windows 跑 `dev.cmd setup`）自动用 `cargo install` 安装 `sccache` 与 `cargo-nextest`；Windows 下 `dev.cmd setup` 还会把 `rustc-wrapper = "sccache"` 写入用户级 `~/.cargo/config.toml`，之后所有终端里的 `cargo build` 都自动走编译缓存（`dev.cmd clean --cache` 清理 sccache 缓存）。本地快环检查运行 `./scripts/dev.sh check`（Windows 可运行 `dev.cmd check`）（文档链路检查、文案词表校验、`oxlint`、`tsc -b`、`vite build`、双二进制依赖隔离守卫、`cargo clippy --workspace --all-targets --locked -- -D warnings` 与全 workspace `cargo nextest`）；PR CI 额外执行 `cargo fmt --all --check`、Linux/Windows 全量测试及 macOS 交叉检查。

本地隔离开发（使用 `/tmp/zenpie-lab/dev` 与 `4625/4626` 隔离端口）直接运行 `make dev`。也可手动先构建前端产物（`cd apps/desktop-ui && npm ci && npm run build`），再分别启动无头网关 `cargo run --locked -p zenpie-gateway --bin zenpie -- --home target/dev-gateway serve` 与桌面端主窗口 `cargo run --locked -p zenpie-gui --bin zenpie-gui -- --home target/dev-gateway`（加 `--tray` 启动原生菜单栏）。

## 许可证

[MIT](LICENSE)
