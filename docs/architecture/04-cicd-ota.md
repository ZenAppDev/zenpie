# zenpie CI/CD 发版计划与 OTA 自更新规范

> 状态：v3（2026-12-10，单二进制 `zenpie` 发行与 OTA 见 [ADR-0020](../adr/0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md)），配套架构总览见 [01-architecture.md](01-architecture.md)，桌面端布局规范见 [02-layout.md](02-layout.md)，插件 ABI 与加载器规范见 [03-plugin-abi.md](03-plugin-abi.md)，插件索引自发现与更新决策见 [ADR-0013](../adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)，端到端测试规范见 [06-e2e-testing.md](06-e2e-testing.md)，WebSearch 规范见 [07-websearch.md](07-websearch.md)，多实例对等联邦规范见 [08-multi-instance-federation.md](08-multi-instance-federation.md)，MCP Hub 规范见 [09-mcp-hub.md](09-mcp-hub.md)，Skills Hub 规范见 [10-skills-hub.md](10-skills-hub.md)，本地优先持久化与多层缓存规范见 [11-persistence-and-caching.md](11-persistence-and-caching.md)。
> 适用范围：定义主仓库 `ZenAppDev/zenpie` 的三平台 CI 质量门禁、人工克制触发的自动化发版流水线、单一 `zenpie` 产物矩阵（macOS / Windows 含 GUI + CLI，Linux 与 Docker 纯无头）与分阶段代码签名策略、统一单二进制纯 Rust OTA 自更新状态机，以及契约 crate 与独立插件仓库 `ZenAppDev/zenpie-plugins` 的发版协同。

---

## 1. 核心原则与设计红线

本规范直接落实 [PRODUCT.md](../../PRODUCT.md) 与 [01-architecture.md](01-architecture.md) 中的产品与工程边界：

1. **人工克制发版，拒绝自动合并即发版**：Pull Request 仅做全量验证，绝不打包或发布；只有经维护者人工筛选合并入 `main` 且本次推送包含显式 `[release]` 标记时，才启动自动化发版。
2. **单提交真源与三平台对等**：一次发布的 macOS、Windows、Linux 全部二进制产物与安装包均从同一个已锁定版本的提交（SHA）构建，保证源码 Tag、`Cargo.toml` 版本号、GitHub Release 说明与二进制产物严格一一对应。
3. **全链路纯 Rust 零 C 编译依赖**：OTA 检查、流式下载、SHA-256 校验与归档解压全部复用纯 Rust 栈（`reqwest` 关闭默认特性 + `rustls` + `rustls-graviola` + `sha2` + `tar`/`flate2` 或纯 Rust `zip`），严禁为更新器引入 `openssl-sys`、`ring`、`zstd-sys` 或原生解压 C 库。
4. **默认不越界与零遥测**：OTA 检查仅向公开 GitHub Releases API 发起只读 HTTPS 请求，不携带账号、机器指纹或任何遥测字段；自动检查与自动下载均可由用户在设置页关闭；安装重启始终以用户主动确认或用户授权后的退出落盘为界，且绝不静默改写本地 Agent 配置文件。
5. **透明摘要校验 + 分阶段签名演进**：所有发布归档与安装镜像均附带 `.sha256` sidecar；客户端强制执行「URL 白名单 + 归档摘要 + 解压产物摘要 + 落盘后摘要」四重校验。0→1 探索期免外部证书依赖即可跑通完整发版，公开发布阶段无缝切入正式代码签名与 macOS 公证。

---

## 2. CI 质量门禁与作业拓扑

主仓库 CI 拆分为**协作规范校验（`harness.yml`）**与**全平台构建/测试/发版流水线（`ci.yml`）**。检查阶段使用增量 `dev`/`test` Profile 保持快速反馈，重型 LTO 仅用于发版构建。

### 2.1 触发与并发策略

| 触发事件 | 并发策略（`concurrency`） | 执行范围 | 是否允许发版 |
| --- | --- | --- | --- |
| `pull_request` | `cancel-in-progress: true`（同 PR 新推送取消旧任务） | 1 分钟级轻量门禁（`context` / `fmt` / `deps` / `gateway-zero-c` / `publishable` / `check-release`） | **绝不发版** |
| `workflow_dispatch` | `cancel-in-progress: false` | 同上轻门禁 + `ubuntu-latest` `clippy`/单测；勾选 `run_e2e=true` 时额外运行三平台 `zenpie-e2e`、性能冒烟与 `desktop-smoke`（0.x 开发期默认关闭，稳定版阶段按需恢复为 PR 门禁） | **绝不发版** |
| `push` (`main`) | `cancel-in-progress: false`（串行排队） | 跳过已在 PR 门禁通过的重复检查，直接运行 `release-plan`；命中 `[release]` 即进入四段发版流水线，否则静默退出 | **受控触发** |

> `main` 推送禁止取消在途运行，防止两个并发推送同时规划版本、创建 Tag 或向主干推进版本提交。

### 2.2 检查阶段作业矩阵

| 作业（Job） | 运行环境 | 核心检查项与工具链 | 失败拦截目标 |
| --- | --- | --- | --- |
| `context` | `ubuntu-latest` | PR 标题 Conventional Commits 正则校验；`npm run context:check`（`docstrata` 目录、失效链接与索引同步） | 拦住不合规标题、散放文档与断链 |
| `fmt-lint` | `ubuntu-latest`、`windows-latest` | `cargo fmt --all -- --check`；`RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked`；`cargo clippy --workspace --all-targets --locked -- -D warnings`；未用代码检查 | 拦住格式漂移、文档断链、编译警告与死代码 |
| `deps-guard` | `ubuntu-latest` | `cargo-deny check bans licenses sources`；`cargo test -p zenpie-deps-guard`（`tests/deps` 架构分层与 C 依赖审计）；`cargo auditable` 构建元数据 | 拦住违规许可证、越层依赖与未登记的 C 源码依赖 |
| `gateway-zero-c` | `ubuntu-latest` | 在 `CC=/bin/false CXX=/bin/false` 环境下执行核心、宿主与网关库构建断言（`zenpie-gateway` / `zenpie-host` / `zenpie-core`） | 验证核心、宿主与网关库全树（含 `wasmi` 与纯 Rust TLS）真·零 C 编译（[ADR-0012](../adr/0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md)、ADR-0002） |
| `contract-package` | `ubuntu-latest` | `cargo package` 验证 `zenpie-decl`、`zenpie-abi`、`zenpie-api`、`zenpie-plugin`、`zenpie-plugin-test` | 拦住独立发版契约 crate 误引宿主内部路径 |
| `test` | `ubuntu-latest`（手动） | `cargo clippy --workspace --all-targets` + `cargo test --workspace --exclude zenpie-e2e`（0.x 开发期通过 `workflow_dispatch` 按需触发；三平台重型 `e2e` 与 `desktop-smoke` 需勾选 `run_e2e=true`，待稳定版阶段再恢复为默认门禁） | 拦住编译警告、单测与契约回归 |
| `check-release` | `ubuntu-latest` | 执行发版与打包脚本的 `--self-test` 回归测试（版本仲裁、Changelog 校验、Release Notes 组装、无强推主干推进、crates.io 网络重试识别与打包路径校验） | 拦住改坏发版脚本，避免等到真正发版时才暴露 |

