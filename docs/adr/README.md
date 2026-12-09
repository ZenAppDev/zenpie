# 项目决策与经验记录（`docs/adr/`）

这里记录代码里看不出来的决策、被否决的方案、实验数据和外部限制。每个文件是一条现在仍然有效的结论。

<!-- docstrata:begin 以下由 docstrata 生成，手改会被覆盖 -->

有效 9 条，共 9 条。

- [ADR-0002](0002-Use-wasmi-for-pure-Rust-zero-C-Wasm-plugins.md) Use wasmi for pure Rust zero-C Wasm plugins · `Cargo.toml` +4 · 重查：wasmtime removes C helper compilation or wasmi adds native Component Model
- [ADR-0003](0003-Use-a-JSON-field-named-Core-Wasm-ABI-instead-of.md) Use a JSON field-named Core Wasm ABI instead of the Canonical ABI · `docs/specs/core-wasm-abi.md` +4 · 重查：wasmi gains native Component Model support or plugin control-plane payloads routinely exceed tens of KB
- [ADR-0004](0004-Gateway-stays-zero-C-while-desktop-C-sources-are.md) Gateway stays zero C while desktop C sources are audited per platform · 别名 ADR-0001 · `crates/**` +2 · 重查：gpui-kit upgrade changes the desktop C sources or cargo metadata gains per-target feature resolution
- [ADR-0005](0005-Keep-node-admin-keys-in-the-OS-keyring-with-a-06.md) Keep node admin keys in the OS keyring with a 0600 file fallback · `crates/desktop/src/federation.rs` +1 · 重查：keyring switches its Linux backend to libdbus, zbus or secret-service gains a C build dependency, or gpui drops zbus
- [ADR-0006](0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md) Defer Track B rust-dylib out of 1.0 ABI scope · `crates/zenpie-abi/**` +4 · 重查：a real plugin hits a wasmi throughput ceiling or requires native OS syscalls
- [ADR-0007](0007-Use-a-private-Git-repo-via-system-git-CLI-for-de.md) Use a private Git repo via system git CLI for device sync · `docs/architecture/13-cross-device-sync.md` +3 · 重查：a pure Rust Git client natively supports ssh-agent and OS credential helpers or live sub-second sync is needed
- [ADR-0008](0008-Generate-brand-assets-from-code-with-graphite-li.md) Generate brand assets from code with graphite-light default · `assets/brand/**` +2 · 重查：rebranding or adopting a dedicated design tool pipeline or switching the default desktop accent/icon theme
- [ADR-0009](0009-Version-contract-crates-at-1-0-and-keep-ABI-0-1.md) Version contract crates at 1.0 and keep ABI 0.1 side by side · `crates/zenpie-abi/**` +5 · 重查：wasmi gains native Component Model support, the host ships 2.0 and retires LEGACY_0_1, or a contract crate must release in lockstep with the host
- [ADR-0010](0010-Add-exclusive-protocol-slot-with-ABI-1-1-for-MxN.md) Add exclusive protocol slot with ABI 1.1 for MxN translation · `docs/architecture/14-protocol-translation.md` +4 · 重查：wasmi streaming SSE translation hits a throughput or fuel ceiling in Phase 0 spike, or the host ships ABI 2.0

<!-- docstrata:end -->
