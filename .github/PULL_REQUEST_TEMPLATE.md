## 关联议题

Closes #

## 改动意图与档位

- **变更级别**：
  - [ ] L1 常规改动（谁做谁定，CI 全绿即可自行合并）
  - [ ] L2 方案 / 接口（先公示 24 小时，无人反对即可合入）
  - [ ] L3 架构基线（需要维护者明确同意）
- **三档定义**：见 [CONTRIBUTING.md](../CONTRIBUTING.md) 的「分档共识机制」一节。
- **一句话说明做了什么、为什么做**：

## 验证证据

<!-- 贴出本地实跑的命令与结果（如 npm run context:check / cargo test / 截图） -->

- [ ] `npm run context:check` 通过（如涉及 `docs/`、`AGENTS.md` 或 `.docstrata/`）

## 自检清单

- [ ] 本次改动聚焦单一目标，未混入无关修改
- [ ] 已通读全部 diff（含 AI 生成部分），确认理解改动边界并对其负责
- [ ] 若涉及不可逆技术取舍或推翻旧结论，已评估是否通过 `npx docstrata record` 记录 ADR
