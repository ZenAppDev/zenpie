<div align="center">
  <h1>
    <img alt="ZenPie" src="assets/banner/zenpie-banner-dotmatrix.png" width="1440">
  </h1>
  <p><strong>A lightweight desktop workspace for all your AI tools</strong></p>
  <p>ZenPie keeps your model providers, API keys, MCP servers, skills, and global rules in one place, and safely writes the config files your AI coding tools read.</p>
  <p>
    <a href="https://zenappdev.com/"><img alt="Official Website" src="https://img.shields.io/badge/Website-zenappdev.com-1C1C21?style=for-the-badge"></a>
    <a href="https://github.com/ZenAppDev/zenpie/releases"><img alt="Download ZenPie" src="https://img.shields.io/badge/Download%20ZenPie-2563EB?style=for-the-badge"></a>
    <br><sub>Windows · macOS · Linux</sub>
  </p>
  <p>
    <a href="https://zenappdev.com/">Website</a> ·
    <a href="#get-started">Get started</a> ·
    <a href="#remote-docker-server">Remote server</a> ·
    <a href="#architecture">Architecture</a> ·
    <a href="https://github.com/ZenAppDev/zenpie-plugins">Plugin catalog</a> ·
    <a href="README-ZH.md">Chinese (Simplified)</a>
  </p>
</div>

## Get started

### Install ZenPie

**macOS**, **Windows**, and **Linux** ship as a split dual-binary architecture: `zenpie` (`zenpie-gateway`) runs the pure-Rust headless gateway, plugins, and CLI (`zenpie serve`), while `zenpie-gui` runs the desktop host in two independent process modes — `zenpie-gui --tray` for the resident native menu bar / system tray (macOS: menu bar only, no Dock icon) and `zenpie-gui` for the on-demand main window (closing the window flushes pending actions and exits the GUI process, reclaiming WebView memory while the tray and gateway stay running).

Desktop installers bundle both `zenpie-gui` and `zenpie` out of the box; standalone headless gateway archives (`zenpie-gateway`, including static Linux musl binaries with zero X11/Wayland/glibc dependencies) and the official multi-arch Docker image `ghcr.io/zenappdev/zenpie` (`linux/amd64`, `linux/arm64`) are also published for server deployments.