**平台构建环境要点**：
- **Linux（`ubuntu-24.04`）**：桌面端 `gpui` 需经统一依赖脚本安装 `pkg-config`、`libfontconfig1-dev`、`libfreetype6-dev`、`fonts-dejavu-core`、`libxcb*`、`libxkbcommon*`、`libwayland-dev`、`libvulkan-dev` 与 `mesa-vulkan-drivers`；**严禁因网络层引入 `libssl-dev`**（HTTP/TLS 全走纯 Rust `rustls-graviola`）。
- **macOS**：完整 Xcode 可离线编译 Metal shader；仅装 CommandLineTools 的环境（含轻量开发机）通过 `gpui` 的 `runtime_shaders` 特性兜底构建。

### 2.3 零 C 编译分层守门（对齐 ADR-0012 与 ADR-0002）

- **核心、宿主与网关库（零豁免硬红线）**：Wasm 插件引擎定案采用 100% 纯 Rust 的 `wasmi`（ADR-0002），网络与密码学全走纯 Rust `reqwest` + `rustls-graviola`，因此 `zenpie-core`、`zenpie-host` 与 `zenpie-gateway` 在三平台均无任何 C 源码编译，`gateway-zero-c` 作业对它们强制执行 `CC=/bin/false CXX=/bin/false` 全通过，`tests/deps`（`TreeScope::CoreZeroC`）零豁免拦截。
- **可执行入口与桌面侧（受控审计白名单）**：统一入口 `zenpie` 经白名单启用 Microsoft `mimalloc`（`libmimalloc-sys`，MIT；Windows MSVC 另以零 `cc` 依赖的 `vc-ltl` 共享系统 CRT，EPL-2.0），全仓硬封禁清单（`ring`、`aws-lc-*`、`openssl-sys`、`zstd-sys`、`libz-sys`、`bzip2-sys`、`libsqlite3-sys`、`freetype-sys`）在无头入口侧（`zenpie --no-default-features`）零豁免且无图形框架；桌面侧另仅因 `gpui-kit` 图形栈按平台放行已审计来源（Linux：`freetype-sys`、`wayland-backend`；Windows：`embed-resource`、`vswhom-sys`），任何新增未审计的 `cc`/`cmake`/`bindgen` 使用者即拦截。

---

## 3. 受控发版流水线（`[release]` 触发与无强推主干推进）

```text
  PR 阶段（pull_request，合入 main 前必须全绿；约 1 分钟）
       └──▶ [轻门禁并行] context / fmt / deps / gateway-zero-c / publishable / check-release

  按需手动回归（workflow_dispatch，不阻塞 0.x 日常开发）
       ├──▶ [默认] test (ubuntu clippy + unit)
       └──▶ [run_e2e=true] e2e (3 OS + M0 perf) / desktop-smoke (3 OS)

  push main（非 bot 提交，不再重复跑 PR 检查）
       │
       └──▶ [Stage 1: release-plan]
              ├─ 扫描 before..HEAD 提交主题，无 [release] 则静默结束
              ├─ 合并远端 Git Tags + GitHub Releases 仲裁空闲版本
              ├─ 校验非空 CHANGELOG.md；需升版则改写三文件推至临时引用
              │    refs/heads/ci/release-<version>-<run_id>
              └─ 组装三段式 Release Notes，输出 sha / tag / notes
                                     │
                                     ▼
            [Stage 2: release-build & release-image]（多平台原生并行矩阵）
              ├─ 统一 checkout 同一 planned sha 并复核 Cargo.toml
              ├─ 预热 crates.io + 仅网络故障重试的 --release 编译
              ├─ 打包双产物家族（桌面套件 + 无头 zenpied）与 .sha256
              ├─ macOS 额外封装 .dmg + .dmg.sha256
              └─ release-image：amd64 / arm64 原生构建 zenpied 镜像
                 仅按摘要推送 GHCR，不挂标签
                                     │
                                     ▼
            [Stage 3: release-publish]（全部构建与镜像全绿后执行）
              ├─ 二次核对 tag == v<Cargo.toml> 且 HEAD == planned sha
              ├─ 创建 Git Tag + GitHub Release，上传全部归档与 .sha256
              └─ advance-main：无强推快进或安全重放版本提交回 main
                                     │
                                     ▼
            [Stage 3b: release-image-tags → docker-latest]
              ├─ 两个架构摘要合成多架构清单，挂 :vX.Y.Z
              └─ 仅当该 Release 是 GitHub Latest 时挂 :latest
                                     │
                                     ▼
            [Stage 4: release-cleanup]（if: always()）
              └─ 校验 ref 命名正则后删除临时引用 ci/release-<ver>-<run_id>
```

### 3.1 触发门禁与防重复发版

- **触发条件**：`github.event_name == 'push' && github.ref == 'refs/heads/main' && github.actor != 'github-actions[bot]'`。跳过 `github-actions[bot]` 可确保版本写回 `main` 后不会触发下一轮补丁发版。
- **`[release]` 标记扫描**：检查本次推送范围（`github.event.before..GITHUB_SHA`）内全部新提交的主题（包含 Squash merge 后的 PR 标题或 Merge commit 列表），**只要任一主题包含 `[release]` 即判定为合格发版推送**；不带标记的常规合并在检查全绿后安静结束。
- **防重跑误升版**：若当前 `HEAD` 已被稳定 Tag 指向，或可从已有 `chore(release): bump to X.Y.Z` 标签提交的唯一父提交追溯到当前 `HEAD`（例如人工点击 Rerun workflow），`release-plan` 直接判定 `source already released` 并跳过，绝不凭空造出新补丁号。
- **支持手工预备版本提交**：若维护者已手工提交 `chore(release): bump to X.Y.Z` 且 `vX.Y.Z` 尚未被占用且不低于现有最高稳定标签，直接复用该提交发布，不再叠加二次 bump。

### 3.2 版本仲裁（`release-plan`）与临时引用隔离

1. **已占版本并集**：同时拉取远端 Git Tags（`git ls-remote --tags origin 'refs/tags/v*'`，peeled annotated tag 优先于 tag object）与 GitHub Releases 列表（防止已删 Tag 但仍残留 Release 占名），合并为已占稳定版本集合。
2. **严格三段式语义版本**：工作区 `[workspace.package].version` 必须满足 `MAJOR.MINOR.PATCH`；若对应 `v<version>` 尚空闲则直接选用；若已占用或低于现有最高稳定标签，则从 `max(workspace, highest_tag)` 起逐次递增 `PATCH`，**`PATCH` 满 9 进位 `MINOR`（`0.4.9 → 0.5.0`；`MINOR` 不自动进位至 `1.0.0`，避免意外跨越主版本）**，直至找到首个空闲版本。
3. **原子清单改写**：需要自动升版时，脚本先在内存中完成三份文件的改写与合法性校验，全部通过后再落盘，避免半改脏树：
   - `Cargo.toml`：仅改写 `[workspace.package]` 下的 `version` 及内部工作区依赖版本号，绝不触碰第三方依赖锁定的版本。
   - `Cargo.lock`：仅改写所有工作区内部 crate 的 `version` 字段，保持外部依赖完全不动。
   - `CHANGELOG.md`：将 `## [Unreleased]` 晋升为 `## [X.Y.Z] - YYYY-MM-DD`（UTC）并更新文末对比与标签链接。
