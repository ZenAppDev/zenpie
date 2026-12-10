<div align="center">
  <h1>
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="assets/brand/png/banner/zenpie-readme-banner-dark.png">
      <img alt="ZenPie" src="assets/brand/png/banner/zenpie-readme-banner-light.png" width="1440">
    </picture>
  </h1>
  <p><strong>A lightweight desktop hub for all your agents</strong></p>
  <p>Manage models, MCP tools, Skills, and web search in one place.<br>
  ZenPie uses a pure Rust core and swappable plugins.</p>
  <p>
    <a href="https://github.com/ZenAppDev/zenpie/releases"><img alt="Download ZenPie" src="https://img.shields.io/badge/Download%20ZenPie-2563EB?style=for-the-badge"></a>
    <br><sub>Pre-release · macOS · Windows · Linux</sub>
  </p>
  <p>
    <a href="#get-started">Get started</a> ·
    <a href="#architecture">Architecture</a> ·
    <a href="https://github.com/ZenAppDev/zenpie-plugins">Plugin catalog</a> ·
    <a href="#development-guide">Development guide</a> ·
    <a href="docs/INDEX.md">Documentation</a> ·
    <a href="README-ZH.md">简体中文</a>
  </p>
</div>

## Get started

### Install ZenPie

Download the single unified `zenpie` package for your platform. On macOS and Windows, the single `zenpie` binary provides both the CLI/gateway (default) and the desktop UI (`--gui`), automatically starting its local gateway when the UI opens. On Linux and Docker, `zenpie` ships as a pure headless CLI/gateway binary with zero GUI dependencies. [GitHub Releases](https://github.com/ZenAppDev/zenpie/releases)

| Platform | Package | Edition & Launch |
| --- | --- | --- |
| macOS (Apple silicon) | `zenpie-v<ver>-aarch64-apple-darwin.dmg` | **Desktop + CLI/Gateway.** Drag `ZenPie.app` to Applications and open it (sets `ZENPIE_GUI=1` automatically). |
| Windows (x64 or ARM64) | `zenpie-v<ver>-*-pc-windows-msvc.zip` | **Desktop + CLI/Gateway.** Extract the ZIP and double-click `zenpie.exe` (or run `.\zenpie.exe --gui`). First GUI launch installs into `~/.zenpie/bin/` and creates Desktop and Start Menu shortcuts (`--gui`); set `ZENPIE_NO_INSTALL=1` for portable mode. |
| Linux (x64 or ARM64) | `zenpie-v<ver>-*-unknown-linux-gnu.tar.gz` | **Headless CLI/Gateway only.** Extract and run `./zenpie serve` (or use Docker image `ghcr.io/zenappdev/zenpie/zenpie`). |

### Connect your first agent

1. **Install an adapter.** In **Plugin Center** (插件中心), choose the adapter for a client you already use, such as `agent-codex`. Review the requested permissions and enable it.
2. **Preview and apply the diff.** In **Agent Integration** (Agent 接入), select **Preview Diff** (预览 Diff) for that adapter. Review the changes to the agent’s native configuration before applying them. ZenPie creates a backup you can roll back to.

### Try the standalone headless gateway

Run `zenpie` headless on your machine, Linux server, or Docker (`ghcr.io/zenappdev/zenpie/zenpie`). [Downloads](https://github.com/ZenAppDev/zenpie/releases)

```bash
./zenpie serve
```

On Windows, run `.\zenpie.exe serve`. Open `http://127.0.0.1:3625/healthz` to check for `{"ok":true}`. The gateway listens on loopback by default and serves its management API on port `3626`.

## What you can do

### Share model connections

Route model requests through `zenpie serve` using OpenAI Chat, OpenAI Responses, Anthropic, and Gemini endpoints. The built-in router and four-protocol (12-pair) fallback codec work out of the box. **Routing & Limits** uses a dedicated two-level navigation rail separating Context & Thinking Effort, custom Routes & Aliases (with auto-discovered provider routes kept in a searchable collapsible section), the live protocol translation matrix, and request middleware. Providers are organized into a two-level brand-family and plan/region view with `KeyPool` rotation, optional quota/management credential pools (with actionable prompts when a separate quota key is missing), full scrollable model lists across 100+ models, and end-to-end model enable/disable filtering.

### Assign tools and Skills per agent

Install the standalone `mcp-hub` plugin to manage remote MCP servers, 4-source yellow pages, and web search tools, and `skills-hub` to manage `SKILL.md` skills with POSIX relative paths separating remote locked skills from local user skills. Expose full tool schemas directly or let agents look them up on demand through `zenpie_find_tools`.

### Review changes to native agent files

Official adapters cover **OpenCode, Claude Code, Codex, Pi, DSH, and Zed**. **AI Tools** lists only adapters you have installed, adapts thinking effort (`思考强度`) to each model's real capabilities (defaulting reasoning models to their highest supported tier and hiding effort controls for non-reasoning models), previews the `SyncPlan` diff, backs up files, and applies approved edits while preserving supported formats and comments.

### Connect nodes, proxy, and diagnostics

Manage local and remote `zenpie` gateway instances from the desktop UI, with security zones governing single-hop peer access. Configure machine-local proxy settings in `~/.zenpie/config/network.toml` (excluded from Git sync), and inspect daily rolling runtime logs in `~/.zenpie/logs/` (7-file retention).

### Material 3 workspace and system tray

The desktop UI uses a Google Material 3 tonal shell with 12 themes (solid, frosted glass, and dual-polarity translucent gradients), 10 WCAG AA accents (160 contrast-verified combinations), 7 curated font schemes with live installed-font detection and on-demand open-source font downloads into `~/.zenpie/data/fonts/` (`90–125%` text scaling), auto-dismissing TopBar post-update notices, a collapsible 2-level sidebar, and a traffic-only `Agent -> ZenPie -> Provider` flow canvas in **Request Logs** (with a calm standby view when idle). On Windows and macOS, ZenPie runs in the system tray with an icon-anchored `440px` quick-status popover that dismisses cleanly on outside clicks, a `248px` GPUI right-click menu (separate UI-only and full quit actions), close-to-tray low-memory mode (destroying the main window and detaching GPU/VSync while idle), `--gui --minimized` headless login autostart, reliable daemon drain/reopen recovery, and single-binary OTA updates. [Layout and UI guide](docs/architecture/02-layout.md)

## Architecture

<a href="https://zenappdev.github.io/zenpie/zenpie-architecture.html">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/architecture/assets/zenpie-architecture-dark.png">
    <img alt="ZenPie microkernel and dual-host architecture" src="docs/architecture/assets/zenpie-architecture.png">
  </picture>
</a>

[Interactive diagram](https://zenappdev.github.io/zenpie/zenpie-architecture.html) · [HTML source](docs/architecture/assets/zenpie-architecture.html) · [Architecture guide](docs/architecture/01-architecture.md)

| Runtime mode | Responsibility |
| --- | --- |
| **`zenpie --gui`** (`zenpie-desktop`) | Embeds the local `zenpie-agent` host for `skills` and `agent.*` plugins (with `$ZENPIE_SKILLS/**` read-only lazy reads, tamper-proof skill auditing, and `SyncExecutor`), renders `zenpie-decl 1.1` plugin settings, applies approved edits to local agent files, and spawns `zenpie serve` from the same executable. |
| **`zenpie serve`** (`zenpie-gateway`) | Ships the built-in router, four-protocol fallback codec, and thin host security/emulation primitives (`KeyPool`, `HostGrants`, `/mcp` ACL, bounded WebSearch emulation loop), and runs `provider.*`, `middleware.*`, `observer.*`, and exclusive `router`/`mcp`/`protocol` plugins. Inference and MCP share one listener; the authenticated management API has its own listener. Core, host, and gateway libraries (`zenpie-core`, `zenpie-host`, `zenpie-gateway`, `wasmi`, TLS) stay strictly zero-C; the `zenpie` binary opts into audited `mimalloc` (and Windows MSVC `vc-ltl` CRT sharing) and supports `--no-default-features` headless builds without graphics dependencies. [Build dependency audit](docs/adr/0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md) · [Unified binary ADR](docs/adr/0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md) |

Core built-in router and four-protocol fallback work out of the box, while standalone `mcp-hub` (remote MCP, web search, and 4-source yellow pages) and `skills-hub` (`skills.sh`/GitHub discovery and progressive disclosure) run purely as exclusive plugins with zero built-in host fallback ([ADR-0019](docs/adr/0019-Remove-built-in-hubs-and-yellow-pages-fetchers-w.md)). Multiple `provider`, `agent`, `middleware`, and `observer` plugins run side by side under the same permission gates.

## Plugin ecosystem

- **Install and update plugins.** The official plugin repository hosts the `registry.json` catalog. Community repositories can publish `.zenpie-plugin` packages. ZenPie verifies source-bound package digests (including legacy installs migrating from `0.x` to `1.0.x`), supports opt-in safe plugin auto-update and direct one-click updates when permissions do not expand, and always requires Stage 0 review for fresh installs, permission expansions, or `rust-dylib` upgrades. [Official plugins](https://github.com/ZenAppDev/zenpie-plugins) · [Plugin discovery ADR](docs/adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)
- **Build plugins.** ZenPie uses the `1.x` plugin ABI (Core Wasm on `wasmi` plus declarative packages; pre-1.0 `0.1` ABI has been retired) and additive `zenpie-decl 1.1` typed config/action/status schemas. Use the `zenpie-plugin` Rust SDK, the `zenpie-plugin-test` conformance suite, and `zenpie-preview` to inspect declarative pages offline. [Plugin ABI guide](docs/architecture/03-plugin-abi.md) · [Core Wasm ABI](docs/specs/core-wasm-abi.md) · [Changelog](CHANGELOG.md)
- **Middleware, observers, and cross-device sync.** Multi-instance `middleware.*` onion chains, async read-only `observer.*` pipelines, and private Git cross-device sync (with opt-in `enc:sync:v1:` credential encryption) are built in. [Middleware and observers](docs/architecture/12-middleware-and-observer.md) · [Cross-device sync](docs/architecture/13-cross-device-sync.md)

## Development guide

### Run locally

Install Rust through `rustup`. The repository pins the `nightly` toolchain channel and the Wasm target used by test fixtures. For desktop builds, set up the graphics toolchain for your OS first. [Toolchain](rust-toolchain.toml) · [Platform setup](docs/guides/dev-environment.md)

```bash
git clone https://github.com/ZenAppDev/zenpie.git
cd zenpie
cargo run --locked -p zenpie -- --gui
```

The desktop UI spawns `serve` from the same `zenpie` executable. For gateway-only work (including headless builds without GUI dependencies via `--no-default-features`), run the following command from the repository root. It keeps development gateway data under `target/dev-gateway`. Check `http://127.0.0.1:3625/healthz` for `{"ok":true}`.

```bash
cargo run --locked -p zenpie --no-default-features -- --home target/dev-gateway serve
```

<details>
<summary><strong>Contributor setup and checks</strong></summary>

### Set up project context

ZenPie uses docstrata to manage architecture decision records (ADRs) and the documentation index. After cloning, run these commands from the repository root with Node.js 18 or later.

```bash
npm install
npm run context:setup
npm run context:check
```

Setup installs a Git pre-commit hook. Run `npm run context:check` at any time to validate the docs and ADR index.

### Check your changes

```bash
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets
cargo test --locked --workspace --exclude zenpie-e2e
```

The E2E suite builds official plugin fixtures from the plugin repository. The development environment guide covers fixture setup and desktop demo mode, and the contribution guide covers branch and PR conventions. [Development environment](docs/guides/dev-environment.md) · [Contributing](CONTRIBUTING.md)

</details>

### Find the code

| Area | Start here |
| --- | --- |
| Unified binary entrypoint (CLI default, `--gui` desktop) | [Binary entrypoint](crates/zenpie) |
| Desktop UI and local agent integration | [Desktop library](crates/zenpie-desktop) · [Local plugin host](crates/zenpie-agent) |
| Gateway, routing primitives, and plugin loading | [Gateway library](crates/zenpie-gateway) · [Gateway core](crates/zenpie-core) · [Plugin host](crates/zenpie-host) |
| Plugin and management contracts | [ABI](crates/zenpie-abi) · [Declarative UI and sync plans](crates/zenpie-decl) · [Management API](crates/zenpie-api) |
| Integration tests and dependency checks | [E2E tests](tests/e2e) · [Dependency checks](tests/deps) |

The [documentation index](docs/INDEX.md) covers product principles, capability guides, and architecture decisions.

## License

[MIT](LICENSE)
