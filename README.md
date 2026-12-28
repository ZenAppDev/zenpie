<div align="center">
  <h1>
    <img alt="ZenPie" src="assets/banner/zenpie-banner-dotmatrix.png" width="1440">
  </h1>
  <p><strong>Desktop workspace and local gateway for AI coding tools</strong></p>
  <p>Centralizes model providers, encrypted API keys, MCP servers, skills, and global rules, with format-preserving config sync for AI coding tools.</p>
  <p>
    <a href="https://zenappdev.com/"><img alt="Official Website" src="https://img.shields.io/badge/Website-zenappdev.com-1C1C21?style=for-the-badge"></a>
    <a href="https://github.com/ZenAppDev/zenpie/releases"><img alt="Download ZenPie" src="https://img.shields.io/badge/Download%20ZenPie-2563EB?style=for-the-badge"></a>
    <br><sub>Windows · macOS · Linux</sub>
  </p>
  <p>
    <a href="https://zenappdev.com/">Website</a> ·
    <a href="#downloads">Downloads</a> ·
    <a href="#remote-server">Remote server</a> ·
    <a href="#capabilities">Capabilities</a> ·
    <a href="#architecture">Architecture</a> ·
    <a href="https://github.com/ZenAppDev/zenpie-plugins">Plugins</a> ·
    <a href="README-ZH.md">简体中文</a>
  </p>
</div>

## Downloads

