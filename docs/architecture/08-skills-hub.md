# 技能库

## 这篇讲什么

技能是写给 AI 看的指令文件（`SKILL.md`）。技能库负责把远端仓库里的技能装进本机、分配给你在用的 AI 工具，并同步到各工具的配置里。这篇讲插件和宿主各做什么、技能存在哪、装和同步时要守什么规则。

## 宿主与 skills-hub 插件的分工

- 索引、聚合、搜索、按需给 AI 看，都在插件 `core/skills-hub` 里做。
- 宿主（桌面端内嵌的 `zenpie-agent`）负责下载和落盘：按固定的 commit 下载原始文件，做风险扫描，经用户确认后写进 `~/.zenpie/data/skills/` 和 `skills-lock.json`，再通过只读的 `$ZENPIE_SKILLS` 虚拟根交给插件读。相关代码见 [`crates/zenpie-agent/src/skills_discovery.rs`](../../crates/zenpie-agent/src/skills_discovery.rs) 和 [`crates/zenpie-agent/src/skills_library.rs`](../../crates/zenpie-agent/src/skills_library.rs)。
- 插件不申请 `raw.githubusercontent.com` 的访问权限，技能正文都由宿主直连抓取。
- 无头 `zenpie serve` 不运行 skills 槽位，也不会去改 `~/.claude` 这类 AI 工具目录。网关自己提供 `/api/v1/skills`、`/api/v1/skills/assignments`、`/api/v1/skills/install`、`DELETE /api/v1/skills/{id}` 与只读 `GET /api/v1/skills/{id}/markdown` 接口，只管理它数据目录下的技能，见 [`crates/zenpie-gateway/src/gateway/remote_agent.rs`](../../crates/zenpie-gateway/src/gateway/remote_agent.rs)。桌面端切到远程服务器工作区时，复用本机技能插件完成只读目录检索、粘贴解析与安全审阅，而安装、分配、预览 `SKILL.md` 与删除全部直接作用于该远程服务器。

## 技能放在哪

- 远端安装的技能和本机自建的技能分开放：远端的目录名就是技能 id，本机自建的放在 `local/<id>` 下，远端安装不会覆盖本机的同名技能。
- 技能路径都是相对 `<data>/skills/` 的路径。绝对路径、盘符、反斜杠和 `..` 都会被拒绝。
- `agent-settings.json` 只存分配信息和路径，不存技能正文。

## 发现与安装

- 技能库页顶栏在「已添加」和「技能市场」之间切换，见 [`crates/zenpie-desktop/src/ui/matrix.rs`](../../crates/zenpie-desktop/src/ui/matrix.rs)。
- 「技能市场」能浏览精选推荐目录、按关键词检索，也能直接输入 `owner/repo` 或 GitHub 仓库地址去查。同一个仓库里的多个技能折成一张仓库卡片，勾选后一起审阅安装，见 [`crates/zenpie-desktop/src/ui/matrix/skills_directory.rs`](../../crates/zenpie-desktop/src/ui/matrix/skills_directory.rs)。
- 本机已有的全局技能可以扫出来，一键改成由 ZenPie 管理，或只复制一份，同时清理失效的符号链接，见 [`crates/zenpie-agent/src/skills_external.rs`](../../crates/zenpie-agent/src/skills_external.rs)。

## 同步到 AI 工具时的规则

- 永远不自动运行技能包里的 `scripts/`。
- 发现用户手改过（内容哈希变了）就暂停，让用户决定保留哪个版本。
- 删除技能只动 ZenPie 自己管理的目录和 `skills-lock.json` 里的登记，AI 工具目录里用户自己写的技能不会被删。
