<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/svg/logo/zenpie-logo-horizontal-graphite-ondark.svg">
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/svg/logo/zenpie-logo-horizontal-graphite-onlight.svg">
    <img alt="ZenPie" src="assets/brand/svg/logo/zenpie-logo-horizontal-graphite-onlight.svg" height="44">
  </picture>
</h1>

**A lightweight desktop hub for all your agents.** ZenPie brings models, MCP tools, Skills, and web search into one place, powered by a pure Rust core and swappable plugins.

ZenPie runs on macOS, Windows, and Linux. Its gateway, `zenpied`, can also run headless on a server.

[简体中文](README-ZH.md) · [Downloads](https://github.com/ZenAppDev/zenpie/releases) · [Plugin catalog](https://github.com/ZenAppDev/zenpie-plugins) · [Development guide](#development-guide) · [Documentation](docs/INDEX.md)

## Get started

Download the `zenpie-desktop` package for your platform from [GitHub Releases](https://github.com/ZenAppDev/zenpie/releases). ZenPie is in pre-release.

| Platform | Asset suffix | Launch |
| --- | --- | --- |
| macOS (Apple silicon) | `aarch64-apple-darwin.dmg` | Drag `ZenPie.app` to Applications and open it. |
| Windows (x64 or ARM64) | `pc-windows-msvc.zip` | Extract the ZIP and run `zenpie-desktop.exe`. |
| Linux (x64 or ARM64) | `unknown-linux-gnu.tar.gz` | Extract the archive and run `./zenpie-desktop` from the extracted directory. |

The desktop package includes `zenpied` and starts the local gateway. To connect your first agent:

1. In **Plugin Center** (插件中心), install the adapter for a client you already use, such as `agent-codex`. Review the requested permissions and enable the adapter.
2. In **Agent Integration** (Agent 接入), select **Preview Diff** (预览 Diff) for that adapter. Review what ZenPie proposes to write to the agent's native configuration before applying it. ZenPie creates a backup you can roll back to.

### Try the standalone gateway

Download and extract the `zenpied` package for your platform. Start the gateway from the extracted directory.

```bash
./zenpied serve
```

On Windows, run `.\zenpied.exe serve`. Open `http://127.0.0.1:3625/healthz` to check for `{"ok":true}`. The gateway listens on loopback by default and serves its management API on port `3626`.

## What you can do

- **Share model connections.** Route model requests through `zenpied` using OpenAI- and Anthropic-compatible endpoints. Group provider credentials in a `KeyPool` for rotation and failover.
- **Assign tools and skills per agent.** Use `mcp-hub` to assign MCP servers and web search tools. Expose full tool schemas directly or let agents look them up on demand through `zenpie_find_tools`. Use `skills-hub` to manage and assign `SKILL.md` skills.
- **Review changes to native agent files.** Official adapters cover OpenCode, Claude Code, Codex, Pi, DSH, and Zed. Adapters propose a `SyncPlan`. The desktop host previews the diff, backs up the files, and applies approved edits while preserving supported formats and comments.
- **Connect your own gateway nodes.** Manage local and remote `zenpied` instances from the desktop app. A node can use models and MCP tools exposed by its direct peers, with security zones governing cross-node access.

## Architecture

[![ZenPie microkernel and dual-host architecture](docs/architecture/assets/zenpie-architecture.png)](https://zenappdev.github.io/zenpie/zenpie-architecture.html)

[Interactive diagram](https://zenappdev.github.io/zenpie/zenpie-architecture.html) · [HTML source](docs/architecture/assets/zenpie-architecture.html) · [Architecture guide](docs/architecture/01-architecture.md)

| Host | Responsibility |
| --- | --- |
| **ZenPie Desktop** and `zenpie-agent` | Run the local skills and agent plugins, render plugin-declared settings, and apply approved changes to local agent files. |
| **`zenpied`** | Runs routing, provider, and MCP plugins on your machine or a server. Inference and MCP share one listener. The authenticated management API has its own listener. The gateway builds without a C/C++ compiler. Desktop builds have platform-specific graphics dependencies. [Build dependency audit](docs/adr/0004-Gateway-stays-zero-C-while-desktop-C-sources-are.md) |

The microkernel enforces plugin permissions and lets official and community plugins use the same interfaces. Each of the `router`, `mcp`, and `skills` slots can have at most one active plugin. Multiple provider and agent plugins can run side by side.

## Plugin ecosystem

The official plugins and `registry.json` catalog live in [ZenAppDev/zenpie-plugins](https://github.com/ZenAppDev/zenpie-plugins). Community repositories can publish `.zenpie-plugin` packages. ZenPie checks package digests and shows permission changes for review. [Plugin discovery and updates](docs/architecture/05-plugin-discovery-update.md)

Host `0.3.0` introduces the `1.0` plugin ABI, declarative UI, and management API contracts while retaining support for plugins built against ABI `0.1`. The `1.0` plugin baseline covers declarative packages and Core WebAssembly interpreted by `wasmi`. Plugin authors can use the `zenpie-plugin` Rust SDK, the `zenpie-plugin-test` conformance suite, and `zenpie-preview` to inspect declarative pages offline. [Plugin ABI guide](docs/architecture/03-plugin-abi.md) · [Core Wasm ABI](docs/specs/core-wasm-abi.md) · [Changelog](CHANGELOG.md)

The [middleware and observer pipeline](docs/architecture/12-middleware-and-observer.md) and [cross-device sync over private Git repositories](docs/architecture/13-cross-device-sync.md) are specified for M4 and await implementation.

## Development guide

### Run locally

Install Rust through `rustup`. The repository pins the toolchain and the Wasm target used by test fixtures. For desktop builds, set up the graphics toolchain for your OS first. [Toolchain](rust-toolchain.toml) · [Platform setup](docs/guides/dev-environment.md)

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

The E2E suite builds official plugin fixtures from the plugin repository. See the development environment guide for fixture setup and desktop demo mode. See the contribution guide for branch and PR conventions. [Development environment](docs/guides/dev-environment.md) · [Contributing](CONTRIBUTING.md)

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
