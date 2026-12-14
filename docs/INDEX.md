# INDEX

代码里看不出来的决策、实验数据和外部限制记在 `docs/adr/`，一条结论一个文件。修改下面“按代码位置”列出的文件之前，先打开对应的 ADR，核对它记录的条件。

<!-- docstrata:begin 以下由 docstrata 生成，手改会被覆盖 -->

## ADR（16 条）

- [ADR-0002](adr/0002-Use-wasmi-for-pure-Rust-zero-C-Wasm-plugins.md) Use wasmi for pure Rust zero-C Wasm plugins · 重查：wasmtime removes C helper compilation or wasmi adds native Component Model
- [ADR-0003](adr/0003-Use-a-JSON-field-named-Core-Wasm-ABI-instead-of.md) Use a JSON field-named Core Wasm ABI instead of the Canonical ABI · 重查：wasmi gains native Component Model support or plugin control-plane payloads routinely exceed tens of KB
- [ADR-0006](adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md) Defer Track B rust-dylib out of 1.0 ABI scope · 重查：a real plugin hits a wasmi throughput ceiling or requires native OS syscalls
- [ADR-0008](adr/0008-Generate-brand-assets-from-code-with-graphite-li.md) Generate brand assets from code with graphite-light default · 重查：rebranding or adopting a dedicated design tool pipeline or switching the default desktop accent/icon theme
- [ADR-0010](adr/0010-Add-exclusive-protocol-slot-with-ABI-1-1-for-MxN.md) Add exclusive protocol slot with ABI 1.1 for MxN translation · 重查：wasmi streaming SSE translation hits a throughput ceiling on new workloads, or the host ships ABI 2.0
- [ADR-0011](adr/0011-Version-contract-crates-at-1-0-and-retire-ABI-0-1.md) Version contract crates at 1.0 and retire ABI 0.1 · 重查：wasmi gains native Component Model support, or contract crates split out into an independent repository
- [ADR-0013](adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md) Use static registry.json with source-bound SHA-256 and Stage 0 permission diff · 重查：plugin distribution needs third-party cryptographic signing PKI or a hosted central marketplace
- [ADR-0017](adr/0017-Redact-then-restore-with-host-local-detection.md) Redact then restore with host local detection · 重查：the host adds a random-number import, a pure Rust ONNX runtime passes CC=/bin/false, or PRODUCT.md admits GB-scale local inference
- [ADR-0020](adr/0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md) Unify desktop and gateway into a single zenpie binary · 重查：macOS or Windows packaging requires separate executable signatures, or desktop and gateway release cadences diverge
- [ADR-0021](adr/0021-Use-CPUI-with-zero-C-guard.md) Use CPUI with zero-C guard · 重查：mimalloc or vc-ltl changes build requirements, cpui adds new desktop C sources, or core/host requires a C dependency
- [ADR-0022](adr/0022-Store-all-secrets-as-0600-files-under-zenpie-dat.md) Store all secrets as 0600 files under .zenpie/data without OS keyring · 重查：hardware-backed non-exportable credential storage or enterprise policy requires OS keyring
- [ADR-0023](adr/0023-Pluginize-gateway-routing-and-protocol-codecs-wi.md) Pluginize gateway routing and protocol codecs with dynamic table · 重查：local stdio MCP subprocess pool requires new host RPC primitives, ABI 2.0 splits protocol control ops into dedicated WIT exports, or Windows adopts MSI/MSIX signing
- [ADR-0024](adr/0024-Pluginize-gateway-catalog-telemetry-mcp-and-sync-planning.md) Pluginize gateway catalog, telemetry, mcp, and sync planning · 重查：ABI 2.0 moves catalog, telemetry, or sync merge into dedicated WIT exports, or models.dev / upstream provider schemas require host-side native parsing
- [ADR-0025](adr/0025-Sync-over-the-Slot-Tools-HTTPS-plugin-instead-of.md) Sync over the Slot::Tools HTTPS plugin instead of the system git CLI · 重查：GitHub Git Data API cannot carry the needed sync semantics, or the plugin sandbox gains unrestricted outbound network access
- [ADR-0026](adr/0026-pluginize-usage-recording-and-live-flow-phases.md) Pluginize usage recording and replace host trace ring with live InFlight phases · 重查：ABI 2.0 introduces dedicated usage-query WIT exports, or real-time phase tracking exceeds 150ms SSE budget under high concurrency
- [ADR-0027](adr/0027-Keep-provider-local-credential-imports-ins.md) Keep provider local credential imports inside confirmed manifest capabilities · 重查：Provider authorization moves to a new ABI, or local credential import needs write access

## 按代码位置

修改这些文件之前，先打开对应的 ADR。

- `.github/workflows/ci.yml`：ADR-0020、ADR-0021
- `assets/brand/**`：ADR-0008
- ``
  - `Cargo.toml`：ADR-0002、ADR-0011、ADR-0020、ADR-0021
  - `deny.toml`：ADR-0021
  - `Dockerfile`：ADR-0020、ADR-0021
  - `PRODUCT.md`：ADR-0023
- `crates/**`：ADR-0021
- `crates/zenpie-abi/**`：ADR-0002、ADR-0003、ADR-0006、ADR-0010、ADR-0011
- `crates/zenpie-agent/src/`
  - `host.rs`：ADR-0023、ADR-0024
  - `skills_discovery.rs`：ADR-0023
  - `skills_external.rs`：ADR-0024
  - `skills_library.rs`：ADR-0023
- `crates/zenpie-api/src/usage.rs`：ADR-0026
- `crates/zenpie-core/src/`
  - `config.rs`：ADR-0023
  - `router.rs`：ADR-0023
