# INDEX

代码里看不出来的决策、实验数据和外部限制记在 `docs/adr/`，一条结论一个文件。修改下面“按代码位置”列出的文件之前，先打开对应的 ADR，核对它记录的条件。

<!-- docstrata:begin 以下由 docstrata 生成，手改会被覆盖 -->

## ADR（8 条）

- [ADR-0002](adr/0002-Use-wasmi-for-pure-Rust-zero-C-Wasm-plugins.md) Use wasmi for pure Rust zero-C Wasm plugins · 重查：wasmtime removes C helper compilation or wasmi adds native Component Model
- [ADR-0003](adr/0003-Use-a-JSON-field-named-Core-Wasm-ABI-instead-of.md) Use a JSON field-named Core Wasm ABI instead of the Canonical ABI · 重查：wasmi gains native Component Model support or plugin control-plane payloads routinely exceed tens of KB
- [ADR-0004](adr/0004-Gateway-stays-zero-C-while-desktop-C-sources-are.md) Gateway stays zero C while desktop C sources are audited per platform · 重查：gpui-kit upgrade changes the desktop C sources or cargo metadata gains per-target feature resolution
- [ADR-0005](adr/0005-Keep-node-admin-keys-in-the-OS-keyring-with-a-06.md) Keep node admin keys in the OS keyring with a 0600 file fallback · 重查：keyring switches its Linux backend to libdbus, zbus or secret-service gains a C build dependency, or gpui drops zbus
- [ADR-0006](adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md) Defer Track B rust-dylib out of 1.0 ABI scope · 重查：a real plugin hits a wasmi throughput ceiling or requires native OS syscalls
- [ADR-0007](adr/0007-Use-a-private-Git-repo-via-system-git-CLI-for-de.md) Use a private Git repo via system git CLI for device sync · 重查：a pure Rust Git client natively supports ssh-agent and OS credential helpers or live sub-second sync is needed
- [ADR-0008](adr/0008-Generate-brand-assets-from-code-with-graphite-li.md) Generate brand assets from code with graphite-light default · 重查：rebranding or adopting a dedicated design tool pipeline or switching the default desktop accent/icon theme
- [ADR-0009](adr/0009-Version-contract-crates-at-1-0-and-keep-ABI-0-1.md) Version contract crates at 1.0 and keep ABI 0.1 side by side · 重查：wasmi gains native Component Model support, the host ships 2.0 and retires LEGACY_0_1, or a contract crate must release in lockstep with the host

## 按代码位置

修改这些文件之前，先打开对应的 ADR。

- `assets/brand/**`：ADR-0008
- ``
  - `Cargo.toml`：ADR-0002、ADR-0009
  - `deny.toml`：ADR-0004
- `crates/**`：ADR-0004
- `crates/desktop/Cargo.toml`：ADR-0005
- `crates/desktop/src/federation.rs`：ADR-0005
- `crates/zenpie-abi/**`：ADR-0002、ADR-0003、ADR-0006、ADR-0009
- `crates/zenpie-core/**`：ADR-0007
- `crates/zenpie-host/**`：ADR-0002、ADR-0003、ADR-0006
- `crates/zenpie-host/src/manifest.rs`：ADR-0009
- `crates/zenpie-host/src/wasm/**`：ADR-0009
- `crates/zenpie-plugin-test/**`：ADR-0006
- `crates/zenpie-plugin/**`：ADR-0002、ADR-0003、ADR-0006
- `crates/zenpie-x/**`：ADR-0007
- `docs/architecture/`
  - `03-plugin-abi.md`：ADR-0002、ADR-0006
  - `11-persistence-and-caching.md`：ADR-0007
  - `13-cross-device-sync.md`：ADR-0007
- `docs/specs/core-wasm-abi.md`：ADR-0003、ADR-0009
- `scripts/release/`
  - `make_dmg.sh`：ADR-0008
  - `package.py`：ADR-0008
  - `releaselib.py`：ADR-0009
- `tests/deps/**`：ADR-0004
- `wit/**`：ADR-0003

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
- [knowledge/m0-desktop-prototype.md](knowledge/m0-desktop-prototype.md)
- [knowledge/wasmi-spike-results.md](knowledge/wasmi-spike-results.md)
- [knowledge/zero-c-dependency-audit.md](knowledge/zero-c-dependency-audit.md)

<!-- docstrata:end -->
