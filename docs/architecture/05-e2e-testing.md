# 端到端测试

## 这篇讲什么

[`tests/e2e/`](../../tests/e2e/)（crate `zenpie-e2e`）验证跨 crate 的完整链路：插件从落盘到被唤醒，网关从收到请求到把响应交回客户端，发版从下载到替换。各 crate 自己的单元测试管模块内部的状态机和分支。要改测试、加场景或审 PR 的人读这篇。

## 五层测试

五层共用同一套夹具和本地假服务，区别在于站在哪一层验证。已经落地的场景以 [`tests/e2e/tests/`](../../tests/e2e/tests/) 的源码为准。

- **进程内（`inproc`）**：`E2eWorld` 搭一套隔离的目录树（插件、数据、缓存、状态），按 `PluginSpec` 生成真实的插件目录与 `plugin.toml`，跑完扫描、校验、信任登记到槽位调用的整条链路。被测插件是用 `zenpie-plugin` SDK 真编译出来的 Wasm 模块，不是手写字节码。
- **后台服务进程（`daemon`）**：拉起真实的 `zenpie serve` 子进程，每个场景独占自己的 `ZENPIE_HOME`，推理接口和管理接口都绑 `127.0.0.1:0` 取随机端口。就绪信号从 serve 打印的 `ready` 行里读，场景结束先请求优雅停机，超时再强杀。
- **桌面端（`desktop`）**：无头跑桌面端的界面树与内嵌 `zenpie-agent`，`$HOME` 换成沙箱目录，验证能力表勾选后的可见集、同步计划落盘与回滚。
- **插件合规（[`conformance_plugin.rs`](../../tests/e2e/tests/conformance_plugin.rs)）**：用 `zenpie-plugin::testing` 的一致性套件检查清单与能力声明，再让同一套夹具在真实宿主上跑一遍，确认两边结论一致；顺带验证离线预览工具 `zenpie-preview` 的兼容行为。
- **发版与自更新（[`ota_updater.rs`](../../tests/e2e/tests/ota_updater.rs)）**：用本地假 GitHub Releases 服务走完下载、校验、跨进程替换和崩溃后的恢复。

还有两类场景没进套件，等能力落地再补：脱敏中间件接本机识别模型（[ADR-0017](../adr/0017-Redact-then-restore-with-host-local-detection.md)）；`rust-dylib` 动态库加载（[ADR-0006](../adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md)）。

## 写测试的规则

- 不访问真实公网。GitHub、上游模型接口这类外部依赖都用 [`tests/e2e/src/`](../../tests/e2e/src/) 里的本地假服务，它们能录制请求、按脚本返回状态码，并在析构时立即关停。
- 每个场景独占一个临时目录和一个随机端口，场景之间不共享磁盘和端口。
- 时序用 `ManualClock`、`tokio` 的暂停时间、`Notify` 和 `Barrier` 对齐，不靠固定 `sleep` 猜。
- 断言优先落在结构化的枚举、错误码和状态快照上。
- 源码和测试文件都启用 `#![forbid(unsafe_code)]`。
- `.unwrap()` 由工作区的 clippy 约束管：根 [`Cargo.toml`](../../Cargo.toml) 把 `unwrap_used` 记成警告，手动触发的 `test` 作业里 `RUSTFLAGS: -D warnings` 让这条警告变成错误。
- 测试失败时自动保留现场：[`tests/e2e/src/artifact.rs`](../../tests/e2e/src/artifact.rs) 把工作区副本和 `diagnosis.json` 写到 `ZENPIE_E2E_ARTIFACT_DIR` 指定的目录，没设这个变量就写到系统临时目录。`ZENPIE_E2E_KEEP_ARTIFACTS` 接受 `1`、`true` 和 `yes`，设了以后即使场景通过也保留。
- 端到端测试目前只在手动触发的 workflow 里跑：`workflow_dispatch` 勾选 `run_e2e` 才执行，PR 不跑，见 [`.github/workflows/ci.yml`](../../.github/workflows/ci.yml) 的 `e2e` 作业。

为什么不用 cucumber：2026-12-07 实测 `cucumber` 会带进约 130 个传递依赖，它的许可证 `BlueOak-1.0.0` 不在 [`deny.toml`](../../deny.toml) 允许的许可证列表里。所以场景直接写成 `E2eWorld` 上的 `given_*` 和 `when_*` 方法，只用标准 `cargo test`。

## 性能基准

两个基准是 [`tests/e2e/benches/wasm_proxy_perf.rs`](../../tests/e2e/benches/wasm_proxy_perf.rs) 和 [`tests/e2e/benches/protocol_sse_perf.rs`](../../tests/e2e/benches/protocol_sse_perf.rs)，各自的阈值写在文件头注释里。

共享 CI 机器的计时抖动大，单次测量的绝对值不可信，所以两个基准都做同机配对比较：同一轮里交替测本地直连和经过 Wasm 管线的耗时，再比较两者的差，让同一台机器的抖动在相减时抵消。

除了计时，还有不依赖计时的结构断言：[`tests/e2e/tests/inproc_wasm.rs`](../../tests/e2e/tests/inproc_wasm.rs) 检查直通路径下上游字节不进 Wasm 线性内存，实例被闲置回收后再次调用也不重新编译。

## PR 要贴什么证据

[CONTRIBUTING.md](../../CONTRIBUTING.md) 要求代码 PR 附带真实跑过的验证证据（命令输出或截图），作者对每一行 diff 负责。具体跑哪些检查以 [`.github/workflows/ci.yml`](../../.github/workflows/ci.yml) 为准；没在本机跑过的跨平台项要写清楚。
