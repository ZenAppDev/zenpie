# INDEX

代码里看不出来的决策、实验数据和外部限制记在 `docs/adr/`，一条结论一个文件。修改下面“按代码位置”列出的文件之前，先打开对应的 ADR，核对它记录的条件。

<!-- docstrata:begin 以下由 docstrata 生成，手改会被覆盖 -->

## ADR（13 条）

- [ADR-0002](adr/0002-Use-wasmi-for-pure-Rust-zero-C-Wasm-plugins.md) Use wasmi for pure Rust zero-C Wasm plugins · 重查：wasmtime removes C helper compilation or wasmi adds native Component Model
- [ADR-0003](adr/0003-Use-a-JSON-field-named-Core-Wasm-ABI-instead-of.md) Use a JSON field-named Core Wasm ABI instead of the Canonical ABI · 重查：wasmi gains native Component Model support or plugin control-plane payloads routinely exceed tens of KB
- [ADR-0005](adr/0005-Keep-node-admin-keys-in-the-OS-keyring-with-a-06.md) Keep node admin keys in the OS keyring with a 0600 file fallback · 重查：keyring switches its Linux backend to libdbus, zbus or secret-service gains a C build dependency, or gpui drops zbus
- [ADR-0006](adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md) Defer Track B rust-dylib out of 1.0 ABI scope · 重查：a real plugin hits a wasmi throughput ceiling or requires native OS syscalls
- [ADR-0007](adr/0007-Use-a-private-Git-repo-via-system-git-CLI-for-de.md) Use a private Git repo via system git CLI for device sync · 重查：a pure Rust Git client natively supports ssh-agent and OS credential helpers or live sub-second sync is needed
- [ADR-0008](adr/0008-Generate-brand-assets-from-code-with-graphite-li.md) Generate brand assets from code with graphite-light default · 重查：rebranding or adopting a dedicated design tool pipeline or switching the default desktop accent/icon theme
- [ADR-0010](adr/0010-Add-exclusive-protocol-slot-with-ABI-1-1-for-MxN.md) Add exclusive protocol slot with ABI 1.1 for MxN translation · 重查：wasmi streaming SSE translation hits a throughput or fuel ceiling in Phase 0 spike, or the host ships ABI 2.0
- [ADR-0011](adr/0011-Version-contract-crates-at-1-0-and-retire-ABI-0-1.md) Version contract crates at 1.0 and retire ABI 0.1 · 重查：wasmi gains native Component Model support, ABI introduces a 1.1 minor generation, or a contract crate must release in lockstep with the host
- [ADR-0012](adr/0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md) Allow mimalloc and vc-ltl with core zero-C guard · 重查：mimalloc or vc-ltl changes build requirements, gpui-kit changes desktop C sources, or core/host requires a C dependency
- [ADR-0013](adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md) Use static registry.json with source-bound SHA-256 and Stage 0 permission diff · 重查：plugin distribution needs third-party cryptographic signing PKI or a hosted central marketplace
- [ADR-0017](adr/0017-Redact-then-restore-with-host-local-detection.md) Redact then restore with host local detection · 重查：the host adds a random-number import, a pure Rust ONNX runtime passes CC=/bin/false, or PRODUCT.md admits GB-scale local inference
- [ADR-0019](adr/0019-Remove-built-in-hubs-and-yellow-pages-fetchers-w.md) Remove built-in hubs and yellow-pages fetchers with hybrid WebSearch · 重查：local stdio MCP subprocess pool requires new host RPC primitives, protocol_codec.rs is retired once core/protocol-bridge ships by default, or Windows adopts MSI/MSIX signing
- [ADR-0020](adr/0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md) Unify desktop and gateway into a single zenpie binary · 重查：macOS or Windows packaging requires separate executable signatures, or desktop and gateway release cadences diverge

## 按代码位置

修改这些文件之前，先打开对应的 ADR。

- `.github/workflows/ci.yml`：ADR-0012、ADR-0020
- `assets/brand/**`：ADR-0008
- ``
  - `Cargo.toml`：ADR-0002、ADR-0011、ADR-0012、ADR-0020
  - `deny.toml`：ADR-0012
  - `Dockerfile`：ADR-0012、ADR-0020
  - `PRODUCT.md`：ADR-0019
- `crates/**`：ADR-0012
- `crates/zenpie-abi/**`：ADR-0002、ADR-0003、ADR-0006、ADR-0010、ADR-0011
- `crates/zenpie-agent/src/`
  - `host.rs`：ADR-0019
  - `skills_discovery.rs`：ADR-0019
  - `skills_library.rs`：ADR-0019