4. **临时引用隔离**：版本提交（`chore(release): bump to X.Y.Z`）先推送至临时分支 **`refs/heads/ci/release-<version>-<run_id>`** 供构建矩阵检出，**此时绝不动 `main`**；若后续编译或测试失败，`main` 历史保持零污染，临时引用由 `release-cleanup` 自动回收。

### 3.3 `CHANGELOG.md` 质量门禁与三段式 Release Notes

为落实 [PRODUCT.md](../../PRODUCT.md)「清晰的变更说明」要求，发布说明必须由人工提炼与自动化追溯组合生成：

- **非空硬门禁**：剥离 Markdown 标题、HTML 注释、链接定义与 `**Full Changelog**` 行后，目标版本区段（或待晋升的 `## [Unreleased]`）必须包含真实变更条目；空区段、仅含标题或占位文案将导致 `release-plan` 直接失败。若维护者已手写目标版本 `## [X.Y.Z]` 区段，原样保留该区段，不误吞 `## [Unreleased]` 中为下一版预留的条目。
- **三段式 Release 正文（`release-notes`）**：
  1. **人工变更摘要（置顶）**：直接取自 `CHANGELOG.md` 的该版本正文，绝不用原始 commit 主题覆盖。
  2. **合并 PR 清单（`## What's Changed`）**：调用 GitHub `POST /repos/ZenAppDev/zenpie/releases/generate-notes` 获取自上一个稳定标签以来的合并 PR 列表；API 不可用时自动降级到 `compare` 接口与 PR 详情补全。
  3. **关闭议题与完整对比（`## Fixed issues` + `**Full Changelog**`）**：通过 GraphQL `closingIssuesReferences` 与提交信息中的关闭关键字（`Closes`/`Fixes`/`Resolves #N`，过滤跨仓误匹配并按 URL 去重）列出本次修复的 Issue，并在文末附上 `<prev_tag>...<tag>` 完整代码对比链接。

### 3.4 发布构建稳健性与 crates.io 故障重试

多平台发布构建常因 CI Runner 访问 `index.crates.io` 的瞬时 DNS/TLS 抖动导致单平台失败、整次发布中止。发布构建统一由包装脚本（`cargo_release_build.sh`）执行：

- **索引预热**：构建前探测 `https://index.crates.io/config.json`（最多 5 次线性退避），提前度过瞬时 DNS 抖动。
- **错误精准分流**：构建命令 `cargo build --release --locked --target <triple>`（`RUSTFLAGS="-Dwarnings"`）失败后，剥离 ANSI 转义序列匹配瞬时网络特征（DNS 解析失败、`download of config.json failed`、`connection reset`、`SSL connect error`、crate 下载校验损坏等）：
  - **网络/下载瞬时错误**：最多重试 5 次（线性退避 `15s * attempt`）。
  - **任何 Rust 编译、类型或 Clippy 错误**：第 1 次即立刻非零退出，绝不浪费算力空转重试。
- **发布构建 Profile**：主仓 `[profile.release]` 与继承它的 `[profile.dist]` 统一启用 `opt-level = 3`、`lto = "fat"`、`codegen-units = 1`、`panic = "abort"`、`strip = "symbols"`，并附带 `cargo auditable` 依赖审计元数据，与 PR 校验阶段解耦；Windows MSVC 产物另经 `vc-ltl` 共享系统 CRT 以免独立分发 `VCRUNTIME140.dll`。

### 3.5 无强推主干推进（`advance-main`）与保护分支兼容

全部检查作业与多平台构建作业成功汇合后，`release-publish` 创建 Git Tag 与 GitHub Release（`fail_on_unmatched_files: true`，确保缺失任一产物或 `.sha256` 即中止发布），随后调用 `advance_main.py` 将版本提交写回 `main`：

1. **快进优先（Fast-Forward）**：若构建期间 `main` 未推进（`origin/main` 是 `built_sha` 祖先），直接 fast-forward 推进 `main` 至 `built_sha`。
2. **安全重放（Non-Force Replay）**：若构建期间有新 PR 合入 `main`，则在最新 `origin/main` 之上自动重放版本提交：
   - **仅允许自动解决三个版本文件**：`Cargo.toml`、`Cargo.lock`、`CHANGELOG.md`。
   - **永不降级版本**：若 `main` 已升至更高版本，保留更高版本号，仅补入本次版本的 `CHANGELOG.md` 历史区段与链接。
   - **保留新 `Unreleased` 条目**：从 `main` 当前的 `## [Unreleased]` 中剔除本次已晋升的条目，完整保留构建期间新落入 `main` 的未发布条目。
   - **越界即中止**：若涉及非版本文件冲突、冲突标记残留或非预期提交主题，立即中止报错；**全程严禁 `git push --force`**；仅对 non-fast-forward 竞态最多重试 3 次，遇分支保护拒绝不盲目重试。
3. **与分支保护规则的兼容策略**：
   - 遵循 [CONTRIBUTING.md](../../CONTRIBUTING.md)，`main` 禁止人工直推。落地时采用二选一受控配置：
     - **默认推荐**：通过受限 GitHub App / Repository Ruleset Bypass，仅允许发版工作流对 `chore(release): bump to *` 提交执行无强推快进；
     - **严格只读主干备选**：若组织策略完全禁止自动化直推 `main`，`advance-main` 退化为自动开启 `chore(release): sync main to vX.Y.Z` 的同步 PR（已发布的 Tag 与 GitHub Release 均指向不可变的 `built_sha`，不受影响）。
4. **临时引用必清理（`release-cleanup`）**：声明 `if: always()`，校验 `cleanup_ref` 严格匹配 `^ci/release-[0-9]+\.[0-9]+\.[0-9]+-[0-9]+$` 后删除远端临时分支，防止残留垃圾分支。

### 3.6 Docker 镜像发布与 `latest` 标签

无头 `zenpie` 官方镜像 `ghcr.io/zenappdev/zenpie/zenpie` 由根目录 `Dockerfile` 构建（`--profile dist --locked`，先以 `CC=/usr/bin/false` 断言 `zenpie-gateway`/`zenpie-host`/`zenpie-core` 零 C，再以 `--no-default-features` 构建启用白名单 `mimalloc` 的无头 `zenpie`，对齐 [ADR-0012](../adr/0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md) 与 [ADR-0020](../adr/0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md)），接入同一条 `[release]` 流水线：

