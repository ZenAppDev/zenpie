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

### Install the desktop app

Download the `zenpie-desktop` package for your platform. The app includes `zenpied` and starts the local gateway when opened. [GitHub Releases](https://github.com/ZenAppDev/zenpie/releases)

| Platform | Asset suffix | Launch |
| --- | --- | --- |
| macOS (Apple silicon) | `aarch64-apple-darwin.dmg` | Drag `ZenPie.app` to Applications and open it. |
| Windows (x64 or ARM64) | `pc-windows-msvc.zip` | Extract the ZIP and run `zenpie-desktop.exe`. First launch installs into `~/.zenpie/bin/` and creates Desktop and Start Menu shortcuts (set `ZENPIE_NO_INSTALL=1` for portable mode). |
| Linux (x64 or ARM64) | `unknown-linux-gnu.tar.gz` | Extract the archive and run `./zenpie-desktop` from the extracted directory. |

### Connect your first agent

1. **Install an adapter.** In **Plugin Center** (插件中心), choose the adapter for a client you already use, such as `agent-codex`. Review the requested permissions and enable it.
2. **Preview and apply the diff.** In **Agent Integration** (Agent 接入), select **Preview Diff** (预览 Diff) for that adapter. Review the changes to the agent’s native configuration before applying them. ZenPie creates a backup you can roll back to.

### Try the standalone gateway

`zenpied` runs headless on your machine or a server. Download its package for your platform, extract it, and run the following command from the extracted directory. [Gateway downloads](https://github.com/ZenAppDev/zenpie/releases)

```bash
./zenpied serve
```

On Windows, run `.\zenpied.exe serve`. Open `http://127.0.0.1:3625/healthz` to check for `{"ok":true}`. The gateway listens on loopback by default and serves its management API on port `3626`.

## What you can do

### Share model connections

Route model requests through `zenpied` using OpenAI Chat, OpenAI Responses, Anthropic, and Gemini endpoints. The built-in router and four-protocol (12-pair) fallback codec work out of the box. **Routing & Limits** uses a dedicated two-level navigation rail separating Context & Thinking Effort, custom Routes & Aliases (with auto-discovered provider routes kept in a searchable collapsible section), the live protocol translation matrix, and request middleware. Providers are organized into a two-level brand-family and plan/region view with `KeyPool` rotation, optional quota/management credential pools (with actionable prompts when a separate quota key is missing), full scrollable model lists across 100+ models, and end-to-end model enable/disable filtering.

### Assign tools and Skills per agent

The built-in MCP Hub manages remote MCP servers and web search tools without requiring external hub plugins. Expose full tool schemas directly or let agents look them up on demand through `zenpie_find_tools`. The built-in Skills Hub manages `SKILL.md` skills with POSIX relative paths separating remote locked skills from local user skills.

### Review changes to native agent files

Official adapters cover **OpenCode, Claude Code, Codex, Pi, DSH, and Zed**. **AI Tools** lists only adapters you have installed, adapts thinking effort (`思考强度`) to each model's real capabilities (defaulting reasoning models to their highest supported tier and hiding effort controls for non-reasoning models), previews the `SyncPlan` diff, backs up files, and applies approved edits while preserving supported formats and comments.

### Connect nodes, proxy, and diagnostics

Manage local and remote `zenpied` instances from the desktop app, with security zones governing single-hop peer access. Configure machine-local proxy settings in `~/.zenpie/config/network.toml` (excluded from Git sync), and inspect daily rolling runtime logs in `~/.zenpie/logs/` (7-file retention).

### Material 3 workspace and system tray

The desktop app uses a Google Material 3 tonal shell with 12 themes (solid, frosted glass, and dual-polarity translucent gradients), 10 WCAG AA accents (160 contrast-verified combinations), 7 curated font schemes with live installed-font detection and on-demand open-source font downloads into `~/.zenpie/data/fonts/` (`90–125%` text scaling), auto-dismissing TopBar post-update notices, a collapsible 2-level sidebar (MCP and Skills stay hidden on fresh installs until enabled or installed), and a traffic-only `Agent -> ZenPie -> Provider` flow canvas in **Request Logs** (with a calm standby view when idle). On Windows and macOS, ZenPie runs in the system tray with an icon-anchored `440px` quick-status popover that dismisses cleanly on outside clicks, a `248px` GPUI right-click menu (separate UI-only and full quit actions), close-to-tray low-memory mode (destroying the main window and detaching GPU/VSync while idle), `--minimized` headless login autostart, reliable daemon drain/reopen recovery, and automatic local `zenpied` version alignment after OTA updates. [Layout and UI guide](docs/architecture/02-layout.md)

## Architecture

<a href="https://zenappdev.github.io/zenpie/zenpie-architecture.html">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/architecture/assets/zenpie-architecture-dark.png">
    <img alt="ZenPie microkernel and dual-host architecture" src="docs/architecture/assets/zenpie-architecture.png">
  </picture>
</a>

[Interactive diagram](https://zenappdev.github.io/zenpie/zenpie-architecture.html) · [HTML source](docs/architecture/assets/zenpie-architecture.html) · [Architecture guide](docs/architecture/01-architecture.md)

| Host | Responsibility |
| --- | --- |
| **ZenPie Desktop** | Embeds the local `zenpie-agent` host for `skills` and `agent.*` plugins (with `$ZENPIE_SKILLS/**` read-only lazy reads, tamper-proof skill auditing, and `SyncExecutor`), renders `zenpie-decl 1.1` plugin settings, and applies approved edits to local agent files. |
| **`zenpied`** | Ships the built-in router, four-protocol fallback codec, and thin host security/emulation primitives (`KeyPool`, `HostGrants`, `/mcp` ACL, bounded WebSearch emulation loop), and runs `provider.*`, `middleware.*`, `observer.*`, and exclusive `router`/`mcp`/`protocol` plugins. Inference and MCP share one listener; the authenticated management API has its own listener. Core and host libraries (`zenpie-core`, `zenpie-host`, `wasmi`, TLS) stay strictly zero-C; binary entrypoints opt into audited `mimalloc` (and Windows MSVC `vc-ltl` CRT sharing), while desktop builds have platform-specific graphics dependencies. [Build dependency audit](docs/adr/0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md) |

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
cargo build --locked -p zenpied
cargo run --locked -p desktop --bin zenpie-desktop
```

The desktop app starts the `zenpied` binary beside it. For gateway-only work, run the following command from the repository root. It keeps development gateway data under `target/dev-gateway`. Check `http://127.0.0.1:3625/healthz` for `{"ok":true}`.

```bash
cargo run --locked -p zenpied -- --home target/dev-gateway serve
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
| Desktop UI and local agent integration | [Desktop](crates/desktop) · [Local plugin host](crates/zenpie-agent) |
| Gateway, routing primitives, and plugin loading | [Gateway binary](crates/zenpied) · [Gateway core](crates/zenpie-core) · [Plugin host](crates/zenpie-host) |
| Plugin and management contracts | [ABI](crates/zenpie-abi) · [Declarative UI and sync plans](crates/zenpie-decl) · [Management API](crates/zenpie-api) |
| Integration tests and dependency checks | [E2E tests](tests/e2e) · [Dependency checks](tests/deps) |

The [documentation index](docs/INDEX.md) covers product principles, capability guides, and architecture decisions.

## License

[MIT](LICENSE)
