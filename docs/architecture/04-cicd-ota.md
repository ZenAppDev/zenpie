# CI、发版与自更新

## 这篇讲什么

这篇讲一次改动怎么变成安装包、安装包发到哪里，以及已经装好的 ZenPie 怎么升到新版本。写给参与发版和维护发版脚本的人。

## 发版规则

1. 常规 PR 只跑检查，不发版。正式版由人手动触发，入口见「正式版与预发布怎么触发」。
2. 同一次发布的所有安装包都从同一个提交构建，macOS 归档、Windows 归档和多架构镜像都一样。
3. 检查更新只向 GitHub Releases 发一个只读请求，请求里不带任何机器标识。
4. Windows 与 macOS 默认开启「网关空闲时自动重启更新」，也可在「设置 → 关于」或命令行随时切回手动确认；Linux Docker 镜像默认关闭进程内自更新。从下载到替换的整个过程中，程序不读写本机 AI 工具的配置文件。

## PR 会跑哪些检查

PR 上跑一组轻量检查：格式、依赖与许可证、核心与网关在没有 C 编译器的环境里能否构建、公开契约 crate 能否打包、发版脚本能否通过自测。PR 标题格式与文档检查另在 `harness.yml` 里跑。

`clippy` 与全量单测不在 PR 检查里，只在手动触发 `workflow_dispatch` 并选 `release_mode=none` 时运行；同时勾上 `run_e2e` 才会再跑三平台 E2E 与桌面冒烟。同一分支的新推送会取消还在跑的旧检查，发版流程和贴了 `release:rc` 标签的那次 PR 运行不取消。

作业定义见 [`.github/workflows/ci.yml`](../../.github/workflows/ci.yml) 与 [`.github/workflows/harness.yml`](../../.github/workflows/harness.yml)。

## 正式版与预发布怎么触发

三个入口：

- 在 `main` 上手动触发 `workflow_dispatch`，`release_mode` 选 `stable` 发正式版，选 `rc` 发预发布（`rc` 可以在任意分支上发）。
- 给同仓库的 PR 贴 `release:rc` 标签，发一个 `-rc.N` 预发布。贴标签的人需要有写权限，发版结束后标签自动移除。
- 往 `main` 推送带 `[release]` 的提交，发正式版。

正式版在规划阶段必须通过 `CHANGELOG.md` 非空检查，目标版本没有真实条目就直接失败；`-rc.N` 预发布不强制填写 `CHANGELOG.md`，为空时不改写 `CHANGELOG.md`，直接用提交记录生成发布说明。

阶段是 `release-plan` → `release-build` / `release-image` → `release-publish` → `release-image-tags` → `release-image-latest`（仅正式版）→ `release-cleanup`。正式版与 `-rc.N` 预发布统一使用 `[profile.dist]`（全局 `opt-level = 3`、`lto = "thin"`、`codegen-units = 16`、`panic = "abort"`、`strip = "symbols"`，`zenpie-desktop` 单独设 `opt-level = "s"`，见根目录 [`Cargo.toml`](../../Cargo.toml)），保证预发布与正式版产物一致，同时保留核心热路径优化并缩短发版编译耗时。细节在 [`scripts/release/`](../../scripts/release/)，编排回归测试是 [`tests/e2e/release_pipeline.py`](../../tests/e2e/release_pipeline.py)。

## 各平台发什么

ZenPie 只有一个可执行文件，桌面端和本地服务是同一个程序。Linux 上官方只发镜像，不发原生二进制包，见 [ADR-0020](../adr/0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md)。

| 平台 | 发什么 | 用户怎么升级 |
| --- | --- | --- |
| macOS（Apple Silicon） | 桌面端加 CLI 的 `.dmg` 与 `.tar.gz`，各附 `.sha256` | 首次打开 `.dmg`，把 ZenPie 拖进「应用程序」；之后在应用内更新 |
| Windows（x64 与 ARM64） | 桌面端加 CLI 的 `.zip`，附 `.sha256` | 解压后运行一次，它把自己装到用户目录并建好快捷方式；之后在应用内更新 |
| Linux（x64 与 ARM64） | 只有多架构镜像 `ghcr.io/zenappdev/zenpie` | `docker compose pull` 取新镜像重建容器；镜像里关闭了进程内自更新 |

