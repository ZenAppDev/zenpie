---
sources: [docs/architecture/12-middleware-and-observer.md, wit/zenpie-plugin.wit]
recheck-when: "the host adds a random-number import or a middleware-private context field, or mem.* storage from #42 is merged"
created: 2026-12-09
---

# Redact then restore values in middleware-redact

## 背景

`middleware-redact` 在推理请求发往模型服务商前替换密钥和可识别本机或个人的值。编程 Agent 会把模型回复里的路径、主机名和 IP 直接用于读文件、执行命令和写文件。

## 结论

1. `on-request` 把敏感值换成稳定占位符，`on-response` 把占位符换回原文，Agent 始终看到真实值。
2. 识别只用规则和用户设置，不运行模型。自定义正则用 `regex` 库匹配。
3. 宿主没有随机数导入，所以插件密钥由宿主生成的 `request_id` 和首个请求体派生。
4. 同一请求的 `on-request` 和 `on-response` 不一定落在同一个 Wasm 实例。替换映射用插件密钥加密后写进 `ctx.middleware_meta`，交给 `on-response` 解密。

## 否决的方案

- **只替换、不还原**：回复里的路径和主机名变成占位符，Agent 读文件和执行命令会失败，占位符还会写进用户文件。
- **在插件里运行本地模型识别敏感值**：插件由 `wasmi` 解释执行（[ADR-0002](0002-Use-wasmi-for-pure-Rust-zero-C-Wasm-plugins.md)），模型推理太慢。
- **在网关里内置本地模型**：违背 [12-middleware-and-observer.md](../architecture/12-middleware-and-observer.md) §1.2，脱敏逻辑不进内核。
- **用 `regex-lite` 匹配自定义正则**：没命中字段缓存时，10 条正则处理一次请求要 2.2–2.9 秒，超过中间件默认超时 2000 ms。同样条件下 `regex` 库用 0.5 秒。测试条件见附录。

## 附录

2026-12-09 在 release 构建的 `zenpied` 上测试。对话 1.3 MB、700 条消息，10 条自定义正则中有 4 条以固定文本开头，数据取首个请求。
