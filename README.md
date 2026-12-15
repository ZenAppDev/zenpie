<div align="center">
  <h1>
    <img alt="ZenPie" src="assets/banner/zenpie-banner-dotmatrix.png" width="1440">
  </h1>
  <p><strong>A lightweight desktop workspace for all your AI tools</strong></p>
  <p>ZenPie keeps your model providers, API keys, MCP servers, skills, and global rules in one place, and safely writes the config files your AI coding tools read.</p>
  <p>
    <a href="https://zenappdev.com/"><img alt="Official Website" src="https://img.shields.io/badge/Website-zenappdev.com-1C1C21?style=for-the-badge"></a>
    <a href="https://github.com/ZenAppDev/zenpie/releases"><img alt="Download ZenPie" src="https://img.shields.io/badge/Download%20ZenPie-2563EB?style=for-the-badge"></a>
    <br><sub>Windows · macOS · Linux (Docker)</sub>
  </p>
  <p>
    <a href="https://zenappdev.com/">Website</a> ·
    <a href="#get-started">Get started</a> ·
    <a href="#remote-docker-server">Remote server</a> ·
    <a href="#architecture">Architecture</a> ·
    <a href="https://github.com/ZenAppDev/zenpie-plugins">Plugin catalog</a> ·
    <a href="docs/INDEX.md">Documentation</a> ·
    <a href="README-ZH.md">Chinese (Simplified)</a>
  </p>
</div>

## Get started

### Install ZenPie

**Windows** and **macOS** ship as a single `zenpie` binary. In a terminal, it runs the CLI and local background gateway. Started with `--gui`, it opens the desktop app and launches the local service automatically.

**Linux** ships as the official multi-arch Docker image `ghcr.io/zenappdev/zenpie` for `linux/amd64` and `linux/arm64`.