[Official website](https://zenappdev.com/) · [GitHub Releases](https://github.com/ZenAppDev/zenpie/releases)

| Platform | Desktop (All-in-One) | Gateway (Headless & CLI) | How to launch |
| --- | --- | --- | --- |
| **macOS** (Apple Silicon) | `zenpie-desktop-v<ver>-aarch64-apple-darwin.dmg` | `zenpie-gateway-v<ver>-aarch64-apple-darwin.zip` | Drag `ZenPie.app` into Applications and open it (bundles both `zenpie-gui` and `zenpie`). From a terminal, run `zenpie-gui`, `zenpie-gui --tray`, or `zenpie serve`. |
| **Windows** (x64 or ARM64) | `zenpie-desktop-v<ver>-*-pc-windows-msvc-setup.exe` | `zenpie-gateway-v<ver>-*-pc-windows-msvc.zip` | Run the NSIS installer (installs `zenpie-gui.exe` + `zenpie.exe` and creates shortcuts), or extract the gateway ZIP and run `.\zenpie.exe serve`. |
| **Linux** (x64 or ARM64) | `zenpie-desktop-v<ver>-*-unknown-linux-gnu.deb`<br>`zenpie-desktop-v<ver>-*-unknown-linux-gnu.rpm` | `zenpie-gateway-v<ver>-*-unknown-linux-musl.zip`<br>`ghcr.io/zenappdev/zenpie:latest` | Install the `.deb` / `.rpm` desktop package and launch `zenpie-gui`, or extract the static musl gateway ZIP and run `./zenpie serve --headless` (or run Docker). Pair remote servers with any desktop app using `zenpie://connect?...`. |

### Connect your first AI coding tool

1. **Add a model provider.** Open **Vendors** (`供应商`), install a provider plugin from the official index (reviewing its requested permissions first) or add a custom relay endpoint, and save your API key.
2. **Turn on takeover.** Open **Agents** (`Agent`), pick the model for any detected AI coding tool, and flip its takeover switch on. Before writing on first takeover, ZenPie previews the exact config diff, backs up your original files while preserving comments and formatting, and restores them losslessly when you switch takeover off. Tools whose switch stays off are never modified.

## Remote Docker server

Run ZenPie on a home NAS, a LAN GPU workstation, or a cloud Linux server:

```bash
docker run -d --name zenpie \
  -p 3625:3625 -p 3626:3626 \
  -v zenpie-data:/data \
  ghcr.io/zenappdev/zenpie:latest
```

- **One-time pairing URI.** On first start, if `ZENPIE_MASTER_KEY` is not set, `zenpie serve` creates `/data/master.key`, issues a **Management Key** and an **AI Access Key**, and prints a single connection box in `docker logs zenpie` containing a `zenpie://connect?url=...&key=...` URI.
- **Manage the server from your desktop.** Open **Settings → Remote Workspaces** (`设置`), paste the `zenpie://connect?...` pairing URI, and switch between **Local** and remote workspaces to manage providers, keys, routes, plugins, MCPs, and logs while routing local AI calls through the server.
- **Manage and rotate keys from the CLI.** Run inside the container or against any local gateway:

```bash
zenpie key pair --url https://ai.example.com:3626
zenpie key list
zenpie key add --api --label laptop
zenpie key rotate <key-id>
```

## What you can do

### Share model providers, rotate keys, and serve unified endpoints

- **Grouped providers, multi-key pools, OAuth, and local credential import.** Providers are grouped by brand with per-provider enable/disable switches and preferred upstream protocol selection. Add multiple API keys for round-robin or priority rotation with automatic rate-limit cooldown, sign in via browser OAuth 2.1 PKCE with local loopback callback, or import existing local client credentials after explicit path confirmation. The `tools-model-catalog` plugin enriches model metadata on demand, and subscription or balance quotas appear in **Usage & Quota** and the system tray.
- **One set of endpoints for every tool.** The host serves OpenAI Chat (`/v1/chat/completions`), OpenAI Responses (`/v1/responses`), Anthropic Messages (`/v1/messages`), Gemini (`/v1beta/models/...`), and same-protocol passthrough baselines (`/v1/embeddings`, `/v1/rerank`, `/v1/images/generations`, `/v1/videos`), while protocol and provider plugins can register additional endpoints. When the inbound format matches upstream, the host forwards request and response bytes unchanged. Smart routing, fallback chains (**Vendors → Fallback Routing**), and cross-protocol translation are handled by `router` and `protocol` plugins, and direct `{provider}/{model}` calls still work without them.

### Control MCPs, skills, and global rules per AI tool

- **One assignment matrix across all tools.** With the `mcp` and `skills` core plugins installed, manage every remote HTTP or local stdio MCP server, reflected `tools` plugin, and `SKILL.md` skill in a full-width matrix. Each column is an installed AI tool; click a cell to toggle a single item, or click a column header to toggle the entire tool. MCP server tool lists stay neatly collapsed behind a disclosure toggle until needed, and hubs deduplicate servers by canonical slugs.
- **OAuth 2.1 for MCP and progressive loading.** Remote MCP servers support OAuth 2.1 discovery (RFC 9728 / RFC 8414), dynamic client registration (RFC 7591), browser PKCE login, and encrypted token auto-refresh stored in the host KeyPool. Set any item to always-on or load-on-demand so AI tools receive compact tool summaries and fetch full definitions only when needed (`zenpie_find_tools` / `zenpie_call_tool` and `zenpie-skills`).
- **Curated directories, paste import, and global rules.** Browse plugin-declared MCP and skill catalogs or multi-skill Git repositories on the same page, or paste `mcpServers` JSON, an MCP URL, or an `owner/repo` link. Pasted secrets are masked, remote skills are commit-pinned and reviewed before install, and global `AGENTS.md` instructions are edited in **Global Rules** and synced automatically to every AI tool you have taken over.

### Quiet workbench, live observability, multi-proxy routing, and encrypted sync

- **C2 hybrid desktop ("The Quiet Workbench"), live telemetry, and native menu bar.** Built on a calm neutral OKLCH Light/Dark workspace (Tauri 2 + React 19 + Tailwind CSS 4) anchored by 12-column pixel Agent companions and 4×4 Bayer ordered-dither transitions at 0% idle CPU. Daily glance-and-switch use stays in the zero-WebView native macOS AppKit menu bar popover (`~25 MiB` idle, live routing phases with input/cache telemetry, unified multi-window provider quotas, and a 1-click `Today / 7d / 30d` footer). Inside the 6-page management window (**Agents**, **Vendors**, **Tools**, **Live**, **Usage**, **Settings**), **Live** tracks in-flight request phases (`Routing`, `Thinking`, `ToolCalling`, `Answering`), TPS, TTFT, cache rate, context fill, and inline routing-hop waterfalls; **Usage** renders a 4-cell KPI strip, fixed-slot `24h / 7d / 30d` trends, and Agent/Model/Provider breakdowns. **Settings** manages plugins, multi-proxy routing profiles, encrypted Git sync, and idle auto-updates (disabled in Docker images via `ZENPIE_NO_UPDATE=1`).
- **Full-workspace sync through your own private GitHub repository.** Sync your complete ZenPie configuration across macOS and Windows: routes, aliases, model and context policies, web search modes, providers, KeyPool layouts, model visibility, MCP servers, middleware/observer pipelines, protocol settings, desired plugin lists, profiles, `AGENTS.md` rules, skill manifests, user-authored local skills, agent sync policies, desktop preferences, and optional remote server lists. When secret sync is enabled, provider API keys (and optional remote server keys) are uploaded inside `secrets/secrets.enc.json` end-to-end encrypted with an isolated 256-bit `SyncKey` (`AES-256-GCM` + `HKDF-SHA256`, `enc:sync:v1:`) and re-sealed with each device's local `MasterKey` on import. Machine-local keys (`master.key`, `sync.key`, `sync-git.token`, local gateway keys, per-agent `Desktop Sync` keys, trust ledgers), `config/network.toml`, plugin binaries, caches, logs, window geometry, and native AI tool config files never leave the device. The `tools-git-sync` Wasm plugin talks HTTPS directly to `api.github.com` and runs three-way merge planning with conflict previews — no local `git` CLI and no third-party sync account needed.

## Architecture

| Runtime mode | Responsibilities |
| --- | --- |
| **`zenpie-gui --tray`** (`zenpie-gui`) | Standalone resident tray process: hosts only the native tray icon and on-demand popover/quick-menu views, ensures and supervises the local `zenpie serve` gateway, registers login autostart as `--tray`, and launches or focuses a separate `zenpie-gui` window process on demand. On macOS it runs as Accessory (`ZenPieTray.app`, menu bar only, no Dock icon). |
| **`zenpie-gui`** (`zenpie-gui`) | Standalone Tauri 2 main-window process (macOS Regular with Dock icon): hosts `AppActor` + `UiSnapshot` (keeping business state, 8s undo timers, and key redaction in Rust), communicates with local or remote gateways exclusively through `zenpie-client`, renders the 6 management pages (**Agents**, **Vendors**, **Tools**, **Live**, **Usage**, **Settings**), and attaches to the local `zenpie serve` gateway (starting it if needed). Closing the main window flushes pending deletions and exits the process so all WebKit XPC helpers are fully reclaimed while the tray and gateway stay running. |
| **`zenpie serve`** (`zenpie-gateway`) | Pure-Rust headless gateway and CLI with zero GUI/WebView dependencies: serves AI inference APIs and `/mcp` on `:3625` and the key-authenticated management API on `:3626`, manages local `skills` and `agent` config diffs with backups, and runs all plugins in a `wasmi` sandbox. The host keeps only foundational primitives: a dynamic protocol table, direct `{provider}/{model}` calls, an `enc:v1:` encrypted KeyPool per provider, and zero-copy passthrough when formats match. |

## Plugin ecosystem

- **Manage local processes.** On a local gateway with process management support, open **Settings → Plugins** and select **Manage** beside an enabled plugin. Pair the [browser bridge](https://github.com/ZenAppDev/zenpie-plugins/tree/main/tools/browser) with Chrome or Edge, or choose sources for the [session helper](https://github.com/ZenAppDev/zenpie-plugins/tree/main/tools/sessions) (Node.js 22.15+). Each source covers all projects. Enable `mcp-hub` and assign tools only to trusted agents in **Tools**. Managed processes stop when the gateway exits.
- **Installed, Marketplace, and permission diffs.** Switch between **Installed** and **Plugin Marketplace** across seven categories: **All**, **Core Components**, **Model Providers**, **AI Tools**, **Utilities**, **Request Processing**, and **Usage & Analytics**. Every installation and every newly added permission must be explicitly confirmed against a source-bound SHA-256 digest. [Official plugins](https://github.com/ZenAppDev/zenpie-plugins)
- **Wasm sandbox with a declarative UI contract.** Runnable plugins compile to Core Wasm (`.wasm`) and execute inside a `wasmi` sandbox. Instead of shipping custom GUI code, plugins declare their settings fields, actions, and status views through the `zenpie-decl` contract ([`crates/shared/zenpie-decl/src/lib.rs`](crates/shared/zenpie-decl/src/lib.rs)) so the desktop app renders them natively. [Changelog](CHANGELOG.md)

## Development guide

Install Rust `stable` (`1.100.1+`) via `rustup` and Node.js `22+` (for `apps/desktop-ui`). On a fresh checkout run `./scripts/dev.sh setup` (or `dev.cmd setup` on Windows) to install `sccache` and `cargo-nextest` via `cargo install`; on Windows `dev.cmd setup` also writes `rustc-wrapper = "sccache"` into the user-level `~/.cargo/config.toml` so all local `cargo` invocations use the compiler cache (`dev.cmd clean --cache` clears the sccache cache). Run `./scripts/dev.sh check` locally (docs check, UI wording guard, `oxlint`, `tsc -b`, `vite build`, crate isolation guard, `cargo clippy --workspace --all-targets --locked -- -D warnings`, and `cargo nextest run --workspace --locked`); PR CI additionally runs `cargo fmt --all --check`, Linux/Windows workspace tests, and a macOS cross-check.

For isolated local development (ports `4625/4626` under `/tmp/zenpie-lab/dev`), run `make dev`. Or build the desktop frontend once (`cd apps/desktop-ui && npm ci && npm run build`), then start the headless gateway via `cargo run --locked -p zenpie-gateway --bin zenpie -- --home target/dev-gateway serve` and launch the desktop window via `cargo run --locked -p zenpie-gui --bin zenpie-gui -- --home target/dev-gateway` (or `--tray` for the native menu bar).

## License

[MIT](LICENSE)
