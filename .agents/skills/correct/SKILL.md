---
name: correct
description: "同一类错误第二次出现时使用。找出 agent 在本仓库反复犯的错误，按架构、类型、检查、测试、文字的顺序，在能最早拦住它的那一层改掉。"
disable-model-invocation: true
---

# Correct

同一类错误出现第二次时，修改仓库，让下一个 agent 无法再犯同样的错误。本流程改编自 [cursor/plugins pstack](https://github.com/cursor/plugins/tree/main/pstack) 的 correct（MIT 许可）。

设计修复方案时，假设每个贡献者都是这样的 agent：只打开自己需要的文件，照着最近的一个例子改，选最短的能编译通过的写法。

## 1. 归类错误

阅读近期的 commit、revert、PR 审阅评论、`AGENTS.md`，以及解释绕行做法的代码注释。把错误按类别归并。同一类错误出现两次，才进入下一步。

## 2. 选择修复层级

从第一层开始尝试。某一层能解决问题，就停在这一层：

1. **调整架构。** 让每份状态只有一个所有者，让每件事只有一种做法。把内部实现设为私有，让错误的引用无法编译。删掉别人会照着抄的旧写法和死代码。
2. **用类型或检查拦截。** 让错误的状态无法用类型表达。类型做不到时，添加检查，并在报错信息里写明应该改用哪个文件、类型或函数。本仓库的检查位于：
   - crate 分层和依赖方向：`tests/deps/tests/workspace.rs`
   - 依赖许可和零 C 依赖：`deny.toml`、`.github/workflows/ci.yml`
   - 文档和 agent 上下文：`scripts/context-lint.mjs`，每条新规则都在 `scripts/context-lint.test.mjs` 中配一条测试
   - ADR 和 `docs/` 目录结构：`docstrata check`
3. **补充行为测试。** 修改两类无效测试：行为出错时仍然通过的测试，以及只改内部实现就失败的测试。
4. **写成文字。** 只有需要人或 agent 判断的约定才写成文字。所有任务都需要的约定写进 `AGENTS.md` 的“检查覆盖不到的约定”一节，只在特定任务中需要的约定写进对应的 skill。

完成标准：每一类错误都有一个明确的修复层级，并说明更靠前的层级为什么做不到。

## 3. 验证并提交

- 每一类错误单独提交一个 commit。
- 用一次真实发生过的错误证明新检查会失败。
- 本地和 CI 运行同一条命令，例如 `npm run context:check` 或对应的 `cargo test`。
- 新检查生效后，删除 `AGENTS.md` 中与它重复的文字。
- 规则相关的改动单独提 PR，与功能改动分开。

**回复内容：** 每一类错误的证据、选择的修复层级，以及更靠前的层级为什么不可行。
