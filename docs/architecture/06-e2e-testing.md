# ZenPie 端到端测试框架与验收规范

> 定位：定义工作区端到端验收套件（[`tests/e2e/`](../../tests/e2e/)，crate `zenpie-e2e`）的五层隔离模型、无外网确定性（Hermetic）工程纪律、性能配对差分基准以及尚未落地的远期追踪项。已落地场景清单以 [`tests/e2e/tests/`](../../tests/e2e/tests/) 中的可执行测试源码为唯一真源，不在文档中重复手抄。
> 配套文档：[01-architecture.md](01-architecture.md)、[03-plugin-abi.md](03-plugin-abi.md)、[04-cicd-ota.md](04-cicd-ota.md)、[CONTRIBUTING.md](../../CONTRIBUTING.md)。

---

## 1. 五层验收模型

单 crate `tests/` 负责模块内部状态机与语法分支；[`tests/e2e/`](../../tests/e2e/) 站在真实磁盘目录、跨进程 HTTP/IPC 与用户可感知行为视角验证完整链路：

| 层级 | 承载位置 | 驱动与隔离边界 |
| --- | --- | --- |
| **Layer A（进程内宿主 `inproc`）** | [`tests/e2e/tests/`](../../tests/e2e/tests/)（`inproc_*.rs`） | 在独立 `TempDir` 上直接驱动 `zenpie-host` Stage 0–7（`wasmi` 实例化、Fuel/内存沙箱、懒加载回收、热重载）、权限账本、`SlotBus`、`zenpie-agent`（含 `edit` 保格式编辑），时间由 `ManualClock` 或 `tokio::time::pause()` 控制 |
| **Layer B（后台服务进程 `daemon`）** | [`tests/e2e/tests/`](../../tests/e2e/tests/)（`daemon_*.rs`、`persist_caching.rs`） | 拉起真实 `zenpie serve` 子进程（绑定 `127.0.0.1:0` 随机双端口、隔离 `ZENPIE_HOME` 与短路径 IPC、`ZENPIE_NO_UPDATE=1`），上游模型、搜索、MCP、远程服务器与 `registry.json` 全部由进程内 `axum` Fake 服务承载 |
| **Layer C（桌面工作台 `desktop`）** | [`crates/zenpie-desktop/tests/`](../../crates/zenpie-desktop/tests/)、[`tests/e2e/tests/`](../../tests/e2e/tests/)（`desktop_*.rs`） | 重定向虚拟 `HOME` / `USERPROFILE`、注入内存测试钥匙串与 `ZENPIE_NO_INSTALL=1`，验证 WCAG AA 对比度、7 类插件分类与侧栏防膨胀、二维分配矩阵同步及 6 款 AI 工具 `SyncPlan` 保格式落盘与回滚，严禁触碰宿主机真实用户目录或注册表 |
| **Layer D（插件合规 `plugin-conformance`）** | [`crates/zenpie-plugin/src/testing.rs`](../../crates/zenpie-plugin/src/testing.rs)、[`tests/e2e/tests/conformance_plugin.rs`](../../tests/e2e/tests/conformance_plugin.rs) | 公开契约 crate `zenpie-plugin`（`testing` 特性，零 `zenpie-host` 反向依赖）提供 `FakeHost` 与 7 项标准合规断言，在主仓交叉比对 `FakeHost` 与真实 `zenpie-host` 语义一致，并供 `ZenAppDev/zenpie-plugins` 与社区插件仓直接复用 |
| **Layer E（发版与单二进制 OTA `ota-release`）** | [`tests/e2e/release_pipeline.py`](../../tests/e2e/release_pipeline.py)、[`tests/e2e/tests/ota_updater.rs`](../../tests/e2e/tests/ota_updater.rs) | 在临时裸 Git 仓运行全部发版脚本 `--self-test` 并打包核验归档与 `.sha256`；通过本地 Fake Releases 驱动真实单二进制 `zenpie` 排空停止、跨进程原子替换、重拉起与 3 次失败熔断 |

---

## 2. 延期与待解锁场景跟踪

严禁在 `tests/e2e` 中编写空测试、永真桩或长期无 Issue 的 `#[ignore]` 占位用例。当前仅以下两项远期扩展尚未进入可执行套件：

| 场景 ID | 范围 | 所属层 | 验收重点 | 解锁前置条件 |
| --- | --- | --- | --- | --- |
| `E2E-ECO-003` | 脱敏中间件接入宿主本机识别模型 | Layer B + Layer D | 选路摘要仅含脱敏后文本；已发出历史在后续轮次逐字节不变；新代 `host-detect` 权限与 world 守门；模型经用户确认下载并核验 SHA-256；停用零残留（[ADR-0017](../adr/0017-Redact-then-restore-with-host-local-detection.md)） | WIT `1.x` 新增 `host-detect` 导入与宿主纯 Rust 本机识别后端落地 |
| `E2E-LOADER-008` | Post-1.0 Track B `rust-dylib` 动态库加载 | Layer A | 独立 inode 副本加载、布局核验、初始化 panic 隔离与重载不调用 `dlclose`/`FreeLibrary` | [ADR-0006](../adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md) 重查条件触发并引入独立动态库 ABI 扩展包 |

