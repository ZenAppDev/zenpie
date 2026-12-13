<div align="center">
  <h1>
    <img alt="ZenPie" src="assets/banner/zenpie-banner-dotmatrix.png" width="1440">
  </h1>
  <p><strong>A lightweight desktop workspace for all your AI tools</strong></p>
  <p>Unify model routing, MCPs, and Skills across all your AI agents in one native Rust app—with multi-key failover, API translation, diff-safe configs, remote Docker support, and private sync.</p>
  <p>
    <a href="https://zenappdev.com/"><img alt="Official Website" src="https://img.shields.io/badge/Website-zenappdev.com-1C1C21?style=for-the-badge"></a>
    <a href="https://github.com/ZenAppDev/zenpie/releases"><img alt="Download ZenPie" src="https://img.shields.io/badge/Download%20ZenPie-2563EB?style=for-the-badge"></a>
    <br><sub>Windows · macOS · Docker (Linux)</sub>
  </p>
  <p>
    <a href="https://zenappdev.com/">Website</a> ·
    <a href="#get-started">Get started</a> ·
    <a href="#remote-docker-server">Remote server</a> ·
    <a href="#architecture">Architecture</a> ·
    <a href="https://github.com/ZenAppDev/zenpie-plugins">Plugin catalog</a> ·
    <a href="docs/INDEX.md">Documentation</a> ·
    <a href="README-ZH.md">简体中文</a>
  </p>
</div>

## Get started

### Install ZenPie

