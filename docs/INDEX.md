# INDEX

本项目全仓文档索引。代码里看不出来的决策、实验数据和外部限制记在 `docs/adr/`，一条结论一个文件。修改下面“按代码位置”列出的文件之前，先打开对应的 ADR，核对它记录的条件。

## 核心文档导览

| 文档 | 类别 | 内容说明 |
| --- | --- | --- |
| [README.md](../README.md) | 根目录 | 项目简介、当前阶段进展、核心特点与生态仓库入口 |
| [PRODUCT.md](../PRODUCT.md) | 根目录 | 产品定位、Core/Plugin 边界、设计原则、明确不做的事与评审自查（最高产品优先级） |
| [CONTRIBUTING.md](../CONTRIBUTING.md) | 根目录 | 协作与合并规则、分档共识、文档与 AI 协作底线 |
| [AGENTS.md](../AGENTS.md) | 根目录 | 事实源地图、核心开发红线与 `docstrata` 使用规则 |
| [architecture/01-architecture.md](architecture/01-architecture.md) | 架构 | 总体架构、核心决策、槽位模型、三平台对等集成、技术栈、双仓库布局与里程碑 |
| [architecture/02-layout.md](architecture/02-layout.md) | 架构 | 桌面端视觉 Token、App Shell 主骨架、4 套标准页面模板、核心工作流与声明式组件映射 |
| [architecture/03-plugin-abi.md](architecture/03-plugin-abi.md) | 架构 | 纯 Rust + Wasm 双后端 ABI 契约（WIT 与 `abi_stable`）、`zenpie-plugin` SDK、`plugin.toml` Schema 与 7 阶段加载器生命周期 |
| [architecture/04-cicd-ota.md](architecture/04-cicd-ota.md) | 架构 | 三平台 CI 质量门禁、`[release]` 发版流水线、产物与分阶段签名、双进程纯 Rust OTA 自更新 |
| [architecture/05-plugin-discovery-update.md](architecture/05-plugin-discovery-update.md) | 架构 | 插件仓库 `registry.json` 索引自动维护、新插件自发现、版本比对、权限 Diff 审批与热更新回滚 |
| [architecture/06-e2e-testing.md](architecture/06-e2e-testing.md) | 架构 | 五层端到端（E2E）测试框架、M0–M4 场景目录、无外网确定性工程约定、BDD 选型评估与扩展指南 |
| [architecture/07-websearch.md](architecture/07-websearch.md) | 架构 | WebSearch 反射为 MCP 工具架构设计（`web_search`/`fetch` 契约、Profile 归位、搜索源与 `KeyPool`、权限与安全边界） |
| [architecture/08-multi-instance-federation.md](architecture/08-multi-instance-federation.md) | 架构 | 多实例对等联邦与集成管理规范（多机对等无序互联、默认单跳非传递汇聚、桌面端零黑盒直管与安全域防外泄） |
| [architecture/09-mcp-hub.md](architecture/09-mcp-hub.md) | 架构 | MCP Hub 规范（HTTP/stdio 自由接入、Official MCP Registry 与社区黄页搜索一键添加、三维分配矩阵与全 GUI 掌控） |
| [architecture/10-skills-hub.md](architecture/10-skills-hub.md) | 架构 | Skills Hub 规范（开放 `SKILL.md`、纯 Rust 对接 `skills.sh`/GitHub/本地目录、安全审计、L1/L2/L3 渐进加载与安全落盘） |
| [architecture/11-persistence-and-caching.md](architecture/11-persistence-and-caching.md) | 架构 | 本地优先持久化与多层缓存规范（`~/.zenpie/` 统一布局、单写者边界、UI/运行态/日志持久化、SWR 缓存与插件中心零阻塞首帧） |
| [architecture/12-middleware-and-observer.md](architecture/12-middleware-and-observer.md) | 架构 | M4 中间件与观察者执行管线规范（多例 `middleware.*` 洋葱拦截链、`BodyHandle` 零拷贝/流式改写、`fail_open`/`fail_closed` 与异步只读 `observer.*` 扇出总线） |
| [architecture/13-cross-device-sync.md](architecture/13-cross-device-sync.md) | 架构 | M4 跨设备配置安全同步规范（用户自有私有 Git 仓库 + 系统 `git` CLI 零 C 传输、单写者快照、可选 `enc:sync:v1:` E2EE、跨 OS 路径解耦与三方冲突裁决） |
| [architecture/14-protocol-translation.md](architecture/14-protocol-translation.md) | 架构 | M×N 协议转换规范（独占 `protocol` 槽位、Core Wasm ABI `1.1` 次版本演进、4 协议全量互转、同协议零拷贝直通、异构 Failover、对等联邦兜底转换与有损降级） |
| [specs/core-wasm-abi.md](specs/core-wasm-abi.md) | 规范 | Core Wasm ABI 字段命名 JSON 协议与 `wasmi` 宿主桥接细节 |
| [specs/decision-routing-scope.md](specs/decision-routing-scope.md) | 规范 | 路由组按需接入单决策后端动态选模、会话亲和保缓存与 `p50/p90` 动态超时熔断的首期范围及 E2E 验收规范 |
| [guides/dev-environment.md](guides/dev-environment.md) | 指南 | 三平台本地开发环境搭建与常用校验命令 |
| [assets/brand/README.md](../assets/brand/README.md) | 品牌 | 折纸 Z 符号、5 套标准色阶、2D/2.5D/≤32px 图标规范、命名规则 `ZenPie` 与 `build.py` 生成脚本 |
| [knowledge/m0-desktop-prototype.md](knowledge/m0-desktop-prototype.md) | 知识 | M0 桌面端原型实跑记录与界面截图 |
| [knowledge/wasmi-spike-results.md](knowledge/wasmi-spike-results.md) | 知识 | `wasmi` Core Wasm Spike 实测数据与基线结论 |
| [knowledge/wasmi-protocol-sse-spike.md](knowledge/wasmi-protocol-sse-spike.md) | 知识 | Phase 0 `wasmi` 跨协议流式 SSE 转换 Spike 实测报告（32k events/s、32 路并发、零句柄泄漏） |
| [knowledge/zero-c-dependency-audit.md](knowledge/zero-c-dependency-audit.md) | 知识 | 网关零 C 与桌面端白名单依赖审计记录 |