1. **原生双架构构建（`release-image`）**：与 `release-build` 并行，在 `ubuntu-24.04`（`linux/amd64`）与 `ubuntu-24.04-arm`（`linux/arm64`）原生 Runner 上各自构建，不走 QEMU 模拟编译。镜像只按摘要推送（`push-by-digest`），**不挂任何标签**，摘要作为 Artifact 交给后续作业；`release-publish` 必须等待它成功，镜像构建失败即不发布 Release。
2. **版本标签（`release-image-tags`）**：GitHub Release 创建成功后，用 `docker buildx imagetools create` 把两个摘要合成多架构清单并挂上不可变标签 `:vX.Y.Z`。镜像标签晚于 Release 出现，失败时可单独「Re-run failed jobs」，不会重跑 `gh release create`。
3. **`latest` 跟随 GitHub Latest（`.github/workflows/docker-latest.yml`）**：`:latest` 永远指向 GitHub 上标为 **Latest** 的 Release 对应的 `:vX.Y.Z`，只重挂标签、从不重新构建。预发布（`--prerelease`）不会成为 Latest，因此不会移动 `:latest`。三种触发：
   - 发版流水线挂完版本标签后以 `workflow_call` 调用（`GITHUB_TOKEN` 创建的 Release 不会再触发 `release` 事件）；
   - 维护者在网页上把预发布转为正式版或手动「Set as the latest release」时，由 `release: [published, released, edited]` 事件触发；
   - `workflow_dispatch` 手动对齐。
   作业串行执行并每次重新读取 `GET /repos/{repo}/releases/latest`：无 Latest（404）或对应版本镜像不存在（接入本流程之前的 `<= v0.4.0`）时保持 `:latest` 不变；已指向同一摘要时直接跳过。

---

## 4. 三平台产物矩阵、打包与分阶段签名策略

主仓库全平台统一单一产物家族 `zenpie`（Asset Family），每个目标平台的归档内仅包含单个可执行文件 `zenpie[.exe]`（[ADR-0020](../adr/0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md)）：

- **macOS / Windows**：启用默认 `gui` 特性，单二进制同时支持默认 CLI/网关与 `--gui` 原生桌面工作台（打开桌面自动拉起自身 `serve`）。
- **Linux / Docker**：统一以 `--no-default-features` 构建纯无头 CLI/网关，不构建也不分发 Linux GUI 版本，零 X11/Wayland/fontconfig/Vulkan 构建与运行依赖。

### 4.1 产物命名规范与三平台矩阵

所有归档统一采用 `zenpie-v<version>-<target>.<ext>` 命名，并附同名 `.sha256` sidecar（格式：`<64位小写hex>  <filename>`），供 OTA 客户端按 `(version, os, arch)` 精确推导。

| 平台与目标三元组（Target Triple） | 发行形态 | OTA 与 CLI 归档 | 桌面首次安装包 | 备注 |
| --- | --- | --- | --- | --- |
| **macOS Apple Silicon**<br>`aarch64-apple-darwin` | GUI + CLI/网关 | `zenpie-v<ver>-aarch64-apple-darwin.tar.gz` | `zenpie-v<ver>-aarch64-apple-darwin.dmg` | `.tar.gz` 供内建 OTA 下载；`.dmg` 内含 `ZenPie.app`（`Contents/MacOS/zenpie` + `LSEnvironment.ZENPIE_GUI=1`）与 `/Applications` 软链 |
| **Windows x64**<br>`x86_64-pc-windows-msvc` | GUI + CLI/网关 | `zenpie-v<ver>-x86_64-pc-windows-msvc.zip` | 同左（双击免 UAC 自安装 / `ZENPIE_NO_INSTALL=1` 便携） | `.zip` 方便 Windows 直接解压，Rust 客户端用纯 Rust `zip`（`deflate-flate2-zlib-rs`）解压 |
| **Windows ARM64**<br>`aarch64-pc-windows-msvc` | GUI + CLI/网关 | `zenpie-v<ver>-aarch64-pc-windows-msvc.zip` | 同左 | 在 `windows-11-arm` 原生构建与测试 |
| **Linux x64**<br>`x86_64-unknown-linux-gnu` | 无头 CLI/网关（`--no-default-features`） | `zenpie-v<ver>-x86_64-unknown-linux-gnu.tar.gz` | 无（纯无头发行） | 同步构建多架构 OCI 镜像 `ghcr.io/zenappdev/zenpie/zenpie:v<ver>`（`linux/amd64` + `linux/arm64`） |
| **Linux ARM64**<br>`aarch64-unknown-linux-gnu` | 无头 CLI/网关（`--no-default-features`） | `zenpie-v<ver>-aarch64-unknown-linux-gnu.tar.gz` | 无（纯无头发行） | 无头 `zenpie` 镜像默认 `--headless` |

> **未发布目标处理**：Intel macOS（`x86_64-apple-darwin`）与 32 位系统暂不列入官方预编译矩阵；OTA 客户端检测到未发布目标时静默返回“无可用更新”，不弹出误报错误。

### 4.2 轻量打包实现与 macOS `.dmg` 封装

早期采用透明可控的原生打包脚本（替代重型黑盒打包器，降低跨平台工具链脆弱性）：

- **macOS `.dmg`（`scripts/release/make_dmg.sh`）**：
  - 生成 `ZenPie.app` 包结构（`Contents/MacOS/zenpie`、`Contents/Resources/icon.icns`、`Contents/Info.plist`）。正式版 Bundle ID 为 `com.zenappdev.zenpie`，`CFBundleExecutable = zenpie`，并通过 `LSEnvironment` 注入 `ZENPIE_GUI = 1`，同时设置 `NSHighResolutionCapable = true` 和 `LSMinimumSystemVersion = 11.0`。
  - 使用两段式 `hdiutil` 构建：按 stage 目录实际体积的 `2x + 128 MiB` 创建临时可写 HFS+ 镜像，挂载后通过 `ditto` 复制 `ZenPie.app` 与 `/Applications` 软链，卸载后转为 `UDZO`（`zlib-level=9`）最终镜像并输出 `.dmg.sha256`；退出 `trap` 安全检查挂载点，未成功 `detach` 绝不递归删除工作目录。
- **Windows / Linux / macOS 归档**：构建脚本将 `zenpie[.exe]`、`README.md`、`LICENSE` 整理到 `zenpie-v<ver>-<target>/` 后生成 `.zip` / `.tar.gz` 及 `.sha256`（Windows 归档在 `README.md` 尾部附加安装与便携模式说明）。

### 4.3 分阶段代码签名与公证策略

