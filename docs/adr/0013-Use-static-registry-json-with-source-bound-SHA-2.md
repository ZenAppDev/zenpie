---
sources: [crates/zenpie-host/src/discovery.rs, crates/zenpie-host/src/package.rs, crates/zenpie-gateway/src/gateway/discovery.rs]
recheck-when: plugin distribution needs third-party cryptographic signing PKI or a hosted central marketplace
created: 2026-12-09
---

# Use static registry.json with source-bound SHA-256 and Stage 0 permission diff

## 背景

ZenPie 微内核与插件物理分仓，插件分布在官方仓 `ZenAppDev/zenpie-plugins` 与社区 GitHub 仓库。客户端需要在不升级宿主的前提下发现新插件，并安全更新已装插件。

## 结论

插件发现与更新以仓库自带的静态 `registry.json` 为单一真源，官方仓与社区仓共用同一套订阅机制，并由三条约束守门：

1. **来源绑定与双摘要校验**：`download_url` 必须归属插件原来源仓库的 Release 路径。归档包与解包后的联合内容都校验 SHA-256，其他源的同名 `id` 绝不跨源替换。
2. **Stage 0 权限 Diff 人工确认**：每次更新都会让旧哈希失效。宿主在零代码执行的 Stage 0 展示版本与权限差异；权限扩张或升格为 `rust-dylib` 时强制逐项确认，不自动下载或静默提权。
3. **本地优先与 SWR 同步**：本地已装插件与缓存首帧即现，不阻塞在远端拉网之后。远端索引经 `ETag` 与 Single-Flight 后台增量刷新，升级保留 `data/` 目录并留存上一版快照供回滚。

## 否决的方案

- **搭建中心化应用商店服务**：增加常驻后端运维与单点审核门槛，违背官方与社区仓库同权原则。
- **引入 GPG 或 Cosign 签名 PKI**：抬高社区发版门槛，并引入密钥管理与吊销维护成本。

## 重查条件

当插件分发需要第三方密码学签名 PKI，或需要托管式中心化应用商店时，重新评估本结论。
