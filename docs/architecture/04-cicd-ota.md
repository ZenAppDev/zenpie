# ZenPie CI/CD 发版流水线与单二进制 OTA 自更新规范

> 状态：统一单二进制 `zenpie` 发行矩阵与 OTA（[ADR-0020](../adr/0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md)、[ADR-0021](../adr/0021-Use-CPUI-with-zero-C-guard.md)）。
> 配套文档：[01-architecture.md](01-architecture.md)、[03-plugin-abi.md](03-plugin-abi.md)、[06-e2e-testing.md](06-e2e-testing.md)、[11-persistence-and-caching.md](11-persistence-and-caching.md)、[ADR-0013](../adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)。

---

## 1. 核心发版红线

1. **人工克制发版**：常规 Pull Request 仅执行质量门禁，绝不自动发版；正式版仅在合入 `main` 的非 bot 推送包含 `[release]` 或在 `main` 上手动触发 `workflow_dispatch`（`release_mode=stable`）时发布；`-rc.N` 预发布可在任意本仓分支通过给同仓 PR 贴 `release:rc` 标签（需维护者写权限，发版结束后自动移除标签）或在任意分支手动触发 `workflow_dispatch`（`release_mode=rc`）构建发布，且均须通过 `CHANGELOG.md` 非空门禁。
2. **单提交真源**：同一次发布的 macOS、Windows 原生归档与 Linux 多架构 Docker 镜像全部从同一个已锁定版本的提交构建。
3. **纯 Rust 零 C 更新链路**：OTA 检查、流式下载、四重 SHA-256 校验与 `.tar.gz`/`.zip` 解压全部复用工作区纯 Rust 组件，不引入原生解压或 TLS C 库。
4. **默认不越界与零遥测**：OTA 仅向公开 GitHub Releases API 发起只读 HTTPS 请求，不携带任何机器指纹；安装重启经用户确认或退出时执行，绝不触碰本机 AI 工具配置文件。

---

## 2. CI 质量门禁（`.github/workflows/ci.yml` & `harness.yml`）

- **`pull_request`（快速常驻门禁）**：
  - `harness.yml`：PR 标题 Conventional Commits 校验 + `npm run context:test` + `npm run context:check`（`docstrata check` 与 `scripts/context-lint.mjs`）。
  - `fmt`：`cargo fmt --all --check`。
  - `deps`：`cargo deny check bans licenses sources` + `cargo test -p zenpie-deps-guard`（架构分层、文件卫生与零 C 依赖审计）。
  - `gateway-zero-c`：`CC=/bin/false CXX=/bin/false cargo build -p zenpie-gateway -p zenpie-host -p zenpie-core`，零豁免验证核心、宿主与网关库真·零 C 编译。
  - `publishable`：`cargo package` 验证 4 个公开契约 crate（`zenpie-decl`、`zenpie-abi`、`zenpie-api`、`zenpie-plugin`）。
  - `check-release`：运行 [`tests/e2e/release_pipeline.py`](../../tests/e2e/release_pipeline.py) 覆盖 [`scripts/release/`](../../scripts/release/) 全部发版脚本的 `--self-test`。
- **`workflow_dispatch`（按需回归或手动发版）**：默认 `release_mode=none` 时运行 `cargo clippy --workspace --all-targets` 与工作区单测（`test` 作业），勾选 `run_e2e=true` 时额外执行三平台 `zenpie-e2e`、性能基准冒烟与 `desktop-smoke`；选择 `release_mode=rc`（任意本仓分支）或 `release_mode=stable`（仅限 `main`）时直接进入 `release-plan` 发版流程。
- **`pull_request`（`labeled` = `release:rc`）**：仅对本仓分支 PR 生效并校验操作者写权限，从 PR 当前分支 `HEAD` 构建并发布 `-rc.N` 预发布，结束后在 PR 回复发布链接并自动移除 `release:rc` 标签。
- **`push`（`main` 串行发版）**：设置 `cancel-in-progress: false` 防止并发发版冲突，直接进入 `release-plan`。

---

## 3. 受控正式版与分支 `-rc.N` 预发布流水线