- `crates/zenpie-decl/src/`
  - `auth.rs`：ADR-0027
  - `schema.rs`：ADR-0023
- `crates/zenpie-desktop/Cargo.toml`：ADR-0020
- `crates/zenpie-desktop/src/agent_sync/keys.rs`：ADR-0022
- `crates/zenpie-desktop/src/`
  - `federation.rs`：ADR-0022
  - `local_import.rs`：ADR-0027
  - `win_install.rs`：ADR-0023
- `crates/zenpie-desktop/src/ui/models/login_sheet.rs`：ADR-0027
- `crates/zenpie-gateway/Cargo.toml`：ADR-0020
- `crates/zenpie-gateway/src/gateway/admin/`
  - `keys.rs`：ADR-0027
  - `providers.rs`：ADR-0024
- `crates/zenpie-gateway/src/gateway/`
  - `discovery.rs`：ADR-0013
  - `inference.rs`：ADR-0010、ADR-0023
  - `mcp_registry.rs`：ADR-0023
  - `mcp_servers.rs`：ADR-0024
  - `protocol.rs`：ADR-0023
  - `provider_models.rs`：ADR-0024
  - `remote_agent.rs`：ADR-0024
  - `routing.rs`：ADR-0024
  - `state.rs`：ADR-0024
  - `sync.rs`：ADR-0022
  - `trace.rs`：ADR-0026
- `crates/zenpie-gateway/src/gateway/discovery/stage.rs`：ADR-0023
- `crates/zenpie-gateway/src/gateway/inference/`
  - `mcp.rs`：ADR-0024
  - `reasoning.rs`：ADR-0023
  - `telemetry.rs`：ADR-0024
  - `web_search.rs`：ADR-0023
- `crates/zenpie-gateway/src/gateway/inference/telemetry/stream.rs`：ADR-0026
- `crates/zenpie-gateway/src/gateway/pipeline/usage_plugin.rs`：ADR-0026
- `crates/zenpie-gateway/src/gateway/protocol/`
  - `table.rs`：ADR-0023
  - `telemetry_spec.rs`：ADR-0024、ADR-0026
- `crates/zenpie-gateway/src/gateway/provider_models/catalog_plugin.rs`：ADR-0024
- `crates/zenpie-gateway/src/gateway/sync/`
  - `**`：ADR-0025
  - `local.rs`：ADR-0024
  - `plugin_transport.rs`：ADR-0024
- `crates/zenpie-host/**`：ADR-0002、ADR-0003、ADR-0006
- `crates/zenpie-host/src/`
  - `discovery.rs`：ADR-0013
  - `gate.rs`：ADR-0027
  - `manifest.rs`：ADR-0011、ADR-0023、ADR-0027
  - `package.rs`：ADR-0013
  - `slot.rs`：ADR-0010、ADR-0024
- `crates/zenpie-host/src/wasm/`
  - `**`：ADR-0011
  - `services.rs`：ADR-0023
- `crates/zenpie-plugin/**`：ADR-0002、ADR-0003、ADR-0006
- `crates/zenpie-x/src/ota/**`：ADR-0020
- `crates/zenpie-x/src/sync/`
  - `**`：ADR-0025
  - `plan.rs`：ADR-0024
- `crates/zenpie/src/main.rs`：ADR-0020
- `docs/architecture/`
  - `01-architecture.md`：ADR-0023、ADR-0024
  - `03-plugin-abi.md`：ADR-0002、ADR-0003、ADR-0006、ADR-0011、ADR-0017、ADR-0023
  - `07-mcp-hub.md`：ADR-0023、ADR-0024
  - `08-skills-hub.md`：ADR-0023、ADR-0024
  - `09-persistence-and-caching.md`：ADR-0023、ADR-0024、ADR-0025
  - `10-middleware-and-observer.md`：ADR-0017、ADR-0024、ADR-0026
  - `11-cross-device-sync.md`：ADR-0022、ADR-0024、ADR-0025
  - `12-protocol-translation.md`：ADR-0010、ADR-0023、ADR-0024
- `scripts/release/`
  - `make_dmg.sh`：ADR-0008、ADR-0020
  - `package.py`：ADR-0008、ADR-0020
  - `releaselib.py`：ADR-0011
- `tests/deps/**`：ADR-0021
- `tests/deps/src/`
  - `layers.rs`：ADR-0020
  - `plugin_boundary.rs`：ADR-0024
- `tests/deps/tests/workspace.rs`：ADR-0024
- `wit/`
  - `**`：ADR-0003、ADR-0010
  - `zenpie-plugin.wit`：ADR-0017

## 其他文档

- [guides/dev-environment.md](guides/dev-environment.md)
- [architecture/01-architecture.md](architecture/01-architecture.md)
- [architecture/02-layout.md](architecture/02-layout.md)
- [architecture/03-plugin-abi.md](architecture/03-plugin-abi.md)
- [architecture/04-cicd-ota.md](architecture/04-cicd-ota.md)
- [architecture/05-e2e-testing.md](architecture/05-e2e-testing.md)
- [architecture/06-multi-instance-federation.md](architecture/06-multi-instance-federation.md)
- [architecture/07-mcp-hub.md](architecture/07-mcp-hub.md)
- [architecture/08-skills-hub.md](architecture/08-skills-hub.md)
- [architecture/09-persistence-and-caching.md](architecture/09-persistence-and-caching.md)
- [architecture/10-middleware-and-observer.md](architecture/10-middleware-and-observer.md)
- [architecture/11-cross-device-sync.md](architecture/11-cross-device-sync.md)
- [architecture/12-protocol-translation.md](architecture/12-protocol-translation.md)

<!-- docstrata:end -->
