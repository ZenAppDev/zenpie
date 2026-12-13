//! ZenPie 端到端（E2E）测试共享 Harness（`docs/architecture/05-e2e-testing.md`）。
//!
//! ## 分层边界与演进接缝
//!
//! - **进程内层（Layer A `inproc`）**：由 [`E2eWorld`] 承载隔离磁盘目录树（`plugins/`、
//!   `data/`、`cache/`、`state/`），通过声明式 [`PluginSpec`] 生成真实插件目录与 `plugin.toml`，
//!   串联 `scan_root → digest_dir → gate() → trust-ledger.toml → SlotBus` 的完整跨阶段闭环。
//! - **其余四层同样已落地**，五层的划分见 `docs/architecture/05-e2e-testing.md` 的「五层测试」一节：
//!   - `daemon`：拉起真实 `zenpie serve` 子进程 + 随机双端口 + 本地 `axum` Fake 上游（`src/fakes/`）；
//!   - `desktop`：无头布局树 + 沙箱 `$HOME` `SyncPlan` 落盘回滚与窗口冒烟；
//!   - `conformance`：用同一夹具交叉校验 `zenpie_plugin::testing::FakeHost` 与真实 `zenpie-host`；
//!   - `ota`：打包自测与双进程纯 Rust OTA 四重 SHA-256 跨进程替换冒烟。
//! - **BDD 接缝**：全部场景状态与动作收敛在 [`E2eWorld`] 的 `given_*` / `when_*` 方法上；
//!   将来若触发 Gherkin 重评条件，只需为 `E2eWorld` 派生 `cucumber::World` 并转发步骤即可。

#![forbid(unsafe_code)]

pub mod artifact;
pub mod daemon;
pub mod fakes;
pub mod fixture;
pub mod guest;
pub mod netfakes;
pub mod official;
pub mod upstream;
pub mod world;

pub use artifact::{ArtifactPolicy, DiagnosticSnapshot};
pub use fakes::{FakeHttp, FakeResponse, RecordedRequest};
pub use fixture::{ModuleSpec, PluginSpec};
pub use guest::{GuestVariant, guest_wasm};
pub use world::{
    BootOutcome, E2eWorld, GateLatch, chain_handler, echo_handler, fn_handler, utf8_body,
};
