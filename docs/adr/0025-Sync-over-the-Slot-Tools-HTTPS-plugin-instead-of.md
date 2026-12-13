---
supersedes: [ADR-0007]
aliases: [ADR-0007]
sources: [docs/architecture/13-cross-device-sync.md, docs/architecture/11-persistence-and-caching.md, "crates/zenpie-gateway/src/gateway/sync/**", "crates/zenpie-x/src/sync/**"]
recheck-when: "GitHub Git Data API cannot carry the needed sync semantics, or the plugin sandbox gains unrestricted outbound network access"
created: 2026-12-13
---

# Sync over the Slot::Tools HTTPS plugin instead of the system git CLI

## 背景

早前定案的方案是用系统 `git` CLI 子进程做多设备同步（该结论已由本 ADR 取代，旧编号见 frontmatter 的 `supersedes`）。该方案在 Windows 上要求用户自备 Git 与 MSYS2 运行库，`git.exe` 缺 `msys-*.dll` 就报错；宿主还得为它维护钩子禁用、`core.fsmonitor` 关闭等一整套加固参数，才勉强挡住仓库内容触发代码执行。

## 结论

**远端传输改由 `Slot::Tools` 插件经宿主 `http-send` 走纯 Rust HTTPS 完成，宿主不再派生任何 `git` / `ssh` / `sh` 子进程。**

1. **传输在插件里**：官方插件 `tools-git-sync` 直连 `api.github.com` Git Data API，只声明 `http_allow_hosts = ["api.github.com"]` 与 `storage = true`（`use_slots` 为空，槽位能力由 `slot = "tools"` 本身授予），没有本地文件写权限，也没有子进程权限。宿主侧实现见 [`crates/zenpie-gateway/src/gateway/sync/plugin_transport.rs`](../../crates/zenpie-gateway/src/gateway/sync/plugin_transport.rs)。
2. **宿主只留不可外包的部分**：`SyncLock`、`SyncKey`、`SecretsEnvelope`、硬排除清单与单写者快照边界仍在核心；网关按能力动态发现声明 `remote-sync` 的活跃插件，不硬编码插件 ID。
3. **零系统依赖**：Windows 与 MSYS2 依赖消失，插件仓产物仍是一个 `.zenpie-plugin`；插件运行在 `wasmi` 沙箱内，仓库里放什么钩子都执行不了。
4. **插件化的上位决策**见 [ADR-0024](0024-Pluginize-gateway-catalog-telemetry-mcp-and-sync-planning.md)；同步的目标规约（`sync-normalize-target`）与三方合并规划（`sync-plan-merge`）同样由该槽位承担。

## 否决的方案

- **继续用系统 `git` CLI 子进程**：Windows 用户必须先装 Git，缺 MSYS2 运行库时同步直接失败；为防仓库内容执行代码要长期维护钩子禁用与 `protocol.ext.allow=never` 等加固，等于把攻击面留在宿主进程里。
- **内嵌 `git2`（`libgit2-sys`）或纯 Rust `gix`**：前者引入 C 源码，破坏 [ADR-0021](0021-Use-CPUI-with-zero-C-guard.md) 零 C 红线；后者体积大且要自己重做认证、代理与冲突语义。改用插件后两者都不必要。
- **自建云端同步 SaaS**：违背 [PRODUCT.md](../../PRODUCT.md) 不做云端 SaaS 与账号体系的红线。

## 重查条件

GitHub Git Data API 无法承载需要的同步语义（例如必须走 SSH 协议或大规模二进制对象），或插件沙箱新增不受限的出站网络权限时，重新评估传输方式。
