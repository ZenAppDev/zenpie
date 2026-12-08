<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/svg/logo/zenpie-logo-horizontal-graphite-ondark.svg">
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/svg/logo/zenpie-logo-horizontal-graphite-onlight.svg">
    <img alt="ZenPie" src="assets/brand/svg/logo/zenpie-logo-horizontal-graphite-onlight.svg" height="44">
  </picture>
</h1>

**ZenPie** 是一个 **100% 纯 Rust 微内核插件加载器与通用 Agent 接入中心**（零 C/C++ 编译依赖，macOS · Windows · Linux 三平台对等）。

内核本身不写死任何具体模型供应商、Agent 适配逻辑、MCP 服务或 Skills，而是通过统一 ABI 动态加载插件，将模型路由、MCP（含联网搜索工具）、Skills 与多 Agent 配置管理收束到一套克制、统一且完全可控的工作台中。

> 当前状态：**M3 多实例联邦与社区生态核心能力已落地，M4 架构规范与 `1.0` 契约范围已定案**。已交付基于纯 Rust `wasmi` 的加载器 Stage 0–7、`zenpied` 双平面网关与 `enc:v1:` 加密存储、
> 插件索引自发现/热更新/回滚、`gpui-kit` 桌面端主骨架与零黑盒联邦工作台、首批 6 家 Agent `Plan-Only` 安全落盘、双进程纯 Rust OTA 原子替换、
> `zenpie-plugin-test` 合规套件与 `zenpie-preview` 离线预览，以及五层 E2E 测试框架（当前 32/35 场景可执行，见 [docs/architecture/06-e2e-testing.md](docs/architecture/06-e2e-testing.md)）。
> `api` / `abi` / `decl` `1.0` 定版基线已明确为 Track A（Core Wasm）+ `declarative`（Track B `rust-dylib` 按 [ADR-0006](docs/adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md) 移出 `1.0` 范围）；M4 中间件/观察者管线与私有 Git 仓库跨设备同步规范已定稿。
> 开发环境见 [docs/guides/dev-environment.md](docs/guides/dev-environment.md)。

## 总体架构