<!-- docstrata:begin 以下由 docstrata 生成，手改会被覆盖 -->

## ADR（9 条）

- [ADR-0002](adr/0002-Use-wasmi-for-pure-Rust-zero-C-Wasm-plugins.md) Use wasmi for pure Rust zero-C Wasm plugins · 重查：wasmtime removes C helper compilation or wasmi adds native Component Model
- [ADR-0003](adr/0003-Use-a-JSON-field-named-Core-Wasm-ABI-instead-of.md) Use a JSON field-named Core Wasm ABI instead of the Canonical ABI · 重查：wasmi gains native Component Model support or plugin control-plane payloads routinely exceed tens of KB
- [ADR-0005](adr/0005-Keep-node-admin-keys-in-the-OS-keyring-with-a-06.md) Keep node admin keys in the OS keyring with a 0600 file fallback · 重查：keyring switches its Linux backend to libdbus, zbus or secret-service gains a C build dependency, or gpui drops zbus
- [ADR-0006](adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md) Defer Track B rust-dylib out of 1.0 ABI scope · 重查：a real plugin hits a wasmi throughput ceiling or requires native OS syscalls
- [ADR-0007](adr/0007-Use-a-private-Git-repo-via-system-git-CLI-for-de.md) Use a private Git repo via system git CLI for device sync · 重查：a pure Rust Git client natively supports ssh-agent and OS credential helpers or live sub-second sync is needed
- [ADR-0008](adr/0008-Generate-brand-assets-from-code-with-graphite-li.md) Generate brand assets from code with graphite-light default · 重查：rebranding or adopting a dedicated design tool pipeline or switching the default desktop accent/icon theme
- [ADR-0010](adr/0010-Add-exclusive-protocol-slot-with-ABI-1-1-for-MxN.md) Add exclusive protocol slot with ABI 1.1 for MxN translation · 重查：wasmi streaming SSE translation hits a throughput or fuel ceiling in Phase 0 spike, or the host ships ABI 2.0
- [ADR-0011](adr/0011-Version-contract-crates-at-1-0-and-retire-ABI-0-1.md) Version contract crates at 1.0 and retire ABI 0.1 · 重查：wasmi gains native Component Model support, ABI introduces a 1.1 minor generation, or a contract crate must release in lockstep with the host
- [ADR-0012](adr/0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md) Allow mimalloc and vc-ltl with core zero-C guard · 重查：mimalloc or vc-ltl changes build requirements, gpui-kit changes desktop C sources, or core/host requires a C dependency

