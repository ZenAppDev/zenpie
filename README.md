# ZenPie

纯 Rust 实现的**微内核插件化 Agent 接入中心 + 模型/MCP 统一网关**。

> 当前状态：**M0 探索期（架构验证与底座搭建阶段）**

## 核心定位

- **`zenpied`（网关微内核）**：统一模型多协议推理（OpenAI / Anthropic / Gemini）与 `/mcp` 聚合网关，支持无头部署在本地或远端服务器。
- **`ZenPie Desktop`（原生桌面端）**：基于 `gpui` 的三平台原生桌面端（macOS / Windows / Linux），内嵌 `zenpie-agent` 实现模型、MCP、Skills、`AGENTS.md` 四维无损同步。
- **插件化扩展**：`upstream`、`router`、`mcp`、`skill`、`agent`、`middleware`、`observer` 均通过统一插件契约独立演进。

## 关键文档

- [架构设计总览](docs/architecture/01-architecture.md)
- [项目文档与决策索引](docs/INDEX.md)
- [协作指南与开发约束](CONTRIBUTING.md)
- [AI Coding Agent 上下文入口](AGENTS.md)

## 参与协作

本项目采用 **GitHub 全家桶 + `Lazy Consensus` / `Do-ocracy` + 项目级 `docstrata` 上下文管理**。

首次拉取仓库后，先完成项目级 Context 工具初始化（需 Node.js >= 18）：

```bash
npm install
npm run context:setup
```

详细协作约定、分支与 PR 流程请阅读 [CONTRIBUTING.md](CONTRIBUTING.md)。

## License

[MIT](LICENSE)
