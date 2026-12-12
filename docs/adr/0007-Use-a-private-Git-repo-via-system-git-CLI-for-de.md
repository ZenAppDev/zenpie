---
sources: [docs/architecture/13-cross-device-sync.md, docs/architecture/11-persistence-and-caching.md, "crates/zenpie-x/**", "crates/zenpie-core/**"]
recheck-when: a pure Rust Git client natively supports ssh-agent and OS credential helpers or live sub-second sync is needed
created: 2026-12-08
---

# Use a private Git repo via system git CLI for device sync

## 背景

M4 跨设备同步方案此前未定案（`E2E-ECO-002`）。
方案必须守住三条约束，缺一不可：

- [PRODUCT.md](../../PRODUCT.md)：不做 SaaS，手动优先；
- [ADR-0021](0021-Use-CPUI-with-zero-C-guard.md)：核心与宿主零 C 编译；
- [11-persistence-and-caching.md](../architecture/11-persistence-and-caching.md)：单写者边界。

## 结论

**M4 跨设备同步采用用户自有私有 Git 仓库与系统 `git` CLI 子进程。**详设见 [13-cross-device-sync.md](../architecture/13-cross-device-sync.md)：

1. **存储与离线测试**：由用户自选私有 Git 仓库承载，零 SaaS 依赖；E2E 使用本地 `git init --bare` 离线验证。
2. **传输零 C 依赖**：经 `zenpie-x` 受控调用宿主机 `git` CLI（零新增 crate），复用 `ssh-agent`、系统凭据管理器与代理，并禁钩子与符号链接防 RCE。
3. **单写者与安全边界**：同步协调器经规范快照与网关、桌面端交换数据，不直接改写对端文件。同步默认关闭，密钥默认不上传。开启端到端加密时，使用独立 `SyncKey`（按 [ADR-0022](0022-Store-all-secrets-as-0600-files-under-zenpie-dat.md) 存于 `.zenpie/data/sync.key`，`0600`）加密（`enc:sync:v1:`，`AES-256-GCM`）。本机身份、密钥原文件和账本永不导出。冲突时按三方哈希暂停，由用户逐文件裁决。

## 否决的方案

- **自建云端同步 SaaS**：直接违背 [PRODUCT.md](../../PRODUCT.md) 不做云端 SaaS 与账号体系的红线。
- **经 `git2`（`libgit2-sys`）内嵌 Git**：引入 C 源码与 `libssh2`/`openssl-sys`/`libz-sys`，破坏 [ADR-0021](0021-Use-CPUI-with-zero-C-guard.md) 零 C 红线。
- **引入纯 Rust `gix`**：依赖庞大，且三平台 `ssh-agent`、硬件密钥与系统凭据管理器兼容成本高；目标用户普遍已配好 `git`。
- **基于 M3 对等联邦做 P2P CRDT 自动合并**：强依赖设备同时在线，且配置自动合并易静默覆写，违背手动优先原则。

## 重查条件

当纯 Rust Git 客户端零 C、轻量且完整兼容三平台 `ssh-agent` 与系统凭据管理器，或产品明确需要亚秒级实时协同编辑时，重新评估。

## 附录

受控 `git` 强制加固参数：`-c core.hooksPath=<empty-dir> -c core.fsmonitor=false -c core.symlinks=false -c protocol.ext.allow=never` 与 `GIT_TERMINAL_PROMPT=0`。
E2EE 复用工作区既有纯 Rust 密码学原语（`hkdf`、`sha2`、`hmac`、`aes-gcm`、`subtle`、`getrandom`）。