| 阶段 | macOS 策略 | Windows 策略 | 用户侧说明 |
| --- | --- | --- | --- |
| **阶段 1：0→1 内部打磨（M0–M2）** | `codesign --force --deep --sign -`（ad-hoc 签名），零外部密钥阻塞 | 未签名，附 `.sha256` 摘要 | 文档如实告知未公证，macOS 首次通过右键「打开」或清除 quarantine 放行 |
| **阶段 2：公开版本（`v0.1+`，配置证书 Secret 后）** | 在 `make_dmg.sh` 同一 `codesign` 节点切入 Developer ID Application + `--options runtime`（Hardened Runtime，因 `wasmi` 纯解释无 JIT，**无需申请 `com.apple.security.cs.allow-jit`**）；执行 `xcrun notarytool submit --wait` 与 `stapler staple` | 切入 Authenticode / Trusted Signing 对 `.exe` 签名 | 消除 Gatekeeper 与 SmartScreen 拦截警告 |

---

## 5. 双进程纯 Rust OTA 自更新架构

OTA 核心模块沉淀在纯 Rust 公共层（`zenpie-core` / `zenpie-x` 复用纯 Rust `reqwest`、`rustls-graviola`、`sha2`、`tar`/`flate2`、`zip` 纯 Rust 后端与 `semver`），桌面端（`zenpie-desktop`）与独立无头端（`zenpied`）共用同一套检查、校验、暂存与替换协议。

### 5.1 端到端状态机

```text
  [Idle] ──(手工/定时检查)──▶ [Checking]
                                 │
          ┌──────────────────────┼──────────────────────┐
          ▼                      ▼                      ▼
     [UpToDate]            [Available(offer)]     [Failed(brief)]
                                 │
                   (用户确认下载 / 开启自动下载)
                                 ▼
                         [Downloading(ver)]
                     流式下载 + 四重 SHA-256 校验
                                 │
                                 ▼
                         [Ready(prepared)]
                 持久落盘至 <data-dir>/update/
                 立即以 relaunch=false 装弹替换器
                                 │
             ┌───────────────────┴───────────────────┐
             ▼                                       ▼
   用户点击「立即重启更新」                  用户任意方式退出
   arm(relaunch=true) + 优雅退出            (正常关闭 / 崩溃 / 强杀)
             │                                       │
             ▼                                       ▼
   排空本地 zenpied → 双二进制事务替换      替换器等待退出 → 双二进制事务替换
   验证 SHA-256 → 自动重启新版本            验证 SHA-256（不自动拉起）
                                                     │
                                                     ▼
                                     下次启动 reconcile_pending_update()
                                     ├─ 已生效：清理暂存，弹一次性「已更新到 vX.Y.Z」
                                     └─ 未落盘（如断电/替换器被杀）：计数后重装弹（<= 3 次）
```

### 5.2 版本发现与严格安全校验（Check）

1. **查询端点与 `0.x` 预发布回退**（实现见 [`crates/zenpie-x/src/ota/mod.rs`](../../crates/zenpie-x/src/ota/mod.rs)）：
   - 先请求 `GET https://api.github.com/repos/ZenAppDev/zenpie/releases/latest`（`Accept: application/vnd.github+json`，30s 超时，走 [`crates/zenpie-x/src/proxy.rs`](../../crates/zenpie-x/src/proxy.rs) 统一代理配置 `~/.zenpie/config/network.toml` 与纯 Rust `rustls-graviola`）。
   - `OtaConfig.include_prereleases` 在 `0.x` 版本（`major == 0`）默认开启；当 `/releases/latest` 返回 `404`，或开启预发布检查且正式最新版 `<= current_version()` 时，自动回退查询 `/releases?per_page=20`（跳过 `draft` 草稿，挑选最高合法 SemVer Release）。
   - 本地检查缓存 `~/.zenpie/cache/ota-latest.json` 使用 `schema_version = 2`（记录 `is_list` 标记），自动失效旧版 `not_found: true` 缓存，避免持续误判无更新。
2. **HTTP 状态语义**：
   - 仅当最终无可用 Release（含回退列表为空）时返回 `Ok(None)`，静默保持当前版本。
   - 其他非 `2xx`（如 `403` 限流、`5xx` 服务端故障）→ 返回 `Err(brief)`（截断首行 `<= 160` 字符防撑爆界面提示），**绝不伪报“已是最新版本”**。
3. **版本门禁优先于资产查找**：
   - 先用 `semver::Version` 比较 `tag > current_version()`；非合法 SemVer 或不高于当前版本直接 `Ok(None)`（避免当前版本恰缺某个归档时向已是最新版本的用户误报错误）。
   - 版本更新时再按 `(family, OS, ARCH)` 精确查找唯一匹配资产名（明确排除 `.sha256` sidecar）：
     - 未发布目标平台 → `Ok(None)` 静默跳过。
     - 已发布目标平台但 Release 缺少对应归档 → 返回 `Err`，及时暴露损坏的发版任务。