On **Windows** and **macOS**, ZenPie ships as a single unified `zenpie` binary containing both the CLI/local background service (default in terminals) and the native desktop UI (`--gui`). Opening the desktop app automatically starts your local service. On **Linux**, ZenPie ships exclusively as the official multi-arch Docker image `ghcr.io/zenappdev/zenpie` (`linux/amd64` and `linux/arm64`). [Official website](https://zenappdev.com/) · [GitHub Releases](https://github.com/ZenAppDev/zenpie/releases)

| Platform | Package / Image | How to Launch |
| --- | --- | --- |
| **macOS** (Apple Silicon) | `zenpie-v<ver>-aarch64-apple-darwin.dmg`<br>`zenpie-v<ver>-aarch64-apple-darwin.tar.gz` | **Desktop + CLI.** Drag `ZenPie.app` to Applications and open it (sets `ZENPIE_GUI=1` automatically), or run `./zenpie --gui` / `./zenpie serve`. |
| **Windows** (x64 or ARM64) | `zenpie-v<ver>-*-pc-windows-msvc.zip` | **Desktop + CLI.** Extract the ZIP and double-click `zenpie.exe` (or run `.\zenpie.exe --gui`). First release GUI launch installs cleanly to `%USERPROFILE%\.zenpie\bin\zenpie.exe` and creates Desktop and Start Menu shortcuts (`ZENPIE_NO_INSTALL=1` for portable mode). |
| **Linux** (x64 or ARM64) | `ghcr.io/zenappdev/zenpie:latest`<br>`ghcr.io/zenappdev/zenpie:v<ver>` | **Headless Docker server.** Run with Docker (zero X11/Wayland dependencies) and pair directly with your Windows or macOS desktop app via `zenpie://connect?...`. |

### Connect your first AI coding tool

1. **Install the tool adapter.** Open **Plugin Management → Marketplace** (插件管理 → 插件市场), pick the adapter for an AI tool you use (such as **OpenCode, Claude Code, Codex, Pi, DSH, or Zed**), review the requested permissions, and install it.
2. **Preview and apply changes safely.** Open **AI Tools** (AI 工具), preview the configuration diff before anything touches disk, and confirm. ZenPie backs up your original files and preserves existing comments and formatting so you can roll back anytime.

## Remote Docker server

Run ZenPie on your home NAS, LAN GPU box, or cloud Linux server with Docker:

```bash
docker run -d --name zenpie \
  -p 3625:3625 -p 3626:3626 \
  -v zenpie-data:/data \
  ghcr.io/zenappdev/zenpie:latest
```

- **One-paste desktop pairing.** On first boot, `zenpie serve` automatically creates `/data/master.key` (when `ZENPIE_MASTER_KEY` is unset), mints an initial **Management Key** and **AI Access Key**, and prints a connection box **once** in `docker logs zenpie` containing a `zenpie://connect?url=...&key=...` pairing code.
- **Direct workspace management.** Click **`Local ▾ → + Connect Remote Server…`** (`本机 ▾ → + 连接远程服务器…`) in the desktop TopBar (or paste into `Ctrl/Cmd + K`) to pair in one step. Switch the TopBar workspace between **Local** and any **Remote Server** to manage its providers, keys, routes, plugins, MCP services, and logs directly from your desktop, while forwarding local AI requests in a single hop.
- **Manage keys anytime via CLI.** Issue new pairing codes or rotate keys inside the container or on any local gateway:

```bash
zenpie key pair --url https://ai.example.com:3626
zenpie key list
zenpie key add --api --label laptop
```

## What you can do

### Share model providers, multi-key rotation, and gateway protocol endpoints

- **Providers & inline multi-key rotation.** Organize providers by brand, add and test multiple API keys inline with automatic round-robin or priority failover and rate-limit cooldown, browse model catalogs enriched on demand by the `tools-model-catalog` plugin, and check normalized subscription or pay-as-you-go quotas.
- **Gateway endpoints & plugin translation.** The host serves OpenAI Chat (`/v1/chat/completions`), OpenAI Responses (`/v1/responses`), Anthropic Messages (`/v1/messages`), and Gemini (`/v1beta/models/...`) endpoints and passes same-format requests through zero-copy. Routing, cross-format translation, declarative telemetry specs, and inbound routing inspection run in the `router-core` and `protocol-bridge` plugins ([ADR-0023](docs/adr/0023-Pluginize-gateway-routing-and-protocol-codecs-wi.md), [ADR-0024](docs/adr/0024-Pluginize-gateway-catalog-telemetry-mcp-and-sync-planning.md)); without them, direct `{provider}/{model}` calls still work. Non-chat endpoints (`/v1/embeddings`, `/v1/rerank`, `/v1/systemone`) pass through intact.

### Toggle MCP services & Skills in a 2D matrix with built-in Yellow Pages

- **2D per-tool activation matrix & progressive disclosure.** Install the core `mcp-hub` and `skills-hub` components to assign remote HTTP/stdio MCP servers, web search (`web_search` / `fetch`), media generation, and `SKILL.md` skills across your installed AI coding tools in a single full-width grid—with one-click column bulk actions, plugin-driven tool-group normalization and server dedup, and always-on (`static`) or on-demand (`dynamic`) loading backed by dynamic MCP capability instructions, ranked bilingual tool search, per-tool MCP summaries, and an on-demand `zenpie-skills` router skill.
- **In-page Yellow Pages & paste-anywhere import.** Browse 4 MCP directories (curated metadata served by `mcp-hub`, Official Registry, Glama, Smithery) and curated (`skills-hub`) / `skills.sh` / multi-skill GitHub repositories right inside the page, or paste `mcpServers` JSON, MCP URLs, and `owner/repo` links directly with automatic secret masking and pinned-commit safety checks.

### Quiet graphite workspace, system tray, and private Git sync

- **Graphite-neutral UI, live flow topology & system tray.** Features a crisp `GraphiteLight` / `GraphiteDark` default palette alongside 12+ themes and WCAG AA verified accents, an Overview live flow topology card with 10-second post-completion retention and `0%` idle CPU usage, 6 curated OS-aware font schemes (`System Default` first, live runtime switching via CPUI `0.3.0`, and on-demand open-source font downloads), a `440px` tray quick-status popover, close-to-tray low-memory mode, and single-binary OTA updates. [Layout guide](docs/architecture/02-layout.md)
- **Cross-device sync via your own private GitHub repo.** Sync routes, provider layouts, profiles, and optional end-to-end encrypted keys (`enc:sync:v1:`) across your personal Macs and PCs via the pure-Rust `tools-git-sync` Wasm plugin over HTTPS (`api.github.com`) with three-way merge planning and conflict review—zero system `git` CLI or cloud account required. [Cross-device sync](docs/architecture/13-cross-device-sync.md)

## Architecture

<a href="https://zenappdev.github.io/zenpie/zenpie-architecture.html">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/architecture/assets/zenpie-architecture-dark.png">
    <img alt="ZenPie unified single-binary architecture" src="docs/architecture/assets/zenpie-architecture.png">
  </picture>
</a>

[Website](https://zenappdev.com/) · [Interactive diagram](https://zenappdev.github.io/zenpie/zenpie-architecture.html) · [HTML source](docs/architecture/assets/zenpie-architecture.html) · [Architecture guide](docs/architecture/01-architecture.md)

| Runtime mode | Responsibility |
| --- | --- |
| **`zenpie --gui`** (`zenpie-desktop`) | Hosts `zenpie-agent` for local `skills` and `agent.*` plugins (read-only `$ZENPIE_SKILLS/**`, pinned-commit safety review, format-preserving `SyncExecutor`), renders `zenpie-decl 1.1` plugin views, switches seamlessly between Local and Remote Server workspaces, and spawns local `zenpie serve` from the same binary. |
| **`zenpie serve`** (`zenpie-gateway`) | Serves the AI API & `/mcp` on `:3625` and the authenticated management API on `:3626`. The host is a thin shell: dynamic protocol table, same-protocol zero-copy passthrough, `{provider}/{model}` direct calls, encrypted multi-key pools, and zero hardcoded official plugin IDs (enforced by Rule A4 in `tests/deps`). Route selection, cross-format translation, declarative telemetry specs, catalog enrichment, and sync merge planning run in plugins; missing `router` or `protocol` plugins return `503 router_plugin_required` / `503 protocol_plugin_required`. Seven gateway plugin slots run here (`router`, `mcp`, `protocol`, `provider`, `tools`, `middleware`, `observer`). `zenpie-core`, `zenpie-host`, and `zenpie-gateway` remain strictly 100% zero-C; the `zenpie` binary opts into audited `mimalloc` (plus Windows MSVC `vc-ltl`) and builds headless via `--no-default-features`. [Gateway pluginization ADR-0023](docs/adr/0023-Pluginize-gateway-routing-and-protocol-codecs-wi.md) · [ADR-0024](docs/adr/0024-Pluginize-gateway-catalog-telemetry-mcp-and-sync-planning.md) · [Zero-C ADR](docs/adr/0021-Use-CPUI-with-zero-C-guard.md) · [Unified binary ADR](docs/adr/0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md) |

## Plugin ecosystem (9 slots · 7 categories)

- **Two-axis Plugin Management.** Browse **Installed** plugins and the **Plugin Marketplace** across **7 categories**: **All**, **Core Components** (`router`, `mcp`, `skills`, `protocol`), **Model Providers** (`provider`), **AI Tools** (`agent`), **Utilities** (`tools`), **Request Processing** (`middleware`), and **Usage & Analytics** (`observer`). Every install or permission change requires explicit confirmation against source-bound SHA-256 digests. [Official plugins](https://github.com/ZenAppDev/zenpie-plugins) · [Plugin discovery ADR](docs/adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)
- **Build plugins in pure Rust.** ZenPie runs sandboxed Core Wasm plugins (`wasm32-unknown-unknown` on `wasmi`, ABI `1.1` backward-compatible with `1.0`) and declarative packages with `zenpie-decl 1.1` schemas. Use `zenpie-plugin` (with optional `testing` conformance feature) and `zenpie-preview` to build and test offline. [Plugin ABI & Core Wasm spec](docs/architecture/03-plugin-abi.md) · [Changelog](CHANGELOG.md)

## Development guide

Install Rust via `rustup` (uses the pinned `nightly` channel and `wasm32-unknown-unknown` target in [`rust-toolchain.toml`](rust-toolchain.toml)). See [Development environment](docs/guides/dev-environment.md) for platform setup and test commands.

```bash
git clone https://github.com/ZenAppDev/zenpie.git
cd zenpie
cargo run --locked -p zenpie -- --gui
```

For headless gateway development without GUI dependencies (writes data to `target/dev-gateway`, health check at `http://127.0.0.1:3625/healthz`):

```bash
cargo run --locked -p zenpie --no-default-features -- --home target/dev-gateway serve
```

<details>
<summary><strong>Contributor checks and repository map</strong></summary>

```bash
npm install
npm run context:check

cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace --exclude zenpie-e2e
```

| Area | Entry point |
| --- | --- |
| Unified `zenpie` binary (CLI default, `--gui` desktop) | [`crates/zenpie`](crates/zenpie) |
| Desktop workspace UI and local AI tool sync | [`crates/zenpie-desktop`](crates/zenpie-desktop) · [`crates/zenpie-agent`](crates/zenpie-agent) |
| Zero-C gateway, routing, and Wasm plugin host | [`crates/zenpie-gateway`](crates/zenpie-gateway) · [`crates/zenpie-core`](crates/zenpie-core) · [`crates/zenpie-host`](crates/zenpie-host) · [`crates/zenpie-x`](crates/zenpie-x) |
| Public contracts and SDK | [`crates/zenpie-abi`](crates/zenpie-abi) · [`crates/zenpie-decl`](crates/zenpie-decl) · [`crates/zenpie-api`](crates/zenpie-api) · [`crates/zenpie-plugin`](crates/zenpie-plugin) |
| E2E verification and architecture guards | [`tests/e2e`](tests/e2e) · [`tests/deps`](tests/deps) · [Contributing](CONTRIBUTING.md) · [Docs index](docs/INDEX.md) |

</details>

## License

[MIT](LICENSE)