发版编排脚本位于 [`scripts/release/release_plan.py`](../../scripts/release/release_plan.py)、[`scripts/release/cargo_release_build.py`](../../scripts/release/cargo_release_build.py)、[`scripts/release/package.py`](../../scripts/release/package.py)、[`scripts/release/verify_assets.py`](../../scripts/release/verify_assets.py) 与 [`scripts/release/advance_main.py`](../../scripts/release/advance_main.py)：

```text
正式版：push main (含 [release]) / workflow_dispatch (main, release_mode=stable)
预发布：同仓 PR 贴 `release:rc` 标签 / workflow_dispatch (任意本仓分支, release_mode=rc)
  └──▶ Stage 1: release-plan
         ├─ 校验分支与写权限（正式版锁死 main；PR RC 仅限同仓且校验操作者写权限）
         ├─ 合并远端 Git Tags + GitHub Releases 仲裁空闲正式基线 SemVer（不自动跨越 1.0.0）
         ├─ RC 模式为目标基线分配下一个空闲 `-rc.N`（N >= 1），从当前分支 HEAD 构版
         ├─ 校验非空 CHANGELOG.md，统一改写全部工作区内部 crate 版本
         └─ 推送版本提交至临时引用 refs/heads/ci/release-<ver>-<run_id>（不动当前分支与 main）
                │
                ▼
       Stage 2: release-build (macOS + Windows) & release-image (Linux amd64 + arm64)
         ├─ cargo_release_build.py 预热 crates.io，仅对瞬时网络抖动重试，编译错误立败
         ├─ 打包 macOS (.tar.gz + .dmg) 与 Windows x64/ARM64 (.zip) 单一 zenpie 归档及 .sha256
         └─ 原生 Runner 构建 linux/amd64 与 linux/arm64 镜像，仅按摘要推送 GHCR
                │
                ▼
       Stage 3: release-publish ──▶ release-image-tags ──▶ docker-latest.yml (仅正式版)
         ├─ 全部产物与镜像就绪后创建 annotated Git Tag 与 GitHub Release（RC 附带 --prerelease）
         ├─ 正式版通过 advance_main.py 无强推写回 main；RC 跳过回写并在 PR 下评论发布链接
         └─ 合成多架构镜像清单挂 ghcr.io/zenappdev/zenpie:v<ver>（仅正式版同步更新 :latest）
                │
                ▼
       Stage 4: release-cleanup (if: always())
         └─ 删除临时引用 ci/release-<ver>-<run_id> 并移除 PR 的一次性 release:rc 标签
```

### Docker 多架构镜像（`ghcr.io/zenappdev/zenpie`）

官方镜像由根目录 [`Dockerfile`](../../Dockerfile) 构建（先以 `CC=/bin/false` 断言 `zenpie-gateway` / `zenpie-host` / `zenpie-core` 零 C，再以 `--profile dist --no-default-features` 构建启用 `mimalloc` 的无头 `zenpie`）：

- **双架构原生构建**：在 `ubuntu-24.04`（`linux/amd64`）与 `ubuntu-24.04-arm`（`linux/arm64`）原生 Runner 并行构建，不走 QEMU 模拟。
- **不可变版本标签与 `:latest` 对齐**：Release 发布成功后由 `release-image-tags` 合成双架构清单并挂 `:vX.Y.Z` 或 `:vX.Y.Z-rc.N`；仅正式版触发 [`.github/workflows/docker-latest.yml`](../../.github/workflows/docker-latest.yml) 将 `:latest` 对齐到 GitHub 当前 **Latest** Release 对应的镜像摘要（只重挂标签，不重新编译，预发布绝不改写 `:latest`）。

---

## 4. 发行产物矩阵与分阶段签名

ZenPie 按平台定位分发对应形态（[ADR-0020](../adr/0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md)）：**macOS 与 Windows 分发统一原生 `zenpie` 归档（含桌面 `--gui` 与 CLI/后台服务），Linux 仅分发官方多架构 Docker 镜像（不发布原生 Linux `.tar.gz` 二进制包）**。

