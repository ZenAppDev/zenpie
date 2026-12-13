---
sources: [crates/zenpie-host/src/discovery.rs, crates/zenpie-host/src/package.rs, crates/zenpie-gateway/src/gateway/discovery.rs]
recheck-when: plugin distribution needs third-party cryptographic signing PKI or a hosted central marketplace
created: 2026-12-09
---

# Use static registry.json with source-bound SHA-256 and Stage 0 permission diff

## 背景

ZenPie 宿主只提供基础能力，插件放在另一个仓库：官方仓 `ZenAppDev/zenpie-plugins` 和社区 GitHub 仓库。客户端要在不升级宿主的前提下发现新插件，并安全地更新已装插件。

## 结论

插件发现与更新以仓库自带的静态 `registry.json` 为唯一来源。官方仓和社区仓共用同一套订阅机制，由三条约束保证：

1. **来源绑定与两次摘要校验**：`download_url` 必须指向插件原来源仓库的 Release 路径。下载的归档包和解包后的内容各校验一次 SHA-256。其他源里同名的 `id` 绝不会替换掉已装插件。
2. **Stage 0 权限对比必须人工确认**：每次更新都会让旧哈希失效。宿主在还没执行任何插件代码的 Stage 0 阶段展示版本和权限差异。权限变大，或插件升级为 `rust-dylib` 时，必须逐项确认；不会自动下载，也不会静默提权。
3. **先用本地内容，再后台刷新**：已装插件和缓存的索引先显示，不等远端拉网。远端索引经 `ETag` 和 Single-Flight 在后台增量刷新。升级时保留 `data/` 目录，并留一份上一版快照供回滚。

## 否决的方案

- **搭一个中心化应用商店服务**：要多维护一个常驻后端，还多一道人工审核门槛，官方仓和社区仓也不再同权。
- **引入 GPG 或 Cosign 签名 PKI**：抬高社区发版门槛，还要维护密钥管理和吊销。

## 重查条件

当插件分发需要第三方密码学签名 PKI，或需要托管式的中心化应用商店时，重新评估本结论。
