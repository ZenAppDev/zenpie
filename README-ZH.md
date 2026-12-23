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

**Windows** 与 **macOS** 只提供一个 `zenpie` 程序，按三种独立进程模式运行：`zenpie serve` 纯无头后台运行网关与插件；`zenpie --tray` 常驻系统托盘图标与按需浮窗（macOS 仅菜单栏图标，不占 Dock）；`zenpie --gui` 运行主界面并连接本地网关，关闭窗口即保存当前页与窗口位置并退出主界面进程，释放内存与显存，托盘和网关继续在后台常驻。

**Linux** 同时提供静态链接的 musl 无头单二进制归档（`x86_64-unknown-linux-musl` 与 `aarch64-unknown-linux-musl`，包含命令行与 `zenpie serve`，无 X11/Wayland 与 glibc 版本依赖）以及官方多架构 Docker 镜像 `ghcr.io/zenappdev/zenpie`（支持 `linux/amd64` 与 `linux/arm64`）。

[官方网站](https://zenappdev.com/) · [GitHub 发布页](https://github.com/ZenAppDev/zenpie/releases)

| 平台 | 安装包 / 镜像 | 怎么装、怎么开 |
| --- | --- | --- |
| **macOS**（Apple 芯片） | `zenpie-v<ver>-aarch64-apple-darwin.dmg`<br>`zenpie-v<ver>-aarch64-apple-darwin.tar.gz` | **桌面端 + 命令行。** 把 `ZenPie.app` 拖进「应用程序」再打开，它会自动设好 `ZENPIE_GUI=1`。也可以在终端运行 `./zenpie --gui` 或 `./zenpie serve`。 |
| **Windows**（x64 或 ARM64） | `zenpie-v<ver>-*-pc-windows-msvc.zip` | **桌面端 + 命令行。** 解压后双击 `zenpie.exe`，或运行 `.\zenpie.exe --gui`。发布版首次打开会自动安装到 `%USERPROFILE%\.zenpie\bin\zenpie.exe`，并创建桌面与开始菜单快捷方式。设置 `ZENPIE_NO_INSTALL=1` 可开启便携模式。 |
| **Linux**（x64 或 ARM64） | `zenpie-v<ver>-*-unknown-linux-musl.tar.gz`<br>`ghcr.io/zenappdev/zenpie:latest`<br>`ghcr.io/zenappdev/zenpie:v<ver>` | **无头服务器 + 命令行。** 解压静态 musl 归档后运行 `./zenpie serve --headless`（支持空闲自动更新，或在服务管理器下运行 `./zenpie update apply --yes --no-relaunch`），或直接用 Docker 运行，不需要 X11 或 Wayland。用 `zenpie://connect?...` 配对码连到 Windows 或 macOS 桌面端。 |

### 接入第一款 AI 工具

1. **安装工具适配器。** 打开「插件管理 → 插件市场」，按需选择正在使用的 AI 工具适配器，核对申请的权限后确认安装。
2. **打开接管开关。** 打开「AI 工具 → 工具配置」，打开「接管」开关即立即写入并持续自动同步，关掉开关会恢复原文件；全局上下文上限、默认联网搜索方式与默认接入策略统一在「AI 工具 → 默认策略」设置。每次写入前都会备份原文件并保留原有的注释与格式，可在「变更记录」中随时还原。没打开开关的 AI 工具不会被改动，插件更新后也一样。

## 连接远程 Docker 服务器

在家里的 NAS、局域网里的 GPU 主机或云端 Linux 服务器上运行 ZenPie：

```bash
docker run -d --name zenpie \
  -p 3625:3625 -p 3626:3626 \
  -v zenpie-data:/data \
  ghcr.io/zenappdev/zenpie:latest
```

- **配对码只打印一次。** 首次启动时，若未设置 `ZENPIE_MASTER_KEY`，`zenpie serve` 会自动生成 `/data/master.key`，签发一把**管理密钥**和一把 **AI 调用密钥**，并在 `docker logs zenpie` 里输出一次包含 `zenpie://connect?url=...&key=...` 的连接信息框。
- **在桌面端直接管理服务器。** 在顶栏点 **`本机 ▾ → + 连接远程服务器…`**，或把配对码粘贴进 `Ctrl/Cmd + K` 命令面板。顶栏可在「本机」与任意「远程服务器」工作区之间切换，直接管理那台机器上的供应商、密钥、路由、插件、MCPs 与日志，本机发出的 AI 请求也可经由它转发。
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
- **一套统一接口对接各款工具。** 宿主提供 OpenAI Chat（`/v1/chat/completions`）、OpenAI Responses（`/v1/responses`）、Anthropic Messages（`/v1/messages`）、Gemini（`/v1beta/models/...`）以及同格式透传基线接口（`/v1/embeddings`、`/v1/rerank`、`/v1/images/generations`、`/v1/videos`），协议与供应商插件还可动态注册更多端点。入站格式与上游一致时，宿主原样转发字节不做改写；智能选路、备用路线与跨格式互转交给 `router` 和 `protocol` 插件，未安装这两个插件时 `{provider}/{model}` 直连照常可用。在「服务与密钥 → 快速接入代码」一页即可查看统一端点、调用示例、4×4 协议兼容矩阵与兼容策略。

### 按 AI 工具分配 MCPs、技能库与全局规则

- **一张矩阵表管好全部工具。** 安装 `mcp` 与 `skills` 核心组件后，在一张全宽表格里管理远程 HTTP 或本地 stdio MCP 服务、自动反射的 `tools` 插件以及 `SKILL.md` 技能。每一列对应一款已安装的 AI 工具，点一格即可为该 AI 工具单独开关，点列头可整列切换。MCP 接口列表默认折叠显示，两个核心组件会按规范标识自动去重。
- **MCP OAuth 2.1 与按需展开。** 远程 MCP 支持 OAuth 2.1 自动发现（RFC 9728 / RFC 8414）、动态客户端注册（RFC 7591）、浏览器 PKCE 登录及加密令牌自动续期，令牌统一由宿主密钥池加密保管。每项能力可设为常驻或按需加载，工具数量较多时先向 AI 暴露名称与简介，用到再展开完整定义（`zenpie_find_tools` / `zenpie_call_tool` 与 `zenpie-skills`）。
- **逛精选目录、粘贴导入与全局规则。** 同一页面即可浏览活跃插件提供的精选目录与多技能 Git 仓库，也支持直接粘贴 `mcpServers` JSON、MCP 地址或 `owner/repo` 链接。粘贴内容中的密钥会自动打码，远端技能按提交哈希锁定并在安装前审阅；全局 `AGENTS.md` 指令可在「全局规则」中编辑，并自动同步到已接管的 AI 工具。

### 石墨工作台、实时观测、多代理分流与加密同步

- **安静的石墨界面、实时观测、多代理分流与空闲自动更新。** 默认提供石墨浅色与石墨深色两套配色，并内置多套通过 WCAG AA 对比度校验的主题，支持按需下载开源字体与低占用系统托盘驻留。总览页实时呈现请求的执行阶段（连接、思考、调用工具、回答），完成或客户端取消时顺滑退出且空闲零占用。装上可选的用量统计观察者插件后，可查看响应式额度与指标卡片、请求模型与实际返回模型不一致提醒，以及 `580px` 请求详情抽屉（含 8 分区面积图、全宽 20×10 华夫格与按需脱敏提示词预览）；在托盘浮窗里点任意请求可直达详情。在「设置 → 网络与代理」中可维护多个命名代理网关，按系统功能、模型供应商和 AI 工具分别配置分流策略。Windows、macOS 与原生 Linux 二进制均支持经四重校验的单二进制空闲自动更新：检测到新版本后后台预下载，在网关连续空闲 60 秒且无在途请求或未保存编辑时静默重启生效（可在「设置 → 关于」或 `zenpie update auto` 开关，Docker 镜像默认通过 `ZENPIE_NO_UPDATE=1` 禁用）。
- **用自己的私有 GitHub 仓库全量同步多台电脑。** 你的路由、别名、模型与上下文策略、联网搜索策略、供应商与模型可见性、密钥池拓扑、MCP 配置、中间件与观察者管线、协议配置、期望插件清单、配置方案、全局规则（`AGENTS.md`）、技能清单、本机自建技能、AI 工具同步策略、桌面外观偏好以及可选的远程服务器列表，都会统一同步到你自己的私有仓库。开启凭据同步后，供应商 API 密钥（以及可选的远程服务器密钥）会由独立的 256 位 `SyncKey` 在宿主机端到端加密（`AES-256-GCM` + `HKDF-SHA256`，`enc:sync:v1:`）并写入 `secrets/secrets.enc.json` 一并上传，另一台电脑拉取后再用本机 `MasterKey` 重新封装保存。仅本机主密钥、同步恢复口令、上传令牌、本机网关访问密钥、每款 AI 工具的自动接入密钥、权限信任账本、本机代理配置（`config/network.toml`）、插件二进制、缓存、日志、窗口坐标和原生 AI 工具配置文件留在本地不上传。传输与三方合并规划由 `tools-git-sync` Wasm 插件经 HTTPS 直连 `api.github.com` 完成，有冲突先预览再决定，无需安装系统 `git` 或注册第三方云账号。

## 总体架构

| 运行模式 | 职责范围 |
| --- | --- |
| **`zenpie --tray`**（`zenpie-desktop`） | 独立常驻托盘进程：只运行原生托盘图标与按需弹出的浮窗/快捷菜单，确保本地 `zenpie serve` 网关运行并处理托盘侧更新；开机自启注册为 `--tray`；点击浮窗入口时拉起或聚焦独立 `zenpie --gui` 进程。macOS 下为 Accessory 模式（仅菜单栏，不占 Dock）。 |
| **`zenpie --gui`**（`zenpie-desktop`） | 独立主界面进程（macOS Regular 模式，打开时显示 Dock 图标）：运行 `zenpie-agent` 加载本机 `skills` 与 `agent` 插件，管理 `$ZENPIE_SKILLS/**` 下按提交锁定的远端技能与用户自建本地技能，在不破坏原格式的前提下写入工具配置；依据 `zenpie-decl` 声明渲染插件的设置表单、快捷动作与状态视图；顶栏在「本机」与「远程服务器」工作区之间切换；连接本地 `zenpie serve`（未运行时自动拉起）。关闭主窗口即同步保存当前页与窗口位置/最大化状态并退出进程，不停止托盘和网关。 |
| **`zenpie serve`**（`zenpie-gateway`） | 在 `:3625` 提供 AI 推理接口与 `/mcp`，在 `:3626` 提供带密钥鉴权的管理接口。宿主只保留底层基础能力：动态协议表、`{provider}/{model}` 直连、基于 `enc:v1:` 加密的供应商密钥池，以及同格式零改写透传。路由选路、协议转换、模型目录补全、用量记录与同步合并规划均交由插件承担，宿主不写死任何官方插件 ID，由 [`tests/deps`](tests/deps/src/plugin_boundary.rs) 持续检查。`zenpie-core`、`zenpie-host` 与 `zenpie-gateway` 零 C 代码编译；仅 `zenpie` 可执行入口按白名单启用 `mimalloc`（Windows MSVC 另启用 `vc-ltl`），加 `--no-default-features` 即可构建无头版本。 |

## 插件生态

- **已安装、插件市场与权限变更确认。** 提供**已安装**与**插件市场**两个视图，按**全部**、**核心组件**、**模型供应商**、**AI 工具**、**实用工具**、**请求处理**和**用量统计**七类筛选。每次安装以及每次新增权限，都需要核对取自插件源码的 SHA-256 摘要并逐项确认。[官方插件仓库](https://github.com/ZenAppDev/zenpie-plugins)
- **Wasm 沙箱与声明式界面契约。** 可执行插件编译为 `.wasm` 文件，在纯 Rust 的 `wasmi` 沙箱中运行。插件不自带任意界面代码，而是通过 `zenpie-decl` 契约（[`crates/zenpie-decl/src/lib.rs`](crates/zenpie-decl/src/lib.rs)）声明设置字段、快捷动作与状态条目，由桌面端统一原生绘制。开发与自检使用 `zenpie-plugin`（开启 `testing` 特性可运行合规测试套件），界面声明可用 `zenpie-preview` 离线预览。[变更日志](CHANGELOG.md)

## 开发指引

通过 `rustup` 安装 Rust。[`rust-toolchain.toml`](rust-toolchain.toml) 跟随 `stable` 渠道并自动安装 `wasm32-unknown-unknown` 目标。

PR 门禁会执行 `fmt`、`deps`、`gateway-zero-c`、`publishable` 与 `check-release`。`clippy` 与全量测试建议在本地运行，也会在手动触发 `workflow_dispatch` 且 `release_mode=none` 时执行。

本地启动桌面端：`cargo run --locked -p zenpie -- --gui`；仅启动无头后台服务：`cargo run --locked -p zenpie --no-default-features -- --home target/dev-gateway serve`。

## 许可证

[MIT](LICENSE)
