# 项目决策与经验记录（`docs/adr/`）

这里记录代码里看不出来的决策、被否决的方案、实验数据和外部限制。每个文件是一条现在仍然有效的结论。

<!-- docstrata:begin 以下由 docstrata 生成，手改会被覆盖 -->

有效 16 条，共 16 条。

- [ADR-0002](0002-Use-wasmi-for-pure-Rust-zero-C-Wasm-plugins.md) Use wasmi for pure Rust zero-C Wasm plugins · `Cargo.toml` +4 · 重查：wasmtime removes C helper compilation or wasmi adds native Component Model
- [ADR-0003](0003-Use-a-JSON-field-named-Core-Wasm-ABI-instead-of.md) Use a JSON field-named Core Wasm ABI instead of the Canonical ABI · `docs/architecture/03-plugin-abi.md` +4 · 重查：wasmi gains native Component Model support or plugin control-plane payloads routinely exceed tens of KB
- [ADR-0006](0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md) Defer Track B rust-dylib out of 1.0 ABI scope · `crates/zenpie-abi/**` +3 · 重查：a real plugin hits a wasmi throughput ceiling or requires native OS syscalls
- [ADR-0008](0008-Generate-brand-assets-from-code-with-graphite-li.md) Generate brand assets from code with graphite-light default · `assets/brand/**` +2 · 重查：rebranding or adopting a dedicated design tool pipeline or switching the default desktop accent/icon theme
- [ADR-0010](0010-Add-exclusive-protocol-slot-with-ABI-1-1-for-MxN.md) Add exclusive protocol slot with ABI 1.1 for MxN translation · `docs/architecture/12-protocol-translation.md` +4 · 重查：wasmi streaming SSE translation hits a throughput ceiling on new workloads, or the host ships ABI 2.0
- [ADR-0011](0011-Version-contract-crates-at-1-0-and-retire-ABI-0-1.md) Version contract crates at 1.0 and retire ABI 0.1 · 别名 ADR-0009 · `crates/zenpie-abi/**` +5 · 重查：wasmi gains native Component Model support, or contract crates split out into an independent repository
- [ADR-0013](0013-Use-static-registry-json-with-source-bound-SHA-2.md) Use static registry.json with source-bound SHA-256 and Stage 0 permission diff · `crates/zenpie-host/src/discovery.rs` +2 · 重查：plugin distribution needs third-party cryptographic signing PKI or a hosted central marketplace
- [ADR-0017](0017-Redact-then-restore-with-host-local-detection.md) Redact then restore with host local detection · 别名 ADR-0015 · `docs/architecture/10-middleware-and-observer.md` +2 · 重查：the host adds a random-number import, a pure Rust ONNX runtime passes CC=/bin/false, or PRODUCT.md admits GB-scale local inference
- [ADR-0020](0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md) Unify desktop and gateway into a single zenpie binary · `Cargo.toml` +9 · 重查：macOS or Windows packaging requires separate executable signatures, or desktop and gateway release cadences diverge
- [ADR-0021](0021-Use-CPUI-with-zero-C-guard.md) Use CPUI with zero-C guard · 别名 ADR-0012、ADR-0001、ADR-0004 · `crates/**` +5 · 重查：mimalloc or vc-ltl changes build requirements, cpui adds new desktop C sources, or core/host requires a C dependency
- [ADR-0022](0022-Store-all-secrets-as-0600-files-under-zenpie-dat.md) Store all secrets as 0600 files under .zenpie/data without OS keyring · 别名 ADR-0005 · `crates/zenpie-desktop/src/federation.rs` +3 · 重查：hardware-backed non-exportable credential storage or enterprise policy requires OS keyring
- [ADR-0023](0023-Pluginize-gateway-routing-and-protocol-codecs-wi.md) Pluginize gateway routing and protocol codecs with dynamic table · 别名 ADR-0019、ADR-0014、ADR-0018 · `PRODUCT.md` +22 · 重查：local stdio MCP subprocess pool requires new host RPC primitives, ABI 2.0 splits protocol control ops into dedicated WIT exports, or Windows adopts MSI/MSIX signing
- [ADR-0024](0024-Pluginize-gateway-catalog-telemetry-mcp-and-sync-planning.md) Pluginize gateway catalog, telemetry, mcp, and sync planning · `tests/deps/src/plugin_boundary.rs` +24 · 重查：ABI 2.0 moves catalog, telemetry, or sync merge into dedicated WIT exports, or models.dev / upstream provider schemas require host-side native parsing
- [ADR-0025](0025-Sync-over-the-Slot-Tools-HTTPS-plugin-instead-of.md) Sync over the Slot::Tools HTTPS plugin instead of the system git CLI · 别名 ADR-0007 · `docs/architecture/11-cross-device-sync.md` +3 · 重查：GitHub Git Data API cannot carry the needed sync semantics, or the plugin sandbox gains unrestricted outbound network access
- [ADR-0026](0026-pluginize-usage-recording-and-live-flow-phases.md) Pluginize usage recording and replace host trace ring with live InFlight phases · `docs/architecture/10-middleware-and-observer.md` +5 · 重查：ABI 2.0 introduces dedicated usage-query WIT exports, or real-time phase tracking exceeds 150ms SSE budget under high concurrency
- [ADR-0027](0027-Keep-provider-local-credential-imports-ins.md) Keep provider local credential imports inside confirmed manifest capabilities · `crates/zenpie-decl/src/auth.rs` +5 · 重查：Provider authorization moves to a new ABI, or local credential import needs write access

<!-- docstrata:end -->
