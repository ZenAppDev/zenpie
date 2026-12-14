<div align="center">
  <h1>
    <img alt="ZenPie" src="assets/banner/zenpie-banner-dotmatrix.png" width="1440">
  </h1>
  <p><strong>A lightweight desktop workspace for all your AI tools</strong></p>
  <p>ZenPie keeps your API keys, model providers, MCP services and skills in one place, and writes the config files your AI coding tools read.</p>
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

**Windows** and **macOS** get one `zenpie` binary. In a terminal it runs as the CLI and the local background service. Started with `--gui`, it opens the desktop app. Opening the desktop app also starts your local service.

**Linux** gets the official multi-arch Docker image `ghcr.io/zenappdev/zenpie`, for `linux/amd64` and `linux/arm64`.

[Official website](https://zenappdev.com/) · [GitHub Releases](https://github.com/ZenAppDev/zenpie/releases)

| Platform | Package / Image | How to launch |
| --- | --- | --- |
| **macOS** (Apple Silicon) | `zenpie-v<ver>-aarch64-apple-darwin.dmg`<br>`zenpie-v<ver>-aarch64-apple-darwin.tar.gz` | **Desktop app and CLI.** Drag `ZenPie.app` into Applications and open it; that sets `ZENPIE_GUI=1` for you. In a terminal, run `./zenpie --gui` or `./zenpie serve`. |
| **Windows** (x64 or ARM64) | `zenpie-v<ver>-*-pc-windows-msvc.zip` | **Desktop app and CLI.** Extract the ZIP and double-click `zenpie.exe`, or run `.\zenpie.exe --gui`. On first launch, a release build installs itself to `%USERPROFILE%\.zenpie\bin\zenpie.exe` and adds Desktop and Start Menu shortcuts. Set `ZENPIE_NO_INSTALL=1` for portable mode. |
| **Linux** (x64 or ARM64) | `ghcr.io/zenappdev/zenpie:latest`<br>`ghcr.io/zenappdev/zenpie:v<ver>` | **Docker server only.** Run it with Docker; it needs no X11 or Wayland. Pair it with the desktop app on Windows or macOS through a `zenpie://connect?...` code. |

### Connect your first AI coding tool

1. **Install the adapter for your tool.** Open **Plugin Management → Marketplace** (插件管理 → 插件市场) and pick the adapter for any AI coding tool you use. Read the permissions it asks for, then install it.
2. **Preview the change, then apply it.** Open **AI Tools** (AI 工具) and check the config diff before anything is written. ZenPie backs up the original file and keeps your comments and formatting, so you can roll back at any time.

## Remote Docker server

Run ZenPie on your home NAS, a GPU box on your LAN, or a Linux server in the cloud:

```bash
docker run -d --name zenpie \
  -p 3625:3625 -p 3626:3626 \
  -v zenpie-data:/data \
  ghcr.io/zenappdev/zenpie:latest
```

- **The pairing code shows up once.** On first start, `zenpie serve` creates `/data/master.key` when `ZENPIE_MASTER_KEY` is not set, issues a **Management Key** and an **AI Access Key**, and prints one connection box in `docker logs zenpie`. That box holds a `zenpie://connect?url=...&key=...` code.
- **Manage that server from your desktop.** Click **`Local ▾ → + Connect Remote Server…`** (`本机 ▾ → + 连接远程服务器…`) in the TopBar, or paste the code into `Ctrl/Cmd + K`. Switch the TopBar between **Local** and **Remote Server** to manage that server's providers, keys, routes, plugins, MCP services and logs from your desktop. Your local AI requests go through it as well.
- **Rotate keys at any time from the CLI.** Run these inside the container, or on any local gateway:

```bash
zenpie key pair --url https://ai.example.com:3626
zenpie key list
zenpie key add --api --label laptop
```

## What you can do

### Share model providers, rotate keys, and serve the endpoints your tools expect

- **Providers and several keys each.** Group providers by brand, then add and test keys on the same page. ZenPie rotates them in turn or in priority order, and puts a key on cooldown when it hits a rate limit. It loads the model catalog on demand through the `tools-model-catalog` plugin, and shows subscription or pay-as-you-go quota inside each provider's Keys & Access view as well as the Usage page.
- **One set of endpoints for every tool.** The host serves standard OpenAI Chat (`/v1/chat/completions`), OpenAI Responses (`/v1/responses`), Anthropic Messages (`/v1/messages`), Gemini (`/v1beta/models/...`), and passthrough endpoints (`/v1/embeddings`, `/v1/rerank`), while protocol plugins can declare additional vendor endpoints. When the request format already matches the upstream, the host forwards the data without changing it. Choosing a route and translating between formats are handled by `router` and `protocol` plugins ([ADR-0023](docs/adr/0023-Pluginize-gateway-routing-and-protocol-codecs-wi.md), [ADR-0024](docs/adr/0024-Pluginize-gateway-catalog-telemetry-mcp-and-sync-planning.md)). Without those plugins, a direct `{provider}/{model}` call still works.

### Turn MCP services and skills on or off for each tool

- **One table, one cell per tool.** Install `mcp` and `skills` core components, then work in one full-width table. Each row is an MCP server (remote HTTP or stdio), a reflected `tools` plugin, or a `SKILL.md` skill. Each column is an AI coding tool you have installed, and clicking a cell turns that row on or off for that tool. A column header switches a whole tool at once. The hubs group tools that belong together and deduplicate servers by plugin-computed canonical slugs.
- **The AI sees the full list only when it needs it.** Each item is either always on, or loaded when a tool asks for it. In that mode ZenPie first gives the AI tool names and short summaries, plus a `zenpie-skills` router skill that fetches the full definition on demand. Search matches English and Chinese names.
- **Browse a catalog or paste your own.** The same page lists MCP servers and skills discovered from the sources declared by your active `mcp` and `skills` plugins, as well as Git repositories containing multiple skills. You can also paste `mcpServers` JSON, an MCP URL, or an `owner/repo` link. Secrets in pasted JSON are masked, and ZenPie checks the commit before it installs anything.

### A quiet graphite workspace, a tray icon, and private sync

- **Graphite UI, live request flow, context breakdown, tray icon.** The default palettes are `GraphiteLight` and `GraphiteDark`; more themes are available, and accents are checked against WCAG AA. The Overview page streams live request phases (`Routing`, `Thinking`, `ToolCalling`, `Answering`) in real time and fades out cleanly on completion at 0% idle CPU. With the optional usage observer plugin installed, the trace drawer breaks down every request's context window across an interactive treemap / full-width 20×10 waffle chart with on-demand redacted prompt previews, and clicking any request in the tray popover jumps straight to its detail drawer. Font schemes switch without a restart, the system default comes first, and open-source fonts download when you pick them. Closing the window keeps ZenPie in the tray with a small footprint, and updates arrive as a single binary. [Layout guide](docs/architecture/02-layout.md)
- **Sync your computers through your own private GitHub repo.** Routes, provider layout and profiles sync between your Macs and PCs, and keys can be end-to-end encrypted. The `tools-git-sync` Wasm plugin talks HTTPS to `api.github.com`, plans a three-way merge, and shows conflicts before it applies them. You need no system `git` CLI and no third-party cloud account. [Cross-device sync](docs/architecture/11-cross-device-sync.md)

## Architecture

<a href="https://zenappdev.github.io/zenpie/zenpie-architecture.html">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/architecture/assets/zenpie-architecture-dark.png">
    <img alt="ZenPie unified single-binary architecture" src="docs/architecture/assets/zenpie-architecture.png">
  </picture>
</a>

[Website](https://zenappdev.com/) · [Interactive diagram](https://zenappdev.github.io/zenpie/zenpie-architecture.html) · [HTML source](docs/architecture/assets/zenpie-architecture.html) · [Architecture guide](docs/architecture/01-architecture.md)

| Runtime mode | What it does |
| --- | --- |
| **`zenpie --gui`** (`zenpie-desktop`) | Runs `zenpie-agent` for local `skills` and `agent` plugins. It manages commit-pinned remote skills under `$ZENPIE_SKILLS/**` while protecting local user-authored skills, and writes config files without changing their formatting. It renders the settings, status views, and actions declared by `zenpie-decl` plugins. The TopBar switches between the Local and Remote Server workspaces, and the same binary starts local `zenpie serve`. |
| **`zenpie serve`** (`zenpie-gateway`) | Serves the AI API and `/mcp` on `:3625`, and the management API that asks for a key on `:3626`. The host keeps only the basics: a protocol table, direct `{provider}/{model}` calls, an encrypted pool for each provider's keys, and forwarding a request body unchanged when the format already matches. Route selection, format translation, catalog enrichment and sync merge planning run in plugins; if the `router` or `protocol` plugin is missing, those requests are refused. No official plugin ID is hardcoded in the host, and a check in [`tests/deps`](tests/deps/src/plugin_boundary.rs) keeps it that way. `zenpie-core`, `zenpie-host` and `zenpie-gateway` contain no C code. The `zenpie` binary adds audited `mimalloc` (and `vc-ltl` on Windows MSVC) and builds headless with `--no-default-features`. [ADR-0023](docs/adr/0023-Pluginize-gateway-routing-and-protocol-codecs-wi.md) · [ADR-0024](docs/adr/0024-Pluginize-gateway-catalog-telemetry-mcp-and-sync-planning.md) · [ADR-0021](docs/adr/0021-Use-CPUI-with-zero-C-guard.md) · [ADR-0020](docs/adr/0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md) |

## Plugin ecosystem

- **Installed, Marketplace, and permissions.** Two views: **Installed** lists what you have, and the **Plugin Marketplace** lists what you can add. The marketplace groups plugins as **All**, **Core Components**, **Model Providers**, **AI Tools**, **Utilities**, **Request Processing**, and **Usage & Analytics**. Every install and every added permission has to be confirmed item by item against a SHA-256 digest taken from the plugin's source. [Official plugins](https://github.com/ZenAppDev/zenpie-plugins) · [Plugin discovery ADR](docs/adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)
- **Two kinds of plugin to build.** A Core Wasm plugin is a `.wasm` file that runs sandboxed on `wasmi`; its ABI is described in [03-plugin-abi.md](docs/architecture/03-plugin-abi.md). A declarative plugin carries no code: it declares which settings fields, buttons and status items it wants, and the desktop app draws them; the contract lives in [`crates/zenpie-decl/src/lib.rs`](crates/zenpie-decl/src/lib.rs). Build both with `zenpie-plugin` (the optional `testing` feature runs the conformance checks) and preview the UI offline with `zenpie-preview`. [Changelog](CHANGELOG.md)

## Development guide

Install Rust with `rustup`. [`rust-toolchain.toml`](rust-toolchain.toml) follows the `nightly` channel and adds the `wasm32-unknown-unknown` target.

Platform setup, E2E fixtures and doc checks: [Development environment](docs/guides/dev-environment.md) · [Contributing](CONTRIBUTING.md).

The PR gate runs `fmt`, `deps`, `gateway-zero-c`, `publishable`, `check-release`, and `Project Harness` (`npm run context:check`). `clippy` and the full test suite are local checks, and also run on manual `workflow_dispatch` with `release_mode=none`.

Build locally with `cargo run --locked -p zenpie -- --gui`, or headless with `cargo run --locked -p zenpie --no-default-features -- --home target/dev-gateway serve`.

## License

[MIT](LICENSE)
