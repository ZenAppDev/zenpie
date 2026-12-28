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
| **macOS** (Apple Silicon) | `zenpie-v<ver>-aarch64-apple-darwin.dmg`<br>`zenpie-v<ver>-aarch64-apple-darwin.tar.gz` | Signed & notarized `ZenPie.app` (with embedded `ZenPieTray.app`) and CLI binary. |
| **Windows** (x64, ARM64) | `zenpie-v<ver>-*-pc-windows-msvc-setup.exe`<br>`zenpie-v<ver>-*-pc-windows-msvc.zip` | Per-user NSIS installer (`%LOCALAPPDATA%\Programs\ZenPie`, Start Menu / Desktop shortcuts, optional user `PATH`, standard `Uninstall.exe`) and portable ZIP. |
| **Linux** (x64, ARM64) | `zenpie-v<ver>-*-unknown-linux-musl.tar.gz`<br>`ghcr.io/zenappdev/zenpie:latest`<br>`ghcr.io/zenappdev/zenpie:v<ver>` | Static musl headless binary (`zenpie serve --headless`, CLI) and multi-arch Docker image (`linux/amd64`, `linux/arm64`). |

## Remote server

```bash
docker run -d --name zenpie \
  -p 3625:3625 -p 3626:3626 \
  -v zenpie-data:/data \
  ghcr.io/zenappdev/zenpie:latest
```

- First boot without `ZENPIE_MASTER_KEY` generates `/data/master.key`, issues an admin key and an API key, and prints a one-time `zenpie://connect?url=...&key=...` pairing URI.
- Desktop workspaces switch between **Local** and paired **Remote Server** instances over `/api/v1/ws`.
- Key management CLI:

```bash
zenpie key pair --url https://ai.example.com:3626
zenpie key list
zenpie key add --api --label laptop
zenpie key rotate <key-id>
```

## Capabilities

- **Unified inference endpoints & KeyPool**: Serves OpenAI Chat (`/v1/chat/completions`), OpenAI Responses (`/v1/responses`), Anthropic Messages (`/v1/messages`), Gemini (`/v1beta/models/...`), and same-protocol passthrough (`/v1/embeddings`, `/v1/rerank`, `/v1/images/generations`, `/v1/videos`). Supports multi-key rotation, rate-limit cooldown, `enc:v1:` encryption, browser OAuth 2.1 PKCE, local credential import, and `auto/<model>` cross-provider model grouping.
- **AI tool takeover**: Adapter plugins write native tool configs with format preservation, diff previews, pre-write backups, rollback history, and full baseline restore on unbind. Untoggled tools are not modified.
- **MCPs, skills & global rules**: Per-tool assignment matrix for HTTP/SSE/stdio MCP servers (with OAuth 2.1 discovery/PKCE), reflected tool plugins, commit-pinned remote skills, local skills, and `AGENTS.md` global rules. Supports always-on (`static`) and on-demand (`dynamic`) progressive loading (`zenpie_find_tools` / `zenpie_call_tool` and `zenpie-skills`) plus safe automatic skill updates.
- **Observability, proxy & OTA**: Live request phases, usage/cost/quota analytics, trace inspection with context breakdown, named multi-proxy scope routing, and SHA-256 verified idle auto-updates with startup health check and rollback (`ZENPIE_NO_UPDATE=1` disables updates).
- **Encrypted Git sync**: Full-workspace three-way merge sync via private GitHub repositories (`tools-git-sync` Wasm plugin, direct HTTPS without local `git`). Optional secret sync encrypts provider and remote keys with an isolated 256-bit `SyncKey` (`AES-256-GCM` + `HKDF-SHA256`, `enc:sync:v1:`); machine-local keys, network proxy config, plugin binaries, caches, logs, and native tool configs stay local.

## Architecture

| Mode | Crate | Responsibilities |
| --- | --- | --- |
| `zenpie serve` | `zenpie-gateway` | Inference (`:3625`), `/mcp`, key-authenticated management WebSocket (`/api/v1/ws` on `:3626`), Wasm plugin host (`zenpie-host`), local `skills`/`agent` runtime (`zenpie-agent`), OTA manager, and KeyPool. `--headless` disables local desktop-only endpoints. |
| `zenpie --tray` | `zenpie-desktop` | Resident system tray icon and on-demand popover/quick menu, supervises local `zenpie serve`, manages login autostart (`--tray`), and launches/focuses `zenpie --gui`. macOS runs inside `ZenPieTray.app` (`LSUIElement`, no Dock icon). |
| `zenpie --gui` | `zenpie-desktop` | `cpui` main window connected to local or remote `zenpie serve` over WebSocket, rendering declarative plugin UIs (`zenpie-decl`). Closing the window saves state and exits the GUI process while tray and gateway stay running. |

## Plugins

- Runnable plugins compile to Core Wasm (`.wasm`) under `wasmi` with SHA-256 verification and explicit permission approval.
- Plugin settings, status views, and actions are declared via [`crates/zenpie-decl/src/lib.rs`](crates/zenpie-decl/src/lib.rs).
- Official catalog: [ZenAppDev/zenpie-plugins](https://github.com/ZenAppDev/zenpie-plugins) · [Changelog](CHANGELOG.md)

## Development

- Toolchain: Rust `stable`
- Checks: `cargo fmt --all --check`, `cargo check --workspace`, `cargo check --target aarch64-apple-darwin -p zenpie-x -p desktop-model -p zenpie-desktop`
- Desktop: `cargo run --locked -p zenpie -- --gui`
- Headless gateway: `cargo run --locked -p zenpie --no-default-features -- --home target/dev-gateway serve`

## License

[MIT](LICENSE)
