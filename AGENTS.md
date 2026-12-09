# ZenPie Agent Guide

ZenPie 是 100% 纯 Rust 实现的**微内核插件加载器与通用 Agent 接入中心**（零 C/C++ 编译依赖，macOS / Windows / Linux 三平台对等；官方首批插件与索引维护在独立仓库 `ZenAppDev/zenpie-plugins`）。

## 事实源地图（开工前先读）

- **产品定位与原则（最高产品优先级）**：[PRODUCT.md](PRODUCT.md)（产品范围、Core/Plugin 边界、目标用户、设计原则、明确不做的事与评审自查）
- **总体架构**：[docs/architecture/01-architecture.md](docs/architecture/01-architecture.md)（核心边界、槽位基数、技术栈、里程碑与待决策项）
- **桌面端布局规范**：[docs/architecture/02-layout.md](docs/architecture/02-layout.md)（视觉 Token、App Shell 骨架、页面模板与声明式组件映射）
- **插件 ABI 与加载器**：[docs/architecture/03-plugin-abi.md](docs/architecture/03-plugin-abi.md)（WIT / `abi_stable` 契约、`plugin.toml` Schema、7 阶段生命周期）
- **CI/CD 发版与 OTA 自更新**：[docs/architecture/04-cicd-ota.md](docs/architecture/04-cicd-ota.md)（三平台 CI 门禁、`[release]` 发版流水线、产物与分阶段签名、双进程纯 Rust OTA 自更新）
- **插件索引自发现与更新**：[docs/architecture/05-plugin-discovery-update.md](docs/architecture/05-plugin-discovery-update.md)（`registry.json` 索引自动生成、新插件自发现、已装插件版本比对、权限 Diff 审批与热更新回滚）
- **端到端测试与验收规范**：[docs/architecture/06-e2e-testing.md](docs/architecture/06-e2e-testing.md)（五层 E2E 架构、M0–M4 场景目录、无外网确定性工程约定、扩展步骤与 PR 证据规范）
- **WebSearch（MCP 工具）规范**：[docs/architecture/07-websearch.md](docs/architecture/07-websearch.md)（WebSearch 反射为 MCP 工具的定位、契约、路由/Profile 归位、搜索源与 `KeyPool`、权限与安全边界）
- **多实例对等联邦规范**：[docs/architecture/08-multi-instance-federation.md](docs/architecture/08-multi-instance-federation.md)（多机对等无序互联、默认单跳非传递汇聚、桌面端零黑盒直管与安全域防外泄）
- **MCP Hub 规范**：[docs/architecture/09-mcp-hub.md](docs/architecture/09-mcp-hub.md)（自由接入远程 HTTP / 本机 stdio MCP、Official MCP Registry 与社区黄页一键发现、三维矩阵与全 GUI 掌控）
- **Skills Hub 规范**：[docs/architecture/10-skills-hub.md](docs/architecture/10-skills-hub.md)（开放 `SKILL.md` 规范、纯 Rust 对接 `skills.sh` / GitHub / 本地目录一键发现、安全审计、L1/L2/L3 渐进加载与安全落盘）
- **本地优先持久化与多层缓存规范**：[docs/architecture/11-persistence-and-caching.md](docs/architecture/11-persistence-and-caching.md)（`~/.zenpie/` 统一布局与单写者边界、UI/运行态/日志持久化、SWR 索引与归档缓存、插件中心零阻塞首帧与损坏分级自愈）
- **中间件与观察者执行管线规范**：[docs/architecture/12-middleware-and-observer.md](docs/architecture/12-middleware-and-observer.md)（`zenpied` 多例 `middleware.*` 洋葱拦截链、流式 `BodyHandle` 零拷贝/改写、`fail_open`/`fail_closed` 隔离与异步只读 `observer.*` 扇出总线）
- **跨设备配置与四维 Profile 同步规范**：[docs/architecture/13-cross-device-sync.md](docs/architecture/13-cross-device-sync.md)（用户自有私有 Git 仓库 + 系统 `git` CLI 零 C 同步、单写者规范快照、可选 `enc:sync:v1:` E2EE 凭据、跨 OS 路径解耦与三方哈希漂移冲突裁决）
- **M×N 协议转换规范**：[docs/architecture/14-protocol-translation.md](docs/architecture/14-protocol-translation.md)（网关独占 `protocol` 槽位、Core Wasm ABI `1.1` 次版本演进、4 协议全量互转、同协议零拷贝直通、异构 Failover 与对等联邦兜底转换）
- **Core Wasm ABI 规范**：[docs/specs/core-wasm-abi.md](docs/specs/core-wasm-abi.md)（Core Wasm 线性内存 JSON 载荷、`BodyHandle` 零拷贝流式直通与 `wasmi` 宿主桥接协议）
- **品牌资产与视觉规范**：[assets/brand/README.md](assets/brand/README.md)（折纸 Z 符号几何、5 套 OKLCH 标准色阶、2D/2.5D/≤32px 三档规范、Geist 轮廓字标、命名规则 `ZenPie` 与参数化脚本 `build.py`）
- **文档与决策索引**：[docs/INDEX.md](docs/INDEX.md)（全仓文档与 `docs/adr/` 索引）
- **团队协作与提交流程**：[CONTRIBUTING.md](CONTRIBUTING.md)（0→1 探索期共识规则、PR/Commit 规范、AI 协作底线）