## 代码签名

没配证书时，macOS 打 ad-hoc 签名，Windows 不签名。两者的完整性都靠发布出来的 `.sha256` 校验。

配了 Apple 证书与公证凭据后，签名改用 Developer ID，打开 Hardened Runtime，签名后提交公证，通过后把公证票据附到 `.dmg` 上。二进制与 `.dmg` 都会被签名。

macOS 这两条路径的细节在 [`scripts/release/make_dmg.sh`](../../scripts/release/make_dmg.sh)。

## 自更新怎么保证安全

实现都在 [`crates/zenpie-x/src/ota/`](../../crates/zenpie-x/src/ota/)，设计意图是下面几条：

1. 校验分四次：下载完归档查一次 SHA-256，解压后再查一次，写入暂存目录后查一次，替换到位后查一次。任何一次不符就中止，并按备份整组回滚。
2. 同一个新版本连续安装失败到上限，就丢弃暂存，不会无限重启。
3. 替换前先停掉本地服务：先发 IPC `stop`（升级旧版时兼容探测历史 `zenpied` 端点，见 [ADR-0020](../adr/0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md)），没有退出再用 HTTP `POST /api/v1/shutdown` 补一次，然后等进程退出、文件锁释放。
4. Windows 换不掉自己正在运行的程序，所以把自身拷成一个辅助进程，等父进程退出、抢到文件锁后由它替换、复验并重新拉起。
5. macOS 换成新文件，不原地覆盖。原地写已映射的签名页会被系统直接杀掉进程。
6. 程序启动时先处理上次没做完的更新：已经生效的清理暂存并提示一次，还没完成的先记下这次尝试，再交给替换器执行替换。

7. **网关空闲时自动重启更新（Windows / macOS 默认开启）**：共享偏好与退避护栏在 [`crates/zenpie-x/src/ota/auto.rs`](../../crates/zenpie-x/src/ota/auto.rs)（`<config>/update-prefs.json` 的 `auto_apply_when_idle`，默认 `true`）。网关通过 [`crates/zenpie-gateway/src/gateway/state/activity.rs`](../../crates/zenpie-gateway/src/gateway/state/activity.rs) 的 `GatewayActivity` 与 `TrackedStream` 无锁追踪推理请求、完整流式响应体、`/mcp`、媒体流与管理面写操作（忽略 `/healthz` 及桌面只读请求），并在 `GET /api/v1/status` 与 IPC `status` 暴露 `Status.active_requests` 与 `Status.idle_secs`。桌面端与托盘按 `request.phase` SSE 事件与精确单次空闲/退避截止时间驱动等待，独立 `zenpie serve` 按网关本地活跃状态的单次空闲/退避截止时间等待（均无固定周期空转轮询）；发现新版本后自动在后台完成下载与四次校验，仅当 `active_requests == 0`、连续空闲满 60 秒且桌面端 `UiBusyFlag` 为空闲（无弹窗、抽屉或未保存编辑）时才静默重启替换：主窗口打开时按 `--gui` 重启，缩进托盘时按 `--gui --minimized` 静默重启，独立运行的 `zenpie serve` 在通过不唤醒窗口的桌面单实例 IPC `ping` 确认无 GUI 运行后按原参数重启。`IdleAutoUpdateGuard` 提供 `5m → 15m → 60m` 退避与单版本最多 3 次自动尝试上限，遇到不可写路径立即暂停；Linux Docker 镜像与 `ZENPIE_NO_UPDATE=1` 环境下通过 `is_update_disabled()` 自动禁用。

更新包就绪时，顶栏右上角会直接展示「重启以更新」胶囊按钮（不附加悬浮提示，避免与自定义气泡重复），点击立即触发校验后的重启替换；在「设置 → 关于」也可手动检查更新或开关「网关空闲时自动重启更新」，命令行支持 `zenpie update auto [--on | --off]`。

## 插件怎么发

插件不随 ZenPie 安装包发布。官方插件在 `ZenAppDev/zenpie-plugins` 单独发版，客户端从静态 `registry.json` 读版本与 SHA-256 摘要，装之前给用户看新增的权限，见 [ADR-0013](../adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)。