## 按代码位置

修改这些文件之前，先打开对应的 ADR。

- `.github/workflows/rust.yml`：ADR-0012
- `assets/brand/**`：ADR-0008
- ``
  - `Cargo.toml`：ADR-0002、ADR-0011、ADR-0012
  - `deny.toml`：ADR-0012
  - `Dockerfile`：ADR-0012
- `crates/**`：ADR-0012
- `crates/desktop/Cargo.toml`：ADR-0005
- `crates/desktop/src/federation.rs`：ADR-0005
- `crates/zenpie-abi/**`：ADR-0002、ADR-0003、ADR-0006、ADR-0010、ADR-0011
- `crates/zenpie-core/**`：ADR-0007
- `crates/zenpie-host/**`：ADR-0002、ADR-0003、ADR-0006
- `crates/zenpie-host/src/`
  - `manifest.rs`：ADR-0011
  - `slot.rs`：ADR-0010
- `crates/zenpie-host/src/wasm/**`：ADR-0011
- `crates/zenpie-plugin-test/**`：ADR-0006
- `crates/zenpie-plugin/**`：ADR-0002、ADR-0003、ADR-0006
- `crates/zenpie-x/**`：ADR-0007
- `crates/zenpied/src/gateway/inference.rs`：ADR-0010
- `docs/architecture/`
  - `03-plugin-abi.md`：ADR-0002、ADR-0006
  - `11-persistence-and-caching.md`：ADR-0007
  - `13-cross-device-sync.md`：ADR-0007
  - `14-protocol-translation.md`：ADR-0010
- `docs/specs/core-wasm-abi.md`：ADR-0003、ADR-0011
- `scripts/release/`
  - `make_dmg.sh`：ADR-0008
  - `package.py`：ADR-0008
  - `releaselib.py`：ADR-0011
- `tests/deps/**`：ADR-0012
- `wit/**`：ADR-0003、ADR-0010

## 其他文档

- [specs/core-wasm-abi.md](specs/core-wasm-abi.md)
- [specs/decision-routing-scope.md](specs/decision-routing-scope.md)
- [guides/dev-environment.md](guides/dev-environment.md)
- [architecture/01-architecture.md](architecture/01-architecture.md)
- [architecture/02-layout.md](architecture/02-layout.md)
- [architecture/03-plugin-abi.md](architecture/03-plugin-abi.md)
- [architecture/04-cicd-ota.md](architecture/04-cicd-ota.md)
- [architecture/05-plugin-discovery-update.md](architecture/05-plugin-discovery-update.md)
- [architecture/06-e2e-testing.md](architecture/06-e2e-testing.md)
- [architecture/07-websearch.md](architecture/07-websearch.md)
- [architecture/08-multi-instance-federation.md](architecture/08-multi-instance-federation.md)
- [architecture/09-mcp-hub.md](architecture/09-mcp-hub.md)
- [architecture/10-skills-hub.md](architecture/10-skills-hub.md)
- [architecture/11-persistence-and-caching.md](architecture/11-persistence-and-caching.md)
- [architecture/12-middleware-and-observer.md](architecture/12-middleware-and-observer.md)
- [architecture/13-cross-device-sync.md](architecture/13-cross-device-sync.md)
- [architecture/14-protocol-translation.md](architecture/14-protocol-translation.md)
- [knowledge/m0-desktop-prototype.md](knowledge/m0-desktop-prototype.md)
- [knowledge/wasmi-protocol-sse-spike.md](knowledge/wasmi-protocol-sse-spike.md)
- [knowledge/wasmi-spike-results.md](knowledge/wasmi-spike-results.md)
- [knowledge/zero-c-dependency-audit.md](knowledge/zero-c-dependency-audit.md)

<!-- docstrata:end -->
