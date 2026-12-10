---
supersedes: [ADR-0015]
aliases: [ADR-0015]
sources: [docs/architecture/12-middleware-and-observer.md, wit/zenpie-plugin.wit, docs/specs/local-detect-scope.md]
recheck-when: "the host adds a random-number import, a pure Rust ONNX runtime passes CC=/bin/false, or PRODUCT.md admits GB-scale local inference"
created: 2026-12-10
---

# Redact then restore with host local detection

## 背景

`middleware-redact` 在推理请求发往模型服务商前替换敏感值。1.0.0 只用规则识别，认不出人名和地址。插件由 `wasmi` 解释执行，没有文件权限，不能连回环地址，单次调用最长 120 秒，线性内存最多 256 MiB（`crates/zenpie-host/src/wasm/mod.rs`）。

## 结论

1. `on-request` 把敏感值换成稳定占位符，`on-response` 换回原文，Agent 始终看到真实值。替换映射用插件密钥加密后经 `ctx.middleware_meta` 交给 `on-response`；宿主没有随机数导入，插件密钥由宿主生成的 `request_id` 和首个请求体派生。
2. 识别用规则、用户设置和可选的本机识别模型。模型由宿主运行，经 WIT `1.2.0` 新增的 `host-detect` 导入只返回位置、类别和分数，替换和还原仍在插件里，内核不写脱敏规则。契约见 [local-detect-scope.md](../specs/local-detect-scope.md)。
3. 官方只接 AstrLink Guard，用纯 Rust 在 `zenpied` 进程内运行。用户自备的识别程序作为 stdio 子进程接入，官方不下载也不分发。
4. 已经发出的文本在后续请求里按第一次的方式替换，模型晚到的结果只用于新文本。
5. 本场景触发了 [ADR-0006](0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md) 的重查条件「真实插件撞上 `wasmi` 吞吐天花板」。重查结论：Track B 继续推迟，改由宿主导入提供这项能力。

## 否决的方案

- **只替换、不还原**：Agent 用回复里的路径和主机名读文件、执行命令会失败，占位符还会写进用户文件。
- **在插件里运行模型**：读一个 512 词片段的窗口估计要 80 秒左右 [推断]，8 个实例要各装一份模型，插件也读不到模型文件。估算方法见附录。
- **放开中间件连回环地址、连本机模型服务**：所有中间件都能访问本机端口，违背 [03-plugin-abi.md](../architecture/03-plugin-abi.md) §7 Stage 5 的出站边界。
- **等 Track B 原生插件**：要放开 `unsafe` 并维护多目标原生构建，ADR-0006 已推迟到 1.0 之后。
- **官方接 Privacy Filter**：它有 15 亿参数，q8 文件按每参数 1 字节估算约 1.5 GB [推断]，[PRODUCT.md](../../PRODUCT.md) 不收 GB 级本地模型推理；它依赖 privacy-filter.cpp（C++），违背 [ADR-0012](0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md)。
- **用通用 ONNX 运行时（`tract`）**：`tract-linalg` 的构建脚本用 `cc` 汇编矩阵内核，过不了 `CC=/bin/false`；int8 模型还含 ONNX Runtime 专有的 `QAttention` 等算子，`tract` 不支持。测试条件见附录。
- **把晚到的值套到全部历史上（magpie 的做法）**：首条用户消息一变，`first_user_hash` 就变，决策路由会重新选模，上游提示词缓存也从变化处失效。
- **用 `regex-lite` 匹配自定义正则**：没命中字段缓存时，10 条正则处理一次请求要 2.2–2.9 秒，超过中间件默认超时 2000 ms。同样条件下 `regex` 库用 0.5 秒。测试条件见附录。

## 附录

- 自定义正则：2026-12-09 在 release 构建的 `zenpied` 上测试。对话 1.3 MB、700 条消息，10 条自定义正则中有 4 条以固定文本开头，数据取首个请求。
- 插件内运行模型的估算（未实测）：AstrLink Guard 0.1.3 有 36.9M 参数，去掉词表嵌入后每个词片段约 4×10⁷ 次运算；按原生单核标量 4 GFLOP/s 除以 `wasmi` 实测的 12.7 倍（[wasmi-spike-results.md](../knowledge/wasmi-spike-results.md)）估算。
- tract：2026-12-10，Apple M4（macOS arm64），rustc 1.99.1，`tract-onnx` 0.23.11。`CC=/usr/bin/false cargo build --release` 在 `tract-linalg` 的构建脚本处失败；正常构建后加载 AstrLink Guard 0.1.3 的 `int8/model_int8.onnx` 报 `Unimplemented(QAttention)`。