| 平台与目标 | 发行形态 | 发布产物 | 启动与升级方式 |
| --- | --- | --- | --- |
| **macOS Apple Silicon**<br>`aarch64-apple-darwin` | 桌面 GUI + CLI/服务 | `zenpie-v<ver>-aarch64-apple-darwin.dmg`<br>`zenpie-v<ver>-aarch64-apple-darwin.tar.gz`（各附 `.sha256`） | 首次安装拖入 `ZenPie.app`（[`scripts/release/make_dmg.sh`](../../scripts/release/make_dmg.sh) 注入 `ZENPIE_GUI=1`）；内建 OTA 拉取 `.tar.gz` |
| **Windows x64**<br>`x86_64-pc-windows-msvc` | 桌面 GUI + CLI/服务 | `zenpie-v<ver>-x86_64-pc-windows-msvc.zip`（附 `.sha256`） | 双击免 UAC 自安装至 `%USERPROFILE%\.zenpie\bin\zenpie.exe` 并建 `--gui` 快捷方式（`ZENPIE_NO_INSTALL=1` 便携）；内建 OTA 拉取 `.zip` |
| **Windows ARM64**<br>`aarch64-pc-windows-msvc` | 桌面 GUI + CLI/服务 | `zenpie-v<ver>-aarch64-pc-windows-msvc.zip`（附 `.sha256`） | 同上（`windows-11-arm` 原生构建） |
| **Linux（x64 / ARM64）**<br>`linux/amd64` + `linux/arm64` | 无头远程服务器（`--no-default-features`） | `ghcr.io/zenappdev/zenpie:v<ver>`<br>`ghcr.io/zenappdev/zenpie:latest` | `docker compose pull` / 拉取新版镜像重建容器（容器内默认 `ZENPIE_NO_UPDATE=1` 禁用二进制自覆盖，挂载 `/data` 卷保留配置与密钥） |

- **分阶段代码签名**：未配置外部证书 Secret 时，macOS 采用 `codesign --sign -` ad-hoc 签名、Windows 依赖四重 `.sha256` 校验；配置证书后，`make_dmg.sh` 同一节点无缝切入 Developer ID Hardened Runtime 公证（`wasmi` 无 JIT，无需申请 `com.apple.security.cs.allow-jit`），Windows 切入 Authenticode 签名。

---

## 5. 单二进制纯 Rust OTA 自更新架构

实现真源位于 [`crates/zenpie-x/src/ota/`](../../crates/zenpie-x/src/ota/) 与 [`crates/zenpie-desktop/src/updater.rs`](../../crates/zenpie-desktop/src/updater.rs)。

### 5.1 检查、四重 SHA-256 校验与持久化暂存

1. **版本发现、通道隔离与 URL 白名单**：支持 `UpdateChannel::Stable`（默认，无论 `0.x` 还是 `1.x` 均只请求 `GET https://api.github.com/repos/ZenAppDev/zenpie/releases/latest` 且过滤一切预发布版本）与 `UpdateChannel::Prerelease`（请求 `/releases?per_page=20` 并在正式版与 `-rc.N` 预发布版中选择最高版本）。版本号按 SemVer 2.0 预发布规则比较（如 `0.0.4-rc.1 < 0.0.4-rc.2 < 0.0.4`），支持 `~/.zenpie/config/network.toml` 代理与按通道隔离的 6 小时 `ETag` 缓存 `~/.zenpie/cache/ota-latest.json`。桌面端在「设置 → 通用 → 软件更新」提供「接收预发布测试版」开关，CLI 通过 `zenpie update check|apply --channel|--prerelease` 覆盖。仅当 `tag > current_version()` 时按当前 `(OS, ARCH)` 匹配唯一归档，强制核验下载前缀 `https://github.com/ZenAppDev/zenpie/releases/download/<tag>/<expected_name>`（拒绝查询串、转义与 `..`）。未在原生归档矩阵内的平台（如 Intel macOS 或 Linux）静默返回无可用更新。
2. **安全解压与四重流式 SHA-256**：单包与解压后可执行文件上限均为 `256 MiB`（按实际写出字节数限流防压缩炸弹），仅提取 `zenpie` / `zenpie.exe`；依次在「下载归档比对 `.sha256` → 解压完成 → 写入 `<data-dir>/update/zenpie[.exe].pending` → 替换落盘后」执行四次 64 KiB 分块流式校验，任一步不匹配立即中止并从 `.zenpie-previous` 回滚。
3. **原子提交标记与 3 次熔断对账**：`<data-dir>/update/manifest.json`（含 `version`、`sha256`、`relaunch_args`）固定最后原子写入。启动对账 `reconcile_pending_update()` 检测到已生效时清理暂存并展示一次性更新完成轻提示；检测到待应用且 `attempts < 3` 时**先落盘递增 `attempts`** 再装弹替换，连续失败满 3 次自动丢弃损坏暂存，杜绝无限重启死循环。