---

## 3. 核心工程纪律

### 3.1 Hermetic 无外网、随机端口与确定性时序

1. **100% 离线可过**：任何测试不得访问真实公网（`api.github.com`、`raw.githubusercontent.com` 或上游模型 API），统一使用 [`tests/e2e/src/`](../../tests/e2e/src/) 中的本地 `axum` Fake 服务（支持请求录制、状态码脚本队列并在 `Drop` 时立即优雅关停）。
2. **完全隔离与确定性同步**：每场景独占 `TempDir` 与随机端口 `127.0.0.1:0`；并发与排空时序统一用 `ManualClock`、`tokio::time::pause()` 或 `Notify`/`Barrier`/`oneshot` 对齐，禁止靠固定 `sleep` 猜时序，CI 不开启自动重跑掩盖偶发失败。
3. **结构化断言与代码红线**：优先断言结构化枚举、机器错误码与状态快照；`tests/e2e` 启用 `#![forbid(unsafe_code)]` 且禁止 `.unwrap()`。
4. **失败诊断自动保留**：正常通过随 `TempDir` 即刻清空；发生 panic 且设置了 `ZENPIE_E2E_ARTIFACT_DIR=<dir>`（或显式开启 `ZENPIE_E2E_KEEP_ARTIFACTS=1`）时，自动将临时工作区副本、状态快照与子进程日志转储至 `<artifact_dir>/<scenario_id>-<timestamp>/`。

### 3.2 性能基准双轨规范（`< 5 ms` 编译与 `< 1 ms` 流式开销）

为消除共享 CI 虚拟机调度抖动导致的墙钟假阳性，Wasm 性能验收采用双轨验证（基线：`LazyTranslation` 1.1 MB 模块加载约 2.6 ms、SSE 改写约 15 µs/事件，协议槽位设计见 [ADR-0010](../adr/0010-Add-exclusive-protocol-slot-with-ABI-1-1-for-MxN.md)）：

- **常驻结构不变量（[`tests/e2e/tests/inproc_wasm.rs`](../../tests/e2e/tests/inproc_wasm.rs)）**：断言 `BodyHandle` 直通转发千级 SSE 分片期间 Wasm 线性内存零增长、控制面跨边界调用次数为 $O(1)$，且并发请求下 `wasmi::Module::new` 仅编译 1 次。
- **同机配对差分基准（[`tests/e2e/benches/wasm_proxy_perf.rs`](../../tests/e2e/benches/wasm_proxy_perf.rs)、[`tests/e2e/benches/protocol_sse_perf.rs`](../../tests/e2e/benches/protocol_sse_perf.rs)）**：交替采样本地直连 $T_{\text{direct}}$ 与经网关 Wasm 管线 $T_{\text{proxied}}$，验证 `Module::new` p95 `< 5 ms`、流式代理附加 $\Delta T$ p95 `< 1 ms`。

### 3.3 为什么采用纯 Rust `E2eWorld` 而不引入 `cucumber`

2026-12-07 实测 `cucumber 0.23.0` 会拉入约 130 个传递依赖、双主版本 `syn`（2.x 与 3.x），且其 `synthez*` 依赖的唯一许可证 `BlueOak-1.0.0` 被本仓 [`deny.toml`](../../deny.toml) 直接拦截。因此 `zenpie-e2e` 直接基于标准 `cargo test` 采用零新增依赖、编译期类型安全的 `E2eWorld`（`given_*` / `when_*` / `then_*` 方法编排，测试函数以 `/// E2E-<DOMAIN>-<NNN>: ...` 注释与 `e2e_<domain>_<nnn>_*` 命名双向绑定）。

---

## 4. PR 验证证据清单

按照 [CONTRIBUTING.md](../../CONTRIBUTING.md) 要求，代码与文档 PR 须贴出真实本地执行命令与结论（未在本地执行的跨平台项须如实说明）：

```text
1. 格式、文档链接与静态检查：
   - cargo fmt --all -- --check
   - RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
   - cargo clippy --workspace --all-targets -- -D warnings
2. 零 C 依赖与分层守门：
   - cargo test -p zenpie-deps-guard
   - CC=/bin/false CXX=/bin/false cargo build -p zenpie-gateway -p zenpie-host -p zenpie-core
3. 单元与端到端测试：
   - cargo test --workspace --exclude zenpie-e2e
   - cargo test -p zenpie-e2e <相关场景>（及 python tests/e2e/release_pipeline.py）
4. 文档索引与上下文守门：
   - npm run context:check && node scripts/context-lint.mjs --all
```