4. **下载 URL 绝对白名单**：
   - 强制校验 `asset.browser_download_url == "https://github.com/ZenAppDev/zenpie/releases/download/<tag>/<expected_name>"`，且拒绝包含 `?`、`#`、`\`、`%`、空路径段、`.` 或 `..` 的任何 URL。
   - `checksum_url` 固定拼接为 `<asset_url>.sha256`，不信任响应体里任何额外外链。

### 5.3 流式下载、四重 SHA-256 校验与安全解压（Download & Verify）

- **逐块空闲超时与背压写盘**：对响应头及相邻字节块采用 `30s` 空闲上限（`DOWNLOAD_IDLE`），不设整包固定墙钟超时（避免慢速网络下载较大桌面套件时误判超时）；网络流经有界异步通道（容量 `32`）送入 `spawn_blocking` 缓冲写盘，既不阻塞异步运行时，也能在慢盘场景自然反压而不撑爆内存。
- **体积硬上限**：单归档上限 `256 MiB`，`.sha256` sidecar 上限 `64 KiB`，单个解压可执行文件上限 `256 MiB`。
- **安全解压守门（复用纯 Rust 归档库）**：
  - 拒绝任何含 `\`、`:`（防 Windows 盘符注入）、`..`、绝对路径或符号链接的归档条目。
  - **精确文件名白名单**：全平台统一 `AssetFamily::Zenpie`，仅提取 `zenpie[.exe]`，绝不提取归档内其他任意可执行文件。
  - **防压缩炸弹**：按**实际流式解压写入的字节数**强制校验上限，不轻信压缩头声明的 `size()`。
- **四重流式 SHA-256 校验链**（64 KiB 分块流式哈希，零整包内存驻留）：
  1. 校验 `.sha256` sidecar 格式（严格 64 位十六进制）并与下载归档的流式 SHA-256 比对。
  2. 解压完成后立即计算每个目标二进制的 SHA-256 并记录到待安装清单。
  3. 搬运至持久化暂存目录及同目录 `.incoming` 副本后再次校验 SHA-256。
  4. 原子替换完成后由替换器复核目标可执行文件 SHA-256，不匹配立刻从 `.zenpie-previous` 回滚。

### 5.4 持久化暂存与启动崩溃对账（`<data-dir>/update/`）

下载与校验在系统临时目录 `zenpie-update-<pid>-<version>/` 中进行，全部通过后搬运至 [01-architecture.md §2.2](01-architecture.md) 定义的平台标准数据目录 `<data-dir>/update/`，保证跨越崩溃与重启不丢失：

```text
<data-dir>/update/
├── zenpie.pending             # 经 .moving 拷贝 + SHA-256 复验 + 原子 rename 落盘（Windows 为 zenpie.exe.pending）
├── attempts                   # 启动自动应用重试计数（新包落盘时重置为 0）
└── manifest.json              # 最后写入作为原子提交标记（version + 二进制 sha256 + relaunch_args）
```

> **写入顺序语义**：`manifest.json` 必须最后原子写入；若进程在落盘中途崩溃，缺少提交标记的不完整暂存会在下次启动被直接清扫，不会触发损坏安装。

**启动对账（`reconcile_pending_update`）**返回三种确定状态：

| 状态 | 触发条件 | 宿主行为 |
| --- | --- | --- |
| `PendingUpdate::Applied(ver)` | `manifest.version == current_version()` | 清理暂存文件与已退出的旧辅助文件；UI 加载完成后弹出一次性通知「已更新到 vX.Y.Z」，绝不静默更新 |
| `PendingUpdate::Armed(ver)` | `manifest.version > current_version()` 且各 `.pending` 文件 SHA-256 校验通过、且 `attempts < 3` | **先将 `attempts + 1` 落盘**（写入失败则保持应用正常打开，杜绝无限重启死循环），随后重新装弹平台替换器（`relaunch = true`）并退出交由新版本拉起 |
| `PendingUpdate::None` | 无暂存、暂存已过时、哈希损坏或连续失败达上限（`MAX_PENDING_ATTEMPTS = 3`） | 清理损坏/过时/超限暂存，保证应用永远可正常打开 |

### 5.5 三平台原子替换与双进程协同

#### 1. 双进程协同事务（`zenpie-desktop` + `zenpied`）

ZenPie 桌面端通过 `daemonctl` 托管本机 `zenpied`，升级必须保证两者同步切换、不留半升级分裂态：

1. **优雅排空本机 `zenpied`**：桌面端在触发重启更新（或退出钩子）时，先经平台安全 IPC 向托管的本地 `zenpied` 发送 `stop` 排空指令（等待在途请求与插件状态安全落盘，带超时兜底），释放 `zenpied` 进程句柄与 Windows 文件锁。
2. **整组验证与原子替换**：替换器按「全部源文件哈希校验 → 全部拷贝至目标同目录 `.zenpie-incoming` 并校验 → 逐个备份至 `.zenpie-previous` → 逐个原子 `rename` 到位 → 全部复验目标哈希」执行；**任一文件替换或校验失败，立即按备份整组回滚**，恢复至升级前一致版本。
3. **清理与重拉起**：全部校验通过后删除 `.zenpie-previous`（避免旧二进制堆积）；若 `relaunch = true` 则重新启动 `zenpie-desktop`，由其 `daemonctl` 拉起新版本 `zenpied`。升级过程**绝不触碰任何本地 Agent 配置文件**；`wasmi` 字节码仅驻留内存，重启后直接重新解析已装 `plugin.wasm`，无跨版本磁盘 AOT 缓存失效问题（见 [03-plugin-abi.md §3](03-plugin-abi.md)）。

#### 2. Windows 平台替换器（Self-Copy Detached Helper）

Windows 运行中的 `.exe` 处于文件锁状态，且批处理脚本存在路径转义与锁定竞态隐患，因此采用**可执行文件自拷贝脱离辅助进程**：

- **自拷贝与进程脱离**：将当前运行中的主程序复制到 `<data-dir>/update/zenpie-update-helper-<pid>-<ns>-<seq>.exe`（每次装弹带单调序号唯一文件名，防止 Windows 粗粒度时钟同纳秒碰撞或与兄弟替换器覆写冲突），装弹及重拉起前先经 `SetHandleInformation` 清除自身标准句柄的 `HANDLE_FLAG_INHERIT`（防止脱离 helper 或重拉起的长驻 `zenpied` 继承调用方 `stdout`/`stderr` 管道导致 CLI/脚本挂起），以 `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB` 启动（遇 `ERROR_ACCESS_DENIED (5)` 时自动回退去掉 `CREATE_BREAKAWAY_FROM_JOB`），以独立原生 `OsStr` `argv` 传递 `--zenpie-apply-update --manifest <path> --wait-pid <pid> [--relaunch]`（无 `%`、空格、Unicode 或 shell 注入风险）。
- **抗 PID 复用的等待机制**：通过继承只读 `stdin` 匿名管道阻塞等待至 EOF（父进程退出、崩溃或强杀时内核立即关闭写端，零 CPU、零 `unsafe`、无长时间轮询导致的 PID 复用竞态），EOF 后再以 `tasklist` 精确校验 CSV PID 列确认宿主进程收尾退出，避免 Windows 尚未释放 `.exe` 映像锁或单实例命名管道就抢先替换与重拉起。
- **跨进程排他锁（`<exe>.zenpie-update-lock`）与替换器取消**：用户点击「立即重启更新」或新版覆盖旧暂存时先终止旧后台 helper 并删除其副本（避免提前关管道误触发与磁盘冗余），并发替换器竞争同一持久化 OS 文件锁（**锁文件永不 unlink**），获得锁后先检查目标文件 SHA-256 是否已等于目标值以实现幂等。
- **同盘替换、锁定备份退化与杀软容忍**：先带重试复制到目标同目录 `.zenpie-incoming`（解决跨盘符 `rename` 跨卷失败与 Windows Defender 瞬时占用），遇 `PermissionDenied` / `SHARING_VIOLATION (32)` / `LOCK_VIOLATION (33)` 最多重试 30 次；若历史 `.zenpie-previous` 仍被旧进程映像锁定则自动退化为唯一后缀 `.zenpie-previous.<stamp>` 避免阻塞更新；替换校验通过后重试删除备份（首启同步清扫全部 `.zenpie-previous*`、`.zenpie-incoming` 与短促重试清扫刚退出的 `zenpie-update-helper-*`），失败时写 `<data-dir>/update/last-apply-error.txt` 便于 GUI 子系统排障；GUI 进程未设代理环境变量时静默读取 Windows 系统代理注册表（`ProxyEnable`/`ProxyServer`/`ProxyOverride`）。
- **重拉起参数透传（`relaunch_args`）**：`manifest.json` 记录 `relaunch_args`：桌面模式更新器显式写入 `["--gui"]`，独立无头 `zenpie update apply` 自动透传 `serve` 及 `--home` / 监听地址等原参数，确保重拉起后恢复原模式；单二进制替换前通过 IPC `status` 获取网关 PID 并等待进程完全退出，避免 Windows 映像锁死。

#### 3. macOS 与 Linux（Unix）平台替换器

- **严格单引号转义的脱离脚本**：在 `<data-dir>/update/update-<pid>-<ns>.sh` 生成 `/bin/sh` 脚本，所有路径与预期 SHA-256 在静态模板展开后以单引号包裹注入（`$`、`` ` ``、`"` 保持绝对字面量），哈希工具自动选用 `shasum -a 256`（macOS 原生）或回退 `sha256sum`（Linux）。
- **新 inode 原子替换（Apple Silicon 关键防线）**：先 `cp -p` 保留可执行权限备份至 `.zenpie-previous`，再拷贝至同文件系统临时文件并执行原子 `mv -f` 替换（**macOS Apple Silicon 严禁原地覆写已 mmap 的二进制页，否则内核代码签名页失效直接触发 `SIGKILL`/`SIGBUS`**）；复验目标 SHA-256 失败即 `mv -f .previous` 回滚；成功后 `chmod +x`、删除备份与脚本自身，按 `relaunch` 决定是否 `nohup` 重启。
- **macOS `.app` 元数据与只读安装降级**：若当前运行于 `ZenPie.app/Contents/MacOS/` 内，同步更新 `Contents/Info.plist` 的 `CFBundleShortVersionString` / `CFBundleVersion`（公证/签名包则按整体 `.app` 同目录新 inode 原子换包，避免破坏整包代码签名）；若检测到安装目录不可写（如直接从只读挂载的 `.dmg` 启动或系统受保护路径 `/usr/bin`），不尝试提权，直接清晰提示用户移至可写路径或手动下载安装。

