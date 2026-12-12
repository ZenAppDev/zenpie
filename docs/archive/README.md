# Archive

这里存放已经不再描述当前实现的历史文档，只在需要了解设计背景时查阅。

- 仓库根目录的 `.ignore` 排除了本目录，ripgrep 和基于它的 agent 搜索默认不会读到这里。
- `scripts/context-lint.mjs` 不检查本目录，文档中的旧路径和旧代码可以保持原样。
- 文档移入本目录前，先把仍然有效的约束补进测试或 ADR。

## 已归档文档

- [orrery.md](orrery.md)：天体仪（Hero）原始规格。相关数学模型、色板与绘制逻辑已落地于 `crates/zenpie-desktop/src/orrery/` 与 `crates/zenpie-desktop/src/ui/orrery_hero/`，并由单元测试锁定。
