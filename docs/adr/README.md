# 项目决策与经验记录（`docs/adr/`）

这里记录代码里看不出来的决策、被否决的方案、实验数据和外部限制。每个文件是一条现在仍然有效的结论。

<!-- docstrata:begin 以下由 docstrata 生成，手改会被覆盖 -->

有效 15 条，共 15 条。

- [ADR-0002](0002-Use-wasmi-for-pure-Rust-zero-C-Wasm-plugins.md) Use wasmi for pure Rust zero-C Wasm plugins · `Cargo.toml` +4 · 重查：wasmtime removes C helper compilation or wasmi adds native Component Model
- [ADR-0003](0003-Use-a-JSON-field-named-Core-Wasm-ABI-instead-of.md) Use a JSON field-named Core Wasm ABI instead of the Canonical ABI · `docs/specs/core-wasm-abi.md` +4 · 重查：wasmi gains native Component Model support or plugin control-plane payloads routinely exceed tens of KB
- [ADR-0005](0005-Keep-node-admin-keys-in-the-OS-keyring-with-a-06.md) Keep node admin keys in the OS keyring with a 0600 file fallback · `crates/zenpie-desktop/src/federation.rs` +1 · 重查：keyring switches its Linux backend to libdbus, zbus or secret-service gains a C build dependency, or gpui drops zbus
- [ADR-0006](0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md) Defer Track B rust-dylib out of 1.0 ABI scope · `crates/zenpie-abi/**` +3 · 重查：a real plugin hits a wasmi throughput ceiling or requires native OS syscalls
- [ADR-0007](0007-Use-a-private-Git-repo-via-system-git-CLI-for-de.md) Use a private Git repo via system git CLI for device sync · `docs/architecture/13-cross-device-sync.md` +3 · 重查：a pure Rust Git client natively supports ssh-agent and OS credential helpers or live sub-second sync is needed
- [ADR-0008](0008-Generate-brand-assets-from-code-with-graphite-li.md) Generate brand assets from code with graphite-light default · `assets/brand/**` +2 · 重查：rebranding or adopting a dedicated design tool pipeline or switching the default desktop accent/icon theme
- [ADR-0010](0010-Add-exclusive-protocol-slot-with-ABI-1-1-for-MxN.md) Add exclusive protocol slot with ABI 1.1 for MxN translation · `docs/architecture/14-protocol-translation.md` +4 · 重查：wasmi streaming SSE translation hits a throughput or fuel ceiling in Phase 0 spike, or the host ships ABI 2.0
- [ADR-0011](0011-Version-contract-crates-at-1-0-and-retire-ABI-0-1.md) Version contract crates at 1.0 and retire ABI 0.1 · 别名 ADR-0009 · `crates/zenpie-abi/**` +5 · 重查：wasmi gains native Component Model support, or contract crates split out into an independent repository
- [ADR-0012](0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md) Allow mimalloc and vc-ltl with core zero-C guard · 别名 ADR-0001、ADR-0004 · `crates/**` +5 · 重查：mimalloc or vc-ltl changes build requirements, gpui-kit changes desktop C sources, or core/host requires a C dependency
- [ADR-0013](0013-Use-static-registry-json-with-source-bound-SHA-2.md) Use static registry.json with source-bound SHA-256 and Stage 0 permission diff · `crates/zenpie-host/src/discovery.rs` +2 · 重查：plugin distribution needs third-party cryptographic signing PKI or a hosted central marketplace
- [ADR-0014](0014-Ship-built-in-core-hubs-with-zenpie-decl-1-1-and.md) Ship built-in core hubs with zenpie-decl 1.1 and Windows self-install · `PRODUCT.md` +10 · 重查：local stdio MCP subprocess pool requires new host RPC primitives, protocol_codec.rs is retired once protocol-bridge ships by default, or Windows adopts MSI/MSIX signing
- [ADR-0015](0015-Redact-then-restore-values-in-middleware-redact.md) Redact then restore values in middleware-redact · `docs/architecture/12-middleware-and-observer.md` +1 · 重查：the host adds a random-number import or a middleware-private context field, or mem.* storage from #42 is merged
- [ADR-0016](0016-Keep-desktop-single-workbench-with-tray-close-an.md) Keep desktop single-workbench with tray close and full quit · `DESIGN.md` +1 · 重查：desktop needs multi-server fleet ops without local agents, or OS daemon lifecycle rules change
- [ADR-0017](0017-Keep-desktop-on-gpui-kit-GPU-rendering-instead-o.md) Keep desktop on gpui-kit GPU rendering instead of migrating to CPUI · `crates/zenpie-desktop/Cargo.toml` +1 · 重查：ZenPie targets VMs, remote desktops or GPU-less machines as a primary scene, or CPUI ships spring motion, reduced-motion API and image painting at a stable release
- [ADR-0018](0018-Unify-desktop-and-gateway-into-single-zenpie-bin.md) Unify desktop and gateway into single zenpie binary · `Cargo.toml` +6 · 重查：macOS or Windows packaging requires separate executable signatures, or desktop and gateway release cadences diverge

<!-- docstrata:end -->
