---
supersedes: [ADR-0007]
aliases: [ADR-0007]
sources: [docs/architecture/11-cross-device-sync.md, docs/architecture/09-persistence-and-caching.md, "crates/zenpie-gateway/src/gateway/sync/**", "crates/zenpie-x/src/sync/**"]
recheck-when: "GitHub Git Data API cannot carry the needed sync semantics, or the plugin sandbox gains unrestricted outbound network access"
created: 2026-12-13
---

# Sync over the Slot::Tools HTTPS plugin instead of the system git CLI

## 背景

早前定案的方案是用系统 `git` CLI 子进程做多设备同步，记在原 ADR-0007 里，已被本决策取代。那套方案在 Windows 上要求用户自备 Git 和 MSYS2 运行库，`git.exe` 缺 `msys-*.dll` 就报错；宿主还得为它维护钩子禁用、`core.fsmonitor` 关闭等一整套加固参数，才勉强挡住仓库内容触发代码执行。

## 结论

**远端传输改由 `Slot::Tools` 插件经宿主的 `http-send` 走纯 Rust HTTPS 完成，宿主不再派生任何 `git` / `ssh` / `sh` 子进程。**

1. **传输在插件里完成**：官方插件 `tools-git-sync` 直连 `api.github.com` 的 GitHub REST API，只声明 `http_allow_hosts = ["api.github.com"]` 和 `storage = true`（`use_slots` 为空，槽位能力由 `slot = "tools"` 本身授予）。它没有本地文件写权限，也没有子进程权限。宿主侧的实现在 [`crates/zenpie-gateway/src/gateway/sync/plugin_transport.rs`](../../crates/zenpie-gateway/src/gateway/sync/plugin_transport.rs)。
2. **宿主只留必须留在核心的部分**：`SyncLock`、`SyncKey`、`SecretsEnvelope`、硬排除清单和单写者快照边界仍在核心。网关按能力动态发现声明 `remote-sync` 的活跃插件，不硬编码插件 ID。
3. **不再依赖系统组件**：Windows 和 MSYS2 的依赖消失，插件仓的产物仍是一个 `.zenpie-plugin`。插件跑在 `wasmi` 沙箱里，仓库里放什么钩子都执行不了。
4. **插件化的上位决策**见 [ADR-0024](0024-Pluginize-gateway-catalog-telemetry-mcp-and-sync-planning.md)。同步的目标规约（`sync-normalize-target`）和三方合并规划（`sync-plan-merge`）也由这个槽位承担。

## 否决的方案

- **继续用系统 `git` CLI 子进程**：Windows 用户必须先装 Git，缺 MSYS2 运行库时同步直接失败。为防仓库内容执行代码，还要长期维护钩子禁用和 `protocol.ext.allow=never` 这类加固参数，等于把攻击面留在宿主进程里。
- **内嵌 `git2`（`libgit2-sys`）或纯 Rust 的 `gix`**：前者要编 C 源码，破坏 [ADR-0021](0021-Use-CPUI-with-zero-C-guard.md) 不编译 C 代码的约束；后者体积大，还要自己重做认证、代理和冲突语义。改成插件后两者都不必要。
- **自建云端同步 SaaS**：违背 [PRODUCT.md](../../PRODUCT.md) 不做云端 SaaS 和账号体系的约束。

## 重查条件

当 GitHub REST API 无法表达需要的同步语义（例如必须走 SSH 协议，或要传大规模二进制对象），或插件沙箱新增不受限的出站网络权限时，重新评估传输方式。