- `crates/zenpie-core/**`：ADR-0007
- `crates/zenpie-core/src/`
  - `config.rs`：ADR-0019
  - `router.rs`：ADR-0019
- `crates/zenpie-decl/src/schema.rs`：ADR-0019
- `crates/zenpie-desktop/Cargo.toml`：ADR-0005、ADR-0020
- `crates/zenpie-desktop/src/`
  - `federation.rs`：ADR-0005
  - `win_install.rs`：ADR-0019
- `crates/zenpie-gateway/Cargo.toml`：ADR-0020
- `crates/zenpie-gateway/src/gateway/`
  - `discovery.rs`：ADR-0013
  - `inference.rs`：ADR-0010、ADR-0019
  - `mcp_registry.rs`：ADR-0019
  - `protocol_codec.rs`：ADR-0019
- `crates/zenpie-host/**`：ADR-0002、ADR-0003、ADR-0006
- `crates/zenpie-host/src/`
  - `discovery.rs`：ADR-0013
  - `manifest.rs`：ADR-0011、ADR-0019
  - `package.rs`：ADR-0013
  - `slot.rs`：ADR-0010
- `crates/zenpie-host/src/wasm/`
  - `**`：ADR-0011
  - `services.rs`：ADR-0019
- `crates/zenpie-plugin-test/**`：ADR-0006
- `crates/zenpie-plugin/**`：ADR-0002、ADR-0003、ADR-0006
- `crates/zenpie-x/**`：ADR-0007
- `crates/zenpie-x/src/ota/mod.rs`：ADR-0020
- `crates/zenpie/src/main.rs`：ADR-0020
- `docs/architecture/`
  - `01-architecture.md`：ADR-0019
  - `03-plugin-abi.md`：ADR-0002、ADR-0006
  - `07-websearch.md`：ADR-0019
  - `09-mcp-hub.md`：ADR-0019
  - `10-skills-hub.md`：ADR-0019
  - `11-persistence-and-caching.md`：ADR-0007、ADR-0019
  - `12-middleware-and-observer.md`：ADR-0017
  - `13-cross-device-sync.md`：ADR-0007
  - `14-protocol-translation.md`：ADR-0010
- `docs/specs/`
  - `core-wasm-abi.md`：ADR-0003、ADR-0011
  - `local-detect-scope.md`：ADR-0017
- `scripts/release/`
  - `make_dmg.sh`：ADR-0008、ADR-0020
  - `package.py`：ADR-0008、ADR-0020
  - `releaselib.py`：ADR-0011
- `tests/deps/**`：ADR-0012
- `tests/deps/src/layers.rs`：ADR-0020
- `wit/`
  - `**`：ADR-0003、ADR-0010
  - `zenpie-plugin.wit`：ADR-0017

## 其他文档

- [specs/core-wasm-abi.md](specs/core-wasm-abi.md)
- [specs/decision-routing-scope.md](specs/decision-routing-scope.md)
- [specs/local-detect-scope.md](specs/local-detect-scope.md)
- [specs/passthrough-protocols-scope.md](specs/passthrough-protocols-scope.md)
- [guides/dev-environment.md](guides/dev-environment.md)
- [architecture/01-architecture.md](architecture/01-architecture.md)
- [architecture/02-layout.md](architecture/02-layout.md)
- [architecture/03-plugin-abi.md](architecture/03-plugin-abi.md)
- [architecture/04-cicd-ota.md](architecture/04-cicd-ota.md)
- [architecture/06-e2e-testing.md](architecture/06-e2e-testing.md)
- [architecture/07-websearch.md](architecture/07-websearch.md)
- [architecture/08-multi-instance-federation.md](architecture/08-multi-instance-federation.md)
- [architecture/09-mcp-hub.md](architecture/09-mcp-hub.md)
- [architecture/10-skills-hub.md](architecture/10-skills-hub.md)
- [architecture/11-persistence-and-caching.md](architecture/11-persistence-and-caching.md)
- [architecture/12-middleware-and-observer.md](architecture/12-middleware-and-observer.md)
- [architecture/13-cross-device-sync.md](architecture/13-cross-device-sync.md)
- [architecture/14-protocol-translation.md](architecture/14-protocol-translation.md)
- [knowledge/wasmi-protocol-sse-spike.md](knowledge/wasmi-protocol-sse-spike.md)
- [knowledge/wasmi-spike-results.md](knowledge/wasmi-spike-results.md)
- [knowledge/zero-c-dependency-audit.md](knowledge/zero-c-dependency-audit.md)

<!-- docstrata:end -->