[![ZenPie 微内核双宿主架构总览](docs/architecture/assets/zenpie-architecture.png)](https://zenappdev.github.io/zenpie/zenpie-architecture.html)

> 在线交互版（GitHub Pages）：[打开完整架构图网页](https://zenappdev.github.io/zenpie/zenpie-architecture.html) · HTML 源码见 [zenpie-architecture.html](docs/architecture/assets/zenpie-architecture.html) · 详细分层与边界见 [docs/architecture/01-architecture.md](docs/architecture/01-architecture.md)。

## 核心特点

- **纯加载器微内核与插槽基数约束**：独占槽位（`router`、`mcp`、`skills`）全局严格互斥并支持原子切换；WebSearch 反射为标准 MCP 工具由 `mcp` 统一承载（[07-websearch.md](docs/architecture/07-websearch.md)）；多例槽位（`provider`、`agent`、`middleware`、`observer`）可自由并存；三平台配置与数据默认统一收拢在用户主目录 `~/.zenpie/`。
- **全 GUI 原生掌控与黄页一键发现**：装完插件后全部日常配置在桌面端 GUI 原生闭环（无需手调管理 API）；`mcp-hub` 支持手动表单、粘贴 `mcpServers` JSON 及 **Official MCP Registry（`registry.modelcontextprotocol.io`）** 等社区黄页搜索一键添加（[09-mcp-hub.md](docs/architecture/09-mcp-hub.md)）；`skills-hub` 支持纯 Rust 对接 **`skills.sh`**、任意 GitHub 仓库、本地目录或手动新建，静态安全审计后入库（[10-skills-hub.md](docs/architecture/10-skills-hub.md)）。
- **单入口渐进式披露与精细三维分配**：支持类似 Magpie 的**统一 `zenpie` 单入口渐进披露**——Agent 仅需可见 1 个入口，入口摘要列出本机已装且授权的 MCP（含 `web_search` / `fetch`）与 Skills，命中再展开 Schema / `SKILL.md` 并按需执行；同时支持 `static` 直出，以及 Skills 在全局 `~/.agents/skills/` 或各自 Agent 独立目录（按 Agent 精准可见/隐藏）间的软链 / 副本拷贝落盘。
- **本地优先持久化与多层 SWR 缓存**：三平台配置、数据、运行态与缓存默认统一收拢在用户主目录 `~/.zenpie/`，单写者原子落盘；打开桌面端或「插件中心」**第一帧即呈现本机已装插件与本地缓存目录**，外网索引、黄页与 OTA 统一走 Fresh TTL + Single-Flight + `ETag` 后台静默同步，绝不阻塞本地操作（[11-persistence-and-caching.md](docs/architecture/11-persistence-and-caching.md)）。
- **纯 Rust `wasmi` 为 `1.0` 稳定基线（零 C ABI）**：`1.0` 契约覆盖纯声明包（`declarative`）与跨平台 Core WebAssembly 模块（`wasm32-unknown-unknown` + 纯 Rust `wasmi` 解释器，零 C 编译与无 JIT）；原生动态库（Track B：`rust-dylib` / `abi_stable`）移出 `1.0` 范围作为未来按需可选扩展（[ADR-0006](docs/adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md)）。
- **宿主通用 `KeyPool` 调度**：模型供应商与 MCP 联网搜索工具共用跨源回退 + 单源多 Key 池（支持 `random`、`round_robin`、`failover` 与 `429`/故障自动冷却）。
- **首批 6 家独立 Agent 插件 + `Plan-Only` 安全落盘**：首批覆盖 `opencode`、`claude`、`codex`、`pi`、`dsh`、`zed`（一 Agent 一独立插件），插件仅具白名单只读探测权，所有配置文件改写均经 Diff 预览、自动备份与保格式编辑器（`zenpie-edit`）安全落盘并支持一键回滚。
- **100% 纯 Rust 零 C 编译依赖**：基于 `tokio`、`axum`、纯 Rust `reqwest`（`rustls-tls-no-provider`）、RustCrypto、`tar` + `flate2` 与 `gpui` / `gpui-component`，由 `cargo-deny` 与依赖测试强制守门。

## 架构与设计文档

| 文档 | 内容说明 |
| --- | --- |
| [PRODUCT.md](PRODUCT.md) | 产品定位、Core/Plugin 边界、目标用户、设计原则、明确不做的事与评审自查 |
| [docs/architecture/01-architecture.md](docs/architecture/01-architecture.md) | 总体架构、核心决策、槽位模型、三平台对等集成、技术栈、双仓库布局与里程碑 |
| [docs/architecture/02-layout.md](docs/architecture/02-layout.md) | 桌面端视觉 Token、App Shell 主骨架、4 套标准页面模板、核心工作流与声明式组件映射 |
| [docs/architecture/03-plugin-abi.md](docs/architecture/03-plugin-abi.md) | 纯 Rust + Wasm 双后端 ABI 契约（完整 WIT 与 `abi_stable` 骨架）、`zenpie-plugin` SDK、`plugin.toml` Schema、7 阶段加载器生命周期与一致性测试规范 |
| [docs/architecture/04-cicd-ota.md](docs/architecture/04-cicd-ota.md) | 三平台 CI 质量门禁、`[release]` 受控发版流水线、产物矩阵与分阶段签名策略、双进程纯 Rust OTA 自更新与多仓发版协同 |
| [docs/architecture/05-plugin-discovery-update.md](docs/architecture/05-plugin-discovery-update.md) | 插件仓库 `registry.json` 索引自动维护、官方与社区新插件自发现、已安装插件版本比对、权限 Diff 审批与无感热更新回滚 |
| [docs/architecture/06-e2e-testing.md](docs/architecture/06-e2e-testing.md) | 五层端到端（E2E）测试框架、M0–M4 场景目录、无外网确定性工程约定、BDD 选型评估、扩展清单与 PR 证据规范 |
| [docs/architecture/07-websearch.md](docs/architecture/07-websearch.md) | WebSearch 反射为 MCP 工具架构设计（`web_search`/`fetch` 契约、Profile 归位、搜索源与 `KeyPool`、权限与安全边界） |
| [docs/architecture/08-multi-instance-federation.md](docs/architecture/08-multi-instance-federation.md) | 多实例对等联邦与集成管理规范（多机对等无序互联、默认单跳非传递汇聚、桌面端零黑盒直管与安全域防外泄） |
| [docs/architecture/09-mcp-hub.md](docs/architecture/09-mcp-hub.md) | MCP Hub 规范（HTTP/stdio 自由接入、Official MCP Registry 与社区黄页搜索一键添加、单入口渐进披露与全 GUI 掌控） |
| [docs/architecture/10-skills-hub.md](docs/architecture/10-skills-hub.md) | Skills Hub 规范（开放 `SKILL.md`、纯 Rust 对接 `skills.sh`/GitHub/本地目录、全局 `.agents` 与分 Agent 软链/副本同步、渐进披露与安全审计） |
| [docs/architecture/11-persistence-and-caching.md](docs/architecture/11-persistence-and-caching.md) | 本地优先持久化与多层缓存规范（`~/.zenpie/` 统一布局、单写者边界、UI/运行态/日志持久化、SWR 缓存与插件中心零阻塞首帧） |
| [docs/architecture/12-middleware-and-observer.md](docs/architecture/12-middleware-and-observer.md) | M4 中间件与观察者执行管线规范（多例 `middleware.*` 洋葱拦截链、`BodyHandle` 零拷贝/流式改写、`fail_open`/`fail_closed` 与异步只读 `observer.*` 扇出总线） |
| [docs/architecture/13-cross-device-sync.md](docs/architecture/13-cross-device-sync.md) | M4 跨设备配置与四维 Profile 安全同步规范（用户自有私有 Git 仓库 + 系统 `git` CLI 零 C 传输、可选 `enc:sync:v1:` E2EE 凭据、跨 OS 路径解耦与三方冲突裁决） |
| [docs/specs/core-wasm-abi.md](docs/specs/core-wasm-abi.md) | Core Wasm ABI（字段命名 JSON 载荷、`BodyHandle` 零拷贝直通与 `wasmi` 宿主桥接协议） |
| [docs/guides/dev-environment.md](docs/guides/dev-environment.md) | macOS / Windows / Linux 本地开发环境搭建与常用验证命令 |
| [assets/brand/README.md](assets/brand/README.md) | 品牌资产、5 套标准色阶、图标尺寸档规范与参数化生成脚本 |
| [docs/INDEX.md](docs/INDEX.md) | 全仓文档、知识归档与架构决策记录（ADR）总索引 |

## 插件生态仓库

官方首批插件（`router-core`、`mcp-hub`、`skills-hub`、`provider-std` 及 6 家独立 Agent 插件）与插件目录索引 `registry.json` 维护在独立仓库：

- [https://github.com/ZenAppDev/zenpie-plugins](https://github.com/ZenAppDev/zenpie-plugins)

社区开发者也可以直接建立自己的 GitHub 仓库发布 `.zenpie-plugin` 包，桌面端通过来源仓库 URL + SHA-256 + `plugin.toml` 最小权限清单人工确认即可安全安装。

## 参与协作

本项目采用 **GitHub 全家桶 + `Lazy Consensus` / `Do-ocracy` + 项目级 `docstrata` 上下文管理**。首次拉取仓库后请先完成本地 Context 工具初始化（需 Node.js >= 18）：

```bash
npm install
npm run context:setup
```

详细协作流程、分支与 PR 约定请阅读 [CONTRIBUTING.md](CONTRIBUTING.md) 与 [AGENTS.md](AGENTS.md)。

## 许可证

本项目采用 [MIT License](LICENSE) 开源。