[Website](https://zenappdev.com/) · [GitHub Releases](https://github.com/ZenAppDev/zenpie/releases)

| Platform | Artifacts | Format |
| --- | --- | --- |
| **macOS** (Apple Silicon) | `zenpie-desktop-v<ver>-aarch64-apple-darwin.dmg`<br>`zenpie-gui-v<ver>-aarch64-apple-darwin.dmg`<br>`zenpie-gui-v<ver>-aarch64-apple-darwin.tar.gz`<br>`zenpie-gateway-v<ver>-aarch64-apple-darwin.tar.gz` | Signed & notarized one-shot `ZenPie.app` bundle (`zenpie-gui` + `ZenPieTray.app` + `zenpie` gateway seed), standalone GUI DMG/archive, and standalone `zenpie` gateway binary. |
| **Windows** (x64, ARM64) | `zenpie-desktop-v<ver>-*-pc-windows-msvc-setup.exe`<br>`zenpie-gui-v<ver>-*-pc-windows-msvc.zip`<br>`zenpie-gateway-v<ver>-*-pc-windows-msvc.zip` | Per-user NSIS installer (`%USERPROFILE%\.zenpie\bin`, `zenpie-gui.exe` + optional `zenpie.exe`, shortcuts, optional user `PATH`, `Uninstall.exe`), standalone GUI ZIP, and standalone `zenpie.exe` gateway ZIP. |
| **Linux** (x64, ARM64) | `zenpie-gateway-v<ver>-*-unknown-linux-musl.tar.gz`<br>`zenpie-gui-v<ver>-*-unknown-linux-gnu.tar.gz`<br>`ghcr.io/zenappdev/zenpie:latest`<br>`ghcr.io/zenappdev/zenpie:v<ver>` | Static musl headless `zenpie` gateway binary, glibc `zenpie-gui` desktop binary, and multi-arch Docker gateway image (`linux/amd64`, `linux/arm64`). |

## Remote server

```bash
docker run -d --name zenpie \
  -p 3625:3625 -p 3626:3626 \
  -v zenpie-data:/data \
  ghcr.io/zenappdev/zenpie:latest
```

- First boot without `ZENPIE_MASTER_KEY` generates `/data/master.key`, issues an admin key and an API key, and prints a one-time `zenpie://connect?url=...&token=...` pairing URI.
- `zenpie-gui` switches between local and paired remote `zenpie` gateway instances over `/api/v1/ws`.
- Key management & autostart CLI:

```bash
zenpie key pair --url https://ai.example.com:3626
zenpie key list
zenpie key add --api --label laptop
zenpie key rotate <key-id>
zenpie autostart enable
zenpie autostart status
zenpie autostart disable
```

## Capabilities

- **Unified inference endpoints & KeyPool**: Serves OpenAI Chat (`/v1/chat/completions`), OpenAI Responses (`/v1/responses`), Anthropic Messages (`/v1/messages`), Gemini (`/v1beta/models/...`), and same-protocol passthrough (`/v1/embeddings`, `/v1/rerank`, `/v1/images/generations`, `/v1/videos`). Supports multi-key rotation, rate-limit cooldown, `enc:v1:` encryption, browser OAuth 2.1 PKCE, local credential import, and `auto/<model>` cross-provider model grouping.
- **AI tool takeover**: Adapter plugins write native tool configs with format preservation, diff previews, pre-write backups, rollback history, and full baseline restore on unbind. Untoggled tools are not modified.
- **MCPs, skills & global rules**: Per-tool assignment matrix for HTTP/SSE/stdio MCP servers (with OAuth 2.1 discovery/PKCE), reflected tool plugins, commit-pinned remote skills, local skills, and `AGENTS.md` global rules. Supports always-on (`static`) and on-demand (`dynamic`) progressive loading (`zenpie_find_tools` / `zenpie_call_tool` and `zenpie-skills`) plus safe automatic skill updates.
- **Observability, proxy & independent OTA**: Live request phases, usage/cost/quota analytics, trace inspection with context breakdown, named multi-proxy scope routing, and SHA-256 verified idle auto-updates with startup health check and rollback independently for `zenpie` (gateway) and `zenpie-gui` (`ZENPIE_NO_UPDATE=1` disables updates).
- **Encrypted Git sync**: Full-workspace three-way merge sync via private GitHub repositories (`tools-git-sync` Wasm plugin, direct HTTPS without local `git`). Optional secret sync encrypts provider and remote keys with an isolated 256-bit `SyncKey` (`AES-256-GCM` + `HKDF-SHA256`, `enc:sync:v1:`); machine-local keys, network proxy config, plugin binaries, caches, logs, and native tool configs stay local.

## Architecture

Workspace layout: `crates/shared/` (`zenpie-abi`, `zenpie-decl`, `zenpie-plugin`, `zenpie-api`, `zenpie-x`, `zenpie-client`), `crates/gateway/` (`zenpie-core`, `zenpie-host`, `zenpie-agent`, `zenpie-gateway`), and `crates/gui/zenpie-gui`.

| Component | Package | Responsibilities |
| --- | --- | --- |
| `zenpie` | `zenpie-gateway` | Headless gateway daemon and CLI: inference (`:3625`), `/mcp`, key-authenticated WebSocket admin (`/api/v1/ws` on `:3626`), Wasm plugin host (`zenpie-host`), local `skills`/`agent` runtime (`zenpie-agent`), KeyPool, and independent gateway OTA. Zero GUI/tray dependencies. |
| `zenpie-gui` | `zenpie-gui` | Standalone `cpui` desktop window and resident system tray (`--tray`; embedded `ZenPieTray.app` on macOS). Connects to local or remote `zenpie` gateway over `/api/v1/ws`, renders declarative plugin UIs (`zenpie-decl`), manages local gateway discovery/seeding, and runs independent GUI OTA. Zero gateway runtime dependencies. |
| `zenpie-client` | `zenpie-client` | Typed external client SDK (`AdminClient`, event stream, `zenpie://connect?...` pairing URI) for connecting custom or third-party GUIs to `zenpie` gateway. |

## Plugins

- Runnable plugins compile to Core Wasm (`.wasm`) under `wasmi` with SHA-256 verification and explicit permission approval.
- Plugin settings, status views, and actions are declared via [`crates/shared/zenpie-decl/src/lib.rs`](crates/shared/zenpie-decl/src/lib.rs).
- Official catalog: [ZenAppDev/zenpie-plugins](https://github.com/ZenAppDev/zenpie-plugins) · [Changelog](CHANGELOG.md)

## Development

- Toolchain: Rust `stable`
- Checks: `cargo fmt --all --check`, `cargo check --workspace`, `cargo clippy --workspace --all-targets`, `cargo check --target aarch64-apple-darwin -p zenpie-x -p zenpie-client -p zenpie-gui`
- Gateway: `cargo run --locked -p zenpie-gateway --bin zenpie -- --home target/dev-gateway serve`
- GUI: `cargo run --locked -p zenpie-gui --bin zenpie-gui`

## License

[MIT](LICENSE)