[Official website](https://zenappdev.com/) · [GitHub Releases](https://github.com/ZenAppDev/zenpie/releases)

| Platform | Package / Image | How to launch |
| --- | --- | --- |
| **macOS** (Apple Silicon) | `zenpie-v<ver>-aarch64-apple-darwin.dmg`<br>`zenpie-v<ver>-aarch64-apple-darwin.tar.gz` | **Desktop app and CLI.** Drag `ZenPie.app` into Applications and open it (sets `ZENPIE_GUI=1` automatically). In a terminal, run `./zenpie --gui` or `./zenpie serve`. |
| **Windows** (x64 or ARM64) | `zenpie-v<ver>-*-pc-windows-msvc.zip` | **Desktop app and CLI.** Extract the ZIP and double-click `zenpie.exe`, or run `.\zenpie.exe --gui`. On first launch, a release build installs itself to `%USERPROFILE%\.zenpie\bin\zenpie.exe` and creates Desktop and Start Menu shortcuts. Set `ZENPIE_NO_INSTALL=1` for portable mode. |
| **Linux** (x64 or ARM64) | `ghcr.io/zenappdev/zenpie:latest`<br>`ghcr.io/zenappdev/zenpie:v<ver>` | **Headless Docker server.** Runs without X11 or Wayland. Pair it with the desktop app on Windows or macOS using a `zenpie://connect?...` pairing URI. |

### Connect your first AI coding tool

1. **Install the adapter for your tool.** Open **Plugin Management → Marketplace**, pick the adapter for any AI coding tool you use, review its requested permissions, and confirm installation.
2. **Preview the diff, then apply.** Open **AI Tools → Tool Configuration**, inspect the exact config diff before anything touches disk, and apply. Shared context limits, default web search mode, and batch integration rules live under **AI Tools → Default Policy**. ZenPie backs up the original file, preserves your existing comments and formatting, and lets you roll back at any time.

## Remote Docker server

Run ZenPie on a home NAS, a LAN GPU workstation, or a cloud Linux server:

```bash
docker run -d --name zenpie \
  -p 3625:3625 -p 3626:3626 \
  -v zenpie-data:/data \
  ghcr.io/zenappdev/zenpie:latest
```

- **One-time pairing URI.** On first start, if `ZENPIE_MASTER_KEY` is not set, `zenpie serve` creates `/data/master.key`, issues a **Management Key** and an **AI Access Key**, and prints a single connection box in `docker logs zenpie` containing a `zenpie://connect?url=...&key=...` URI.
- **Manage the server from your desktop.** Click **`Local ▾ → + Connect Remote Server…`** in the top bar, or paste the pairing URI into the `Ctrl/Cmd + K` command palette. Switch workspaces between **Local** and any **Remote Server** to manage its providers, keys, routes, plugins, MCPs, and logs directly, while routing local AI calls through it.
- **Manage and rotate keys from the CLI.** Run inside the container or against any local gateway:

```bash
zenpie key pair --url https://ai.example.com:3626
zenpie key list
zenpie key add --api --label laptop
zenpie key rotate <key-id>
```

## What you can do

### Share model providers, rotate keys, and serve unified endpoints

- **Grouped providers, multi-key pools, OAuth, and local credential import.** Providers are grouped by brand with per-provider enable/disable switches and preferred upstream protocol selection. Add multiple API keys for round-robin or priority rotation with automatic rate-limit cooldown, sign in via browser OAuth 2.1 PKCE with local loopback callback, or import existing local client credentials after explicit path confirmation ([ADR-0027](docs/adr/0027-Keep-provider-local-credential-imports-ins.md)). The `tools-model-catalog` plugin enriches model metadata on demand, and subscription or balance quotas appear in both **Model Providers → Keys & Access** and **Usage & Quota**.
- **One set of endpoints for every tool.** The host serves OpenAI Chat (`/v1/chat/completions`), OpenAI Responses (`/v1/responses`), Anthropic Messages (`/v1/messages`), Gemini (`/v1beta/models/...`), and same-protocol passthrough baselines (`/v1/embeddings`, `/v1/rerank`, `/v1/images/generations`, `/v1/videos`), while protocol and provider plugins can register additional endpoints. When the inbound format matches upstream, the host forwards request and response bytes unchanged. Smart routing, fallback chains, and cross-protocol translation are handled by `router` and `protocol` plugins ([ADR-0023](docs/adr/0023-Pluginize-gateway-routing-and-protocol-codecs-wi.md), [ADR-0024](docs/adr/0024-Pluginize-gateway-catalog-telemetry-mcp-and-sync-planning.md)), and direct `{provider}/{model}` calls still work without them. View endpoints, curl/SDK snippets, the 4×4 compatibility matrix, and translation policy together under **Service & Keys → Quick Start**.

### Control MCPs, skills, and global rules per tool

- **One assignment matrix across all tools.** With the `mcp` and `skills` core plugins installed, manage every remote HTTP or local stdio MCP server, reflected `tools` plugin, and `SKILL.md` skill in a full-width matrix. Each column is an installed AI coding tool; click a cell to toggle a single item, or click a column header to toggle the entire tool. MCP server tool lists stay neatly collapsed behind a disclosure toggle until needed, and hubs deduplicate servers by canonical slugs.
- **OAuth 2.1 for MCP and progressive loading.** Remote MCP servers support OAuth 2.1 discovery (RFC 9728 / RFC 8414), dynamic client registration (RFC 7591), browser PKCE login, and encrypted token auto-refresh stored in the host KeyPool. Set any item to always-on or load-on-demand so AI tools receive compact tool summaries and fetch full definitions only when needed (`zenpie_find_tools` / `zenpie_call_tool` and `zenpie-skills`).
- **Curated directories, paste import, and global rules.** Browse plugin-declared MCP and skill catalogs or multi-skill Git repositories on the same page, or paste `mcpServers` JSON, an MCP URL, or an `owner/repo` link. Pasted secrets are masked, remote skills are commit-pinned and reviewed before install, and global `AGENTS.md` instructions are edited in **Global Rules** and applied via diff preview.

### Graphite workspace, live observability, multi-proxy routing, and encrypted sync

- **Quiet graphite UI, live flow, context breakdown, multi-proxy routing, and idle auto-updates.** Ships with Graphite Light and Graphite Dark default palettes plus additional WCAG AA checked themes, on-demand open-source font downloads, and a low-footprint system tray mode. The Overview page renders live request phases (`Routing`, `Thinking`, `ToolCalling`, `Answering`) in real time and settles cleanly on completion or client cancel at 0% idle CPU. With an optional `observer` usage plugin installed, inspect responsive quota/KPI cards, requested-vs-served model mismatch warnings, and a 580px trace drawer featuring an 8-part context treemap, 20×10 waffle chart, and on-demand redacted prompt previews; clicking a request in the tray popover opens its trace directly. **Settings → Network & Proxy** supports multiple named proxy gateways with per-scope routing across system tasks, providers, and AI tools. On Windows and macOS, verified single-binary updates can automatically download and silently restart once the gateway has been continuously idle for 60 seconds with no active requests or unsaved edits (toggleable in **Settings → About** or via `zenpie update auto`; disabled in Linux Docker images). [Layout guide](docs/architecture/02-layout.md) · [CI & OTA](docs/architecture/04-cicd-ota.md)
- **Full-workspace sync through your own private GitHub repository.** Sync your complete ZenPie configuration across macOS and Windows: routes, aliases, model and context policies, web search modes, providers, KeyPool layouts, model visibility, MCP servers, middleware/observer pipelines, protocol settings, desired plugin lists, profiles, `AGENTS.md` rules, skill manifests, user-authored local skills, agent sync policies, desktop preferences, and optional remote server lists. When secret sync is enabled, provider API keys (and optional remote server keys) are uploaded inside `secrets/secrets.enc.json` end-to-end encrypted with an isolated 256-bit `SyncKey` (`AES-256-GCM` + `HKDF-SHA256`, `enc:sync:v1:`) and re-sealed with each device's local `MasterKey` on import. Machine-local keys (`master.key`, `sync.key`, `sync-git.token`, local gateway keys, per-agent `Desktop Sync` keys, trust ledgers), `config/network.toml`, plugin binaries, caches, logs, window geometry, and native AI tool config files never leave the device. The `tools-git-sync` Wasm plugin talks HTTPS directly to `api.github.com` and runs three-way merge planning with conflict previews — no local `git` CLI and no third-party sync account needed. [Cross-device sync](docs/architecture/11-cross-device-sync.md)

## Architecture

<a href="https://zenappdev.github.io/zenpie/zenpie-architecture.html">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/architecture/assets/zenpie-architecture-dark.png">
    <img alt="ZenPie unified single-binary architecture" src="docs/architecture/assets/zenpie-architecture.png">
  </picture>
</a>

[Website](https://zenappdev.com/) · [Interactive diagram](https://zenappdev.github.io/zenpie/zenpie-architecture.html) · [HTML source](docs/architecture/assets/zenpie-architecture.html) · [Architecture guide](docs/architecture/01-architecture.md)

| Runtime mode | Responsibilities |
| --- | --- |
| **`zenpie --gui`** (`zenpie-desktop`) | Hosts `zenpie-agent` for local `skills` and `agent` plugins, manages commit-pinned remote skills and user-authored local skills under `$ZENPIE_SKILLS/**`, applies format-preserving config diffs with backups, renders plugin settings/actions/status views from `zenpie-decl`, switches between Local and Remote Server workspaces in the top bar, and launches the local `zenpie serve` gateway from the same binary. |
| **`zenpie serve`** (`zenpie-gateway`) | Serves AI inference APIs and `/mcp` on `:3625` and the key-authenticated management API on `:3626`. The host keeps only foundational primitives: a dynamic protocol table, direct `{provider}/{model}` calls, an `enc:v1:` encrypted KeyPool per provider, and zero-copy passthrough when formats match. Routing, protocol translation, model catalog enrichment, usage recording, and sync merge planning all run in plugins with zero hardcoded official plugin IDs, guarded by [`tests/deps`](tests/deps/src/plugin_boundary.rs). `zenpie-core`, `zenpie-host`, and `zenpie-gateway` compile with zero C code; only the `zenpie` binary enables audited `mimalloc` (plus `vc-ltl` on Windows MSVC) and supports headless `--no-default-features` builds. [ADR-0023](docs/adr/0023-Pluginize-gateway-routing-and-protocol-codecs-wi.md) · [ADR-0024](docs/adr/0024-Pluginize-gateway-catalog-telemetry-mcp-and-sync-planning.md) · [ADR-0021](docs/adr/0021-Use-CPUI-with-zero-C-guard.md) · [ADR-0020](docs/adr/0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md) |

## Plugin ecosystem

- **Installed, Marketplace, and permission diffs.** Switch between **Installed** and **Plugin Marketplace** across seven categories: **All**, **Core Components**, **Model Providers**, **AI Tools**, **Utilities**, **Request Processing**, and **Usage & Analytics**. Every installation and every newly added permission must be explicitly confirmed against a source-bound SHA-256 digest. [Official plugins](https://github.com/ZenAppDev/zenpie-plugins) · [Plugin discovery ADR](docs/adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)
- **Wasm sandbox with a declarative UI contract.** Runnable plugins compile to Core Wasm (`.wasm`) and execute inside a pure-Rust `wasmi` sandbox defined in [03-plugin-abi.md](docs/architecture/03-plugin-abi.md). Instead of shipping custom GUI code, plugins declare their settings fields, actions, and status views through the `zenpie-decl` contract ([`crates/zenpie-decl/src/lib.rs`](crates/zenpie-decl/src/lib.rs)) so the desktop app renders them natively. Build and verify plugins with `zenpie-plugin` (including the optional `testing` conformance suite) and preview UI schemas offline with `zenpie-preview`. [Changelog](CHANGELOG.md)

## Development guide

Install Rust via `rustup`. [`rust-toolchain.toml`](rust-toolchain.toml) tracks the `nightly` channel and installs the `wasm32-unknown-unknown` target.

See [Development environment](docs/guides/dev-environment.md) and [Contributing](CONTRIBUTING.md) for platform setup, E2E fixtures, and documentation checks.

PR checks run `fmt`, `deps`, `gateway-zero-c`, `publishable`, `check-release`, and `Project Harness` (`npm run context:check`). `clippy` and the full test suite are recommended locally and run in CI on manual `workflow_dispatch` with `release_mode=none`.

Run the desktop app locally with `cargo run --locked -p zenpie -- --gui`, or run the headless gateway with `cargo run --locked -p zenpie --no-default-features -- --home target/dev-gateway serve`.

## License

[MIT](LICENSE)