## 核心开发红线

1. **禁止直推 `main`**：所有代码与文档改动一律拉分支提 PR，统一 `Squash and merge`；PR 标题使用 Conventional Commits 英文前缀（如 `feat:`、`fix:`、`docs:`），描述中文优先、兼容英文。
2. **中大型改动先对齐 Spec**：涉及跨模块边界、公共 API/ABI、新功能设计时，先提 Issue 或 Spec-only PR，走 **24h Lazy Consensus**；改动 `docs/architecture/` 或核心基线约束需架构负责人/维护者显式 `+1`。
3. **文档与命名规范**：文档正文中文为主，**文件名与 ADR 标题使用英文**；文档须归入 `docs/` 规范子目录。
4. **代码期架构守门**：严守 `01-architecture.md` 中的边界约束（纯 Rust 零 C 编译依赖、官方插件与社区插件零特权差异、前后端解耦）；若某项约束需调整，先发起共识并记录 ADR，不要在代码里悄悄绕过。
5. **项目级 Context 工具**：本项目采用项目级 `docstrata` 管理 ADR 与文档索引，通过 `npm run context:check` 校验、`npm run context:index` 刷新索引；开发过程中遇到满足下方四条条件的不可逆技术决策时，使用 `npx docstrata record` 记录 ADR。

<!-- docstrata:begin 以下由 docstrata 生成，手改会被覆盖 -->

## 项目上下文（docstrata）

### 记录

定下方案取舍、测出关键数据或发现外部限制时，先把它写成测试、类型或代码旁的注释。写不进代码时，确认它同时满足下面四个条件，再用 `docstrata record` 记成一条 ADR：

1. **改回去的代价高。** 换掉要花很多时间，例如数据库、鉴权方式和模块边界。
2. **读代码的人会想知道原因。** 后来的人会疑惑为什么这样做，或者会重新提出被否决的方案。
3. **有过真实的取舍。** 当时有别的可行方案。实测数据和外部限制也算，它们是取舍的依据。
4. **现在仍然有效。**

只记录你能确认四个条件都成立的内容。记录之后，在回复末尾用一句话告诉用户记了什么。写法见 `docstrata` skill。

### 读取

提出方案或修改代码之前，先看下面的清单。清单中有相关的 ADR，或者某条 ADR 的代码路径包含你要修改的文件时，打开全文，核对它记录的日期和测试条件：

- **条件没有变化：** 引用原结论，并说明当时否决其他方案的原因。
- **条件已经变化：** 说明原结论只适用于旧条件，建议先做一次小样本重测。
- **结论已经被推翻：** 用 `docstrata record --supersedes <旧编号>` 记一条新 ADR，命令会删除旧文件。

### 文档目录

`docs/` 下的文档放进这些子目录：`adr/`、`specs/`、`guides/`、`architecture/`、`knowledge/`、`archive/`。文档使用英文/ASCII 文件名，例外文件可在 `.docstrata/config.json` 的 `keepOriginalNames` 中配置。提交前运行 `docstrata check`。

### ADR 清单（9 条）

全文在 `docs/adr/` 下，文件名以编号开头。

- ADR-0002 Use wasmi for pure Rust zero-C Wasm plugins · `Cargo.toml` +4
- ADR-0003 Use a JSON field-named Core Wasm ABI instead of the Canonical ABI · `docs/specs/core-wasm-abi.md` +4
- ADR-0004 Gateway stays zero C while desktop C sources are audited per platform · `crates/**` +2
- ADR-0005 Keep node admin keys in the OS keyring with a 0600 file fallback · `crates/desktop/src/federation.rs` +1
- ADR-0006 Defer Track B rust-dylib out of 1.0 ABI scope · `crates/zenpie-abi/**` +4
- ADR-0007 Use a private Git repo via system git CLI for device sync · `docs/architecture/13-cross-device-sync.md` +3
- ADR-0008 Generate brand assets from code with graphite-light default · `assets/brand/**` +2
- ADR-0009 Version contract crates at 1.0 and keep ABI 0.1 side by side · `crates/zenpie-abi/**` +5
- ADR-0010 Add exclusive protocol slot with ABI 1.1 for MxN translation · `docs/architecture/14-protocol-translation.md` +4

<!-- docstrata:end -->