#### 4. 启动初始化严格顺序与并发防竞态

主程序 `main()` 必须严格按以下顺序执行，杜绝多实例与替换器互相误删文件：

1. **辅助模式拦截**：优先解析 `--zenpie-apply-update`，命中即执行替换器逻辑并直接 `exit(code)`，绝不触碰自安装、单实例锁或清理函数。
2. **早退查询参数与滚动日志初始化**：处理 `--version` / `--help`（Windows `windows_subsystem = "windows"` 场景按需 `AttachConsole(ATTACH_PARENT_PROCESS)` 输出至父终端），随后初始化 `~/.zenpie/logs/zenpie-gui.YYYY-MM-DD.log`（或网关模式 `zenpie-gateway.YYYY-MM-DD.log`）按日滚动日志（[`crates/zenpie-x/src/logging.rs`](../../crates/zenpie-x/src/logging.rs)）。
3. **Windows 自安装落盘（仅发布版非便携 GUI 启动）**：在单实例锁之前执行 `zenpie_desktop::win_install`（[`crates/zenpie-desktop/src/win_install.rs`](../../crates/zenpie-desktop/src/win_install.rs)）；若从 `~/.zenpie/bin/` 之外启动，原子安装单一 `zenpie.exe` 并携带 `--gui` 脱离重拉起后直接退出。
4. **抢占单实例锁**：通过 [01-architecture.md §2.2](01-architecture.md) 的 Unix Domain Socket / Named Pipe 声明单实例归属；若已有实例运行则发送聚焦指令唤醒主窗口（Windows 先调用 `AllowSetForegroundWindow`）并退出，防止第二个进程误删活跃实例正在下载的临时目录。
5. **安全清扫残留**：
   - `cleanup_stale_stages()`：扫描系统临时目录的 `zenpie-update-<pid>-*`，仅在确认 `<pid>` 非当前进程且 OS 探活已退出（Unix `kill(pid, 0)` / Windows `WaitForSingleObject(0)`）后才删除。
   - `cleanup_previous_binary()`：Windows 先对 `<exe>.zenpie-update-lock` 执行非阻塞 `try_lock`，锁被占用（说明替换器正在运行）立即跳过，绝不阻塞启动或误删活跃替换器的 `.incoming`/`.previous`。
6. **启动对账**：执行 `reconcile_pending_update()`；返回 `Armed` 时立即退出交由新版本拉起，返回 `Applied(ver)` 时记录待展示的一次性升级通知。
7. **正常启动 UI 与 `daemonctl`**（传入 `--minimized` 时拉起本地 `zenpied` 但保持主窗口隐藏，等待托盘或单实例唤醒）。

#### 5. 开发环境、包管理器豁免与 Windows `~/.zenpie/bin/` 自安装