### 5.2 单二进制双进程协同替换（桌面 `--gui` + 本地 `serve`）

桌面端与本地后台服务共用同一份 `zenpie[.exe]` 映像，替换前必须先释放双进程文件锁：

1. **排空停止本地服务并等待 PID 退出**：触发「全部退出」或更新重启时，先断开桌面与托盘 SSE 连接（且绝不误取消已装弹的后台 OTA 替换器），再经本机 IPC `status` 获取运行中 `zenpie serve` 的 PID 并依次通过 IPC `stop` → HTTP `POST /admin/shutdown` 兜底 → 宽限超时后安全终止已核验的非自身守护进程 PID；`zenpie serve` 退出时以有界 `shutdown_timeout(2s)` 回收 Tokio 运行时，确保迅速释放进程与可执行文件锁（当网关与当前进程指向同一可执行文件时自动跳过自锁重复替换）。
2. **Windows 自拷贝脱离辅助进程**：将自身拷贝为带单调序号的 `<data-dir>/update/zenpie-update-helper-*.exe`（清除标准句柄继承标志并以 `CREATE_NO_WINDOW` 启动），通过**只读匿名 `stdin` 管道等待父进程 EOF** 再核验进程表退出（零轮询、抗 PID 复用），随后抢占持久化文件锁 `<exe>.zenpie-update-lock`，经同目录 `.zenpie-incoming` / `.zenpie-previous` 完成原子替换与复验，并按 `relaunch_args`（桌面端为 `["--gui"]`）重拉起。
3. **macOS 新 inode 原子换包**：脱离 `/bin/sh` 脚本（全单引号字面量转义）使用 `cp -p` + 同卷 `mv -f` 切换新 inode（规避 Apple Silicon 原地覆写已映射签名页触发 `SIGKILL`），运行在 `ZenPie.app` 内时同步更新 `Info.plist` 版本（`CFBundleShortVersionString` 写完整版本、`CFBundleVersion` 将 `-rc.N` 映射为纯数字 `X.Y.Z.N`）；只读目录（如未拖出 `.dmg`）直接提示移至可写目录，不尝试提权。
4. **`main()` 初始化顺序防竞态**：严格按「拦截 `--zenpie-apply-update` → 处理 `--version`/`--help` 与初始化 `logs/zenpie-*.log` → Windows 发布版非便携 GUI 自安装至 `~/.zenpie/bin/zenpie.exe` → 抢占单实例锁 → 清理已退出进程的过期暂存（锁占用时跳过）→ `reconcile_pending_update()` → 启动服务或桌面界面」顺序执行。

---

## 6. 多仓库发版协同

| 发布对象 | 仓库 | 版本规则与分发渠道 |
| --- | --- | --- |
| **统一运行时 `zenpie`** | `ZenAppDev/zenpie` | 工作区统一 SemVer（`v0.0.1` 起），发布 macOS/Windows GitHub Releases 归档与 `ghcr.io/zenappdev/zenpie` 多架构镜像 |
| **4 个公开契约 crate** | `ZenAppDev/zenpie` | 跟随工作区统一版本号（`version.workspace = true`），由 CI `publishable` 守护可发布性（[ADR-0011](../adr/0011-Version-contract-crates-at-1-0-and-retire-ABI-0-1.md)） |
| **官方与社区插件** | `ZenAppDev/zenpie-plugins` 及社区仓 | 单插件独立 SemVer，打包 `.zenpie-plugin` 并更新静态 `registry.json`，客户端经本地优先 SWR 发现与安装前权限确认热更新（[ADR-0013](../adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)） |