- **自动豁免（Opt-Out）**：`cfg!(debug_assertions)`（本地 `cargo run`）、`--demo`、`--exit-after-ms`、环境变量 `ZENPIE_NO_UPDATE=1` / `ZENPIE_NO_INSTALL=1`、容器环境镜像以及未来 Homebrew / Scoop / Nix / AUR 打包编译开关一律跳过自更新或自搬移，避免覆写开发产物或与系统包管理器冲突。
- **Windows 免 UAC 自安装（[ADR-0019](../adr/0019-Remove-built-in-hubs-and-yellow-pages-fetchers-w.md)、[ADR-0020](../adr/0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md)）**：发布版 `zenpie.exe`（由 [`crates/zenpie/build.rs`](../../crates/zenpie/build.rs) 嵌入 `1 ICON` 品牌 PE 图标）首次以 GUI 模式从 `~/.zenpie/bin/` 之外启动时，自动以临时文件 + 原子重命名将自身安装至 **`~/.zenpie/bin/zenpie.exe`**（`%USERPROFILE%\.zenpie\bin\`，遵循 `ZENPIE_HOME`），通过纯 Rust Win32 COM（`IShellLinkW` + `IPersistFile` + `SHGetKnownFolderPath`，零 `cc`、零 PowerShell）创建桌面与开始菜单 `ZenPie.lnk` 快捷方式（携带 `--gui`）；若已开启登录自启则同步目标路径并携带 `--gui --minimized`，随后以 `ZENPIE_RELAUNCHED=1` 携带 `--gui` 脱离重拉起。设置 `ZENPIE_NO_INSTALL=1` 可完全以纯便携模式原地运行；macOS 通过 `.dmg` 拖入 `/Applications`，Linux 保持用户所在目录，不做强制搬移。

### 5.6 桌面端交互与无头 `zenpied` 更新入口

- **桌面端界面契约（对齐 [02-layout.md](02-layout.md) 与 [PRODUCT.md](../../PRODUCT.md)）**：
  - **顶栏按需提示**：无更新时顶栏右侧保持完全留白；发现新版本或下载就绪后，仅展示单行素净文字链接（`更新可用` / `重启以更新`），不做弹窗打扰或营销卡片。
  - **设置页（`FormSettings`）可控开关**：
    - `启动与每日检查更新`：可一键开关；仅发只读 HTTPS 请求，无任何遥测。
    - `自动后台下载已校验更新包`：遵循「默认不越界」原则，明确说明并允许用户自主开启；关闭时仅提示新版本与变更摘要链接，点击「下载更新」后才拉取二进制。
    - **手动检查防重入**：处于 `Downloading` 或 `Ready` 状态时再次点击「检查更新」，直接打开当前更新详情面板而不重复开启并发下载。
- **无头 / 远端 `zenpie` 更新**：
  - **本机 / Linux 服务器二进制**：提供 `zenpie update check [--json]` 与 `zenpie update apply [--yes]`，复用同一套 URL 白名单 + 四重 SHA-256 校验 + 平台替换器；配合 `systemd --user` / `LaunchAgent` 优雅停服替换重启。
  - **Docker 远端部署**：官方镜像默认注入 `ZENPIE_NO_UPDATE=1` 禁用容器内二进制自覆盖，升级通过拉取新版不可变镜像标签（`ghcr.io/zenappdev/zenpie/zenpie:vX.Y.Z`）重建容器完成，挂载数据卷保持配置与插件零丢失。

---

## 6. 多仓库与多形态产物发版协同

ZenPie 的微内核与插件物理分离，三类产物各自独立演进、清晰解耦：

| 发布对象 | 维护仓库 | 版本与标签规则 | 分发渠道与校验 | 升级方式 |
| --- | --- | --- | --- | --- |
| **微内核运行时**<br>（`zenpie-desktop` + `zenpied`） | `ZenAppDev/zenpie` | 工作区统一 SemVer，Tag `vX.Y.Z` | GitHub Releases（归档 + `.dmg` + `.sha256`）+ GHCR 镜像 | 内建纯 Rust OTA / `zenpied update` / Docker tag |
| **5 个公开契约 Crate**<br>（`zenpie-decl`、`zenpie-abi`、`zenpie-api`、`zenpie-plugin`、`zenpie-plugin-test`） | `ZenAppDev/zenpie` | 遵循 [03-plugin-abi.md §8.1](03-plugin-abi.md) 三维版本演进，自 `1.0.0` 起 crate 版本独立于宿主工作区版本（宿主 `[release]` 只改写与工作区同版本的内部 crate），独立于桌面端 UI 补丁发版（如 `sdk-vX.Y.Z`） | crates.io（PR 期由 `contract-package` 强制守护独立打包） | 插件作者按 SemVer 升级依赖；微内核补丁发布不迫使插件重编 |
| **官方与社区插件**<br>（`core/`、`providers/`、`agents/` 等） | `ZenAppDev/zenpie-plugins` 与任意社区仓库 | 单插件独立 SemVer，Tag `<plugin-id>-v<ver>` | GitHub Releases `.zenpie-plugin`（纯 Rust `tar`+`flate2`）+ `registry.json`（含 `revision`、`sha256`、`abi_version`、`min_host_version`） | 基于 `registry.json` 索引自发现与权限 Diff 热更新（[ADR-0013](../adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)） |

> **插件仓 CI 流水线要点**：每个插件变更时自动编译 Core Wasm（`wasm32-unknown-unknown`，及按需 `rust-dylib`）→ 运行 `zenpie-plugin-test` 一致性测试套件（覆盖 `dump_decl` 契约、权限越界拒绝、独占基数冲突）→ 使用 `zenpied plugins pack` 打包 `.zenpie-plugin` 并计算确定性 SHA-256 → 发布对应 Release 资产并自动重建校验 `registry.json`（详见 [ADR-0013](../adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)）。

---

## 7. 发布节奏与分期落地计划

与 [PRODUCT.md](../../PRODUCT.md) 发布节奏及 [01-architecture.md §10](01-architecture.md) 里程碑一一对应：

| 阶段 | CI/CD 与发版交付 | OTA 与签名交付 | 验收标准 |
| --- | --- | --- | --- |
| **M0–M1 早期内部打磨** | 落地全平台检查矩阵、`deps-guard` / `gateway-zero-c`（含 `wasmi` 全通过）、`contract-package`、`check-release` 与 `[release]` 四段流水线 | 跑通三平台归档 + macOS ad-hoc `.dmg` + 纯 Rust OTA 下载/四重校验/替换器单元测试与内部冒烟 | PR 全平台零警告；`[release]` 干跑与真发版全通；脚本 `--self-test` 全绿；不对外推广 |
| **M2 / `v0.1` 首个公开版本** | 正式对外发布三平台桌面套件、`zenpied` 二进制与多架构 Docker 镜像；`ZenAppDev/zenpie-plugins` 同步发布首批核心与 6 家 Agent 插件 | 双进程协调排空替换、启动崩溃对账（3 次熔断）、设置页更新控制全通；具备证书后切入 Developer ID 公证与 Authenticode 签名 | 三平台实机完成 `v0.1.x -> v0.1.y` 在线 OTA 升级，本地 Agent 配置与凭据零损坏 |
| **M3 稳定生态** | `zenpie-decl` / `zenpie-abi` / `zenpie-api` / `zenpie-plugin` / `zenpie-plugin-test` 定版 `1.0`（宿主 v0.3.0 已完成契约冻结与 `cargo package` 校验；发布 crates.io 待配置发布凭据） | 按需增补 Linux `.AppImage`/`.deb` 及包管理器配方（Homebrew / Scoop / AUR，编译期关闭内建 OTA） | 社区插件独立发版与宿主 OTA 跨版本兼容全绿 |

---

## 8. 风险与验证矩阵

| 风险 | 对策与自动化验证方式 |
| --- | --- |
| **macOS 公证（Hardened Runtime）与 Apple Silicon 代码签名失效** | 阶段 1 用 ad-hoc 签名并明确文档提示；阶段 2 切入 Developer ID + 公证（因 `wasmi` 无 JIT 无需 `allow-jit`）；OTA 强制走同文件系统新 inode 原子 `mv`，绝不原地写已映射代码页 |
| **Windows 进程锁、PID 复用、双替换器竞态与杀软瞬时占用** | 脱离自拷贝 helper 用 `OpenProcess` + `WaitForSingleObject` 避免 PID 复用；持久化 `.zenpie-update-lock` 串行化并发替换器并做幂等校验；`.incoming`/`.previous` 回滚与重试清理；单元测试覆盖锁竞争与中断清理 |
| **构建期间 `main` 前进导致版本冲突或分支保护阻断** | 版本提交隔离在临时引用 `ci/release-<ver>-<run_id>`；`advance_main.py` 仅在三份版本文件内安全重放、保留新 `Unreleased` 条目且绝不强推；失败时 `release-cleanup` 必删临时引用；PR 期 `check-release` 跑真实本地裸仓 git 回归测试 |
| **恶意归档（路径穿越 / 压缩炸弹 / URL 篡改）与无限重启循环** | 强制 Release 下载 URL 精确前缀与字符白名单；四重流式 SHA-256 校验；解压按实际写入字节限流并拒绝 `..`/盘符/符号链接/非白名单文件名；启动重装弹先递增 `attempts` 并在 `MAX_PENDING_ATTEMPTS = 3` 熔断丢弃 |
| **crates.io 瞬时网络抖动中断多平台发版** | `cargo_release_build.sh` 预热索引并仅对网络/下载错误最多重试 5 次，真实编译错误第 1 次立败；自带 `--self-test` 纳入 `check-release` |
| **双进程半升级导致桌面端与本地 `zenpied` 协议失配** | 桌面套件打包锁定同版本双二进制；替换前 `daemonctl` 优雅排空停止 `zenpied`，两文件整组校验、原子替换并在单侧失败时整组回滚 |
