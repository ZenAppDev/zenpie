# Changelog

## [Unreleased]

## [0.0.6-rc.6] - 2026-12-13

### Added

- **多设备远程备份同步插件化与极简 GitHub 配置**：将远程备份传输与三方合并规划从内核解耦至外部 `Slot::Tools` 插件（官方 `tools-git-sync` 通过纯 HTTPS GitHub REST API 读写个人私有仓库，并承接 `sync-normalize-target` 与 `sync-plan-merge` 哈希级合并规划），网关通过 `ui-decl#invoke-action` 动态发现活跃同步后端（零插件 ID 硬编码），同时严守 `SyncLock` / `SyncKey` / `SecretsEnvelope` 与硬排除规则留在内核；新增 `POST /api/v1/sync/test` 连通性与私有仓库校验接口，桌面端「设置 → 多设备同步」改用「GitHub 用户名 + 私有仓库名 + 上传 Token（PAT）」简洁表单并内置「测试连接」与一键安装插件引导，CLI `zenpie sync init` 支持 `--url` / `--owner` / `--repo` / `--token` 与 `zenpie sync test`。
- **模型目录插件化（`tools/model-catalog`）**：从 `zenpie-gateway` 彻底移除内置 `models.dev` 流式解析器与离线模型家族推理矩阵，改为通过 `Slot::Tools` 动态发现声明 `capability == "model-catalog"` 的插件并调用 `model-catalog-refresh` / `model-catalog-enrich`；未安装目录插件时零外网请求并平稳回退为供应商原生上报字段。
- **声明式协议遥测与入站路由特征抽取（`protocol-bridge`）**：`Slot::Protocol::capabilities()` 下发声明式 `telemetry_specs` 供网关 `telemetry.rs` 零 Wasm 热路径解释（缺失插件时退回通用 `usage` 提取），`routing.rs` 复用 `inspect-inbound` 返回的 `routing_features` 提取会话键、首条用户消息哈希、图片与压缩标记，消除网关侧多协议重复解析。
- **总览实时请求拓扑流图恢复、重构与 10 秒完成后留驻**：将 `FlowCanvasView` 重新接入「总览」指标卡下方并与「请求记录」共享实时状态（点击流向条直接跳转至对应请求详情）；以三段式纯净石墨拓扑卡片（顶部实时指标与 `tok/s` 微型表、居中 `224px` 三列 `AI 工具 ↔ ZenPie ↔ 模型供应商 / 工具` 贝塞尔流向舞台、底部最近 3 条流转状态条）替代旧星盘视图，按请求完成时间锚定精确 10 秒留驻（7 秒稳态高亮 + 3 秒缓出退场、流式尾包刷新锚点、自适应帧率并在空闲时保持 `0%` CPU 占用），同时将 `tools-media-gen` 等模型类 MCP 调用直连渲染至真实上游供应商与模型节点。
- **媒体生成调用链遥测、MCP / Skills 渐进式披露与精选目录插件化**：网关 `/mcp` 解析并剥离工具返回的 `_meta["zenpie/telemetry"]`，记录 `tools` 插件到上游 `provider` 的 2 跳调用链与真实 `actual_model` / `served_model` / `protocol` / `stop_reason` / token 用量，桌面端「用量」「请求记录」与详情抽屉同步支持 `OpenAI Images` / `OpenAI Image Edit` / `OpenAI Videos` / `MCP` 协议展示与 token 汇总；`core/mcp-hub` 承接渐进披露检索/解析（`mcp-progressive-*`）、工具组旧格式迁移规整（`mcp-tool-groups-normalize`）、服务查重与无明文密钥归一化规划（`mcp-server-*`）以及精选 MCP 目录元数据（`mcp-curated-meta`），`core/skills-hub` 承接精选技能目录与主题元数据（`skills-curated-meta` / `topics`）；桌面端 `agent_sync` 新增按工具过滤且截断至 `<= 250` 字符的 `gateway.mcp_description` 字段，以及面向按需技能的 `dynamic_skills` 载荷与 `zenpie-skills` 路由技能保护/自动回收机制。

### Changed

- **「外观与字体」页重排、OS 字体探测与 CPUI `0.3.0` 实时热切**：重构外观设置页为三段均衡全屏布局（`max_w(1180.0)`，消除宽窗底部留白），新增直显双栏界面/等宽微调选择器与实时中英排版/代码预览卡；移除陈旧字体，收敛为 6 套跨平台精选字体方案并将 `系统默认` 置顶为第 1 项（对齐顶栏快捷弹窗，默认留空交由 CPUI 解析原生系统字体链），引入后台 OS 字体探测（`FontSpec::Name::check` + `~/.zenpie/data/fonts/` 扫描）；借助 CPUI `0.3.0` 预注册 8 组 `FontSet::stacks` 与根容器/浮层 `.font(...)` 继承，实现系统默认与已装/已缓存方案的单帧免重启热切（新下载或超出槽位的自定义字体诚实提示「重启应用后生效」）。
- **供应商归一化配额、通用 `DeclNode` 动作视图、Agent 私有 MCP 探测与桌面端彻底去插件硬编码（ADR-0024）**：统一 12 家供应商插件的 `QuotaReply` 输出契约并移除网关侧硬编码提示词推断；`provider-std` 通过 `supports_custom_instances` 与 `list_presets` 下发自定义接口预设表；`middleware-redact` `test_redact` 与通用插件动作结果改用声明式 `"decl": DeclNode` 渲染（删除桌面端专属 `redact_diff.rs`）；7 款 `agent.*` 插件在 `detect()` 中直接返回 `private_mcp_servers`；桌面端彻底移除内置 `4×4` 协议文案/代码片段表、精选 MCP/Skills 硬编码清单、厂商模型能力正则与 `provider-std` 特判，全部动态消费活跃插件元数据。
- **核心非 UI 代码零官方插件 ID 硬编码守门（Rule A4）**：`zenpie-deps-guard` 新增 `plugin-boundary-official-id-hardcoding` 规则（并修复顶部外置 `#[cfg(test)] mod tests;` 遮蔽后续生产代码的扫描盲区），在 10 个核心非 UI crate 生产代码中全面封禁官方插件 ID 与 `"models.dev"` 字面量，仅在 `zenpie-abi` 豁免冻结的 WIT 接口名（`zenpie-host` 新增 `Slot::wit_interface()`）。
- **核心第三方依赖升级**：工作区升级 `cpui` / `cpui-desktop` / `cpui-icons`（含 `cpui-render`）至 `0.3.0`、`wasmi` 至 `=2.0.6`、`tokio` 至 `1.54.2`、`rustls` 至 `0.23.49`（移除 `drm*` / `linux-raw-sys` / `miniz_oxide` 等 6 个冗余传递包），同步对齐 E2E guest fixture 锁文件并保持全平台零 C 守门与零 clippy 告警。
- **全仓死代码、重复逻辑与过时注释清理**：跨 `zenpie-x`、`zenpie-host`、`zenpie-agent`、`zenpie-gateway`、`zenpie`、`zenpie-desktop`、`zenpie-decl`、`zenpie-api` 与 `tests/e2e` 清理未调用辅助函数、零调用 `Palette` 别名与废弃常量，收敛路由/矩阵/表单/外观极性等重复构建逻辑，并清理残留的旧 GPUI 注释与文档表述。

### Fixed

- **彻底消除 Windows 下多设备同步触发的系统 Git / MSYS2 缺失 DLL 报错**：移除 `zenpie-x` 与 `zenpie-gateway` 对系统 `git.exe` / `ssh.exe` / `GIT_ASKPASS` 子进程的依赖，改由纯 Rust Core Wasm 同步插件走宿主 `reqwest`（rustls + graviola）直连 GitHub REST API，Windows 零系统 Git 与 `msys-2.0.dll` 依赖。
- **MCP 矩阵旧标题自愈、「插件未启用」竞态与残留条目清理**：修复 `Generation Result` / `Fetch Web Page` 等历史单工具标题覆盖插件名称的问题，通过 `Update::Snapshot` 原子下发能力与反射工具快照消除启动/刷新瞬间误显「插件未启用」的竞态，为已卸载/分离的旧条目展示告警胶囊并提供一键「移除旧条目」清理与跳转插件市场引导。
- **未启用 `router-core` 时的裸路由泄漏与配置门禁加固**：网关与桌面端在未激活 `Slot::Router` 插件时阻止后台自动路由同步与向 AI 工具输出裸路由名（仅输出 `{provider}/{model}` 直连标识，避免触发 `503 router_plugin_required`），并同步对「路由与转发」「模型目录」「AI 工具默认模型」施加只读/禁用门禁与一键安装/启用 `router-core` 提示。
- **本地 AI 工具密钥文件旧格式自愈**：为 `desktop-agent-keys.json` 的 `StoredAgentKey::{key_id, secret}` 补充 `#[serde(default)]` 并在保存时自动清理无密钥的历史残留条目，避免旧版本地文件触发反序列化失败。

## [0.0.5] - 2026-12-12

### Added

- **全网关路由与协议转换插件化（ADR-0023）**：退役宿主内置 `RouterEngine`、`protocol_codec`、硬编码 `InferenceProtocol` 枚举及 4 协议推理与联网搜索特判，新增开放式动态协议路由表（合并基准零拷贝透传端点与 `Slot::Protocol` / `Slot::Provider` 声明端点）；同协议请求继续零拷贝流式透传，`{provider}/{model}` 与 `{peer}/{model}` 直连无需插件即可使用，智能选路与跨协议转换完全交由 `router-core` / `protocol-bridge` 插件承担（缺插件时返回带操作指引的 `503 router_plugin_required` / `503 protocol_plugin_required`），核心独占槽位（`router` / `protocol` / `mcp`）首次安装且槽位为空时自动启用。
- **Nano Banana 等多模态生图与媒体生成全链路**：网关 `tools_reflect` 识别所有启用的 `supports_media_generation()` 模型（含 `["text","image"]` 多模态生图模型）并过滤密钥池无可用密钥的供应商，配合 `provider-zenmux`、`provider-std` 与 `tools-media-gen` 支持 Gemini `:generateContent` / `/v1/chat/completions` 多模态生图与媒体代理；桌面端模型列表新增「图片 / 视频」能力筛选。
- **独立「全局规则」编辑页与 60 秒额度缓存**：桌面端「能力与工具」分组新增独立的「全局规则（`AGENTS.md`）」一屏平铺编辑页（保留各 AI 工具抽屉内独立的「同步全局规则」开关）；网关 `/api/v1/providers/quota` 新增 60 秒 TTL 缓存（支持 `?force=true` 强制刷新、SingleFlight 并发去重、密钥池/插件变更自动失效与 24 小时活跃后台定时刷新），桌面端主界面与托盘被动切换统一复用 60 秒缓存。

### Changed

- **彻底移除 OS 钥匙串依赖，凭据统一以 `0600` 文件落盘 `.zenpie/data/`（ADR-0022）**：移除 `keyring`、`secret-service` 与三平台原生钥匙串绑定；远程节点管理密钥（`desktop-nodes.json`）、AI 工具签发密钥（`desktop-agent-keys.json`）与同步 Git 令牌（`sync-git.token`）统一以 `0600` 权限落盘至 `.zenpie/data/`，跨设备同步直接读写 `desktop-nodes.json` 并硬排除本地敏感凭据文件，消除授权弹窗与无头/CI 环境兼容问题。
- **无头网关 `zenpie serve` 内存大幅优化（约 80 → 26 MiB）**：收敛 Tokio 线程池（`clamp(2, 4)`、`1 MiB` 栈、上限 8 阻塞线程，支持 `ZENPIE_WORKER_THREADS` 覆盖）并接入 `mi_collect(true)` 主动回收页；进程级共享 TLS `RootCertStore` / `ClientConfig` 并延迟初始化内网 HTTP 客户端；将 `wasmi::Engine` 粒度下沉至单模块以支持冷卸载与临时探测后完整释放字节码（`60s` 空闲回收、`>4 MiB` 实例淘汰、`300s` 懒插件冷驱逐与落盘静态元数据缓存 `<cache>/plugin-metadata.json`）；日志回溯改为 `64 KiB` 倒序分块读取，`models.dev` 改为零 DOM 流式反序列化。Windows 实测加载 14 个 Wasm 插件热缓存工作集由约 80 MiB 降至约 25.9 MiB（空载约 20.5 MiB）。
- **桌面端全页布局、全插件配置持久化与系统托盘升级**：默认窗口扩大至 `1560×960` 且全端滚动视图统一隐藏滚动条（`Scrollbar::Never`）；多列卡片网格全面改为等高拉伸对齐；重排「外观与字体」极性分组预设与完整字体卡片，对齐「总览 / 用量」输入输出列；所有插件接入配置与密钥回填、独立底部吸底保存栏、操作前自动落盘与通用结果反馈，卸载插件清理 `plugin_settings` 残留并保留 `cfg.router`；统一主界面 MCP 矩阵与托盘为单一插件聚合数据源；Windows 托盘切换为纯 Rust `Shell_NotifyIconW`（`NOTIFYICON_VERSION_4`），右键直接弹出 `248px` CPUI 主题自适应快捷菜单（移除抽象菜单项并修复深色主题对比度问题），托盘「请求记录」改为 5 行满高填充且无分页留白。
- **依赖瘦身、公共代码去重与文档/ADR 清理**：`zenpie-core` 移除 `subtle` / `base64` 复用 `zenpie-x::crypto`，`zenpie-host` 将 `flate2` / `tar` 下沉至 `dev-dependencies` 复用 `zenpie-x::archive`，`zenpie` 仅在 macOS 引入 `cpui-desktop`；抽出 `zenpie-x::protocol` 与主机白名单校验单源，移除桌面端约 585 行重复弹窗实现与废弃协议常量；系统清理并精简全仓 `docs/`、`README` 与 ADR 过时/冗长表述，实现 `docstrata check` 与 `context-lint --all` 零错误零提示。

### Fixed

- **宽窗路由页空白、孤儿配置残留与句柄泄漏修复**：移除「路由与转发」卡片宽度限制消除宽窗右侧空白；修复 `router-core` 卸载后误写 `plugin_settings["router-core"]` 孤儿配置的问题；修复 `zenpie-plugin` `body_read_all` 出错时未释放 `BodyHandle` 的潜在泄漏；修复 `ota_updater` 端到端测试未隔离宿主 `ZENPIE_HOME` 导致的误判。

## [0.0.4] - 2026-12-11

### Added

- **CI/CD 分支 `-rc.N` 预发布流水线**：支持在任意本仓开发分支不合入 `main` 的前提下，通过给同仓 PR 贴 `release:rc` 标签（需维护者写权限，发版结束后自动移除标签并评论下载链接）或手动触发 `workflow_dispatch`（`release_mode=rc`）发布 `vX.Y.Z-rc.N` 预发布候选版；正式版仍严格锁定在 `main` 触发，预发布不回写分支版本与 `CHANGELOG.md`，也不改写 `:latest` 镜像指针。
- **OTA SemVer 2.0 预发布比较与更新通道**：`zenpie-x::ota` 支持纯 Rust SemVer 2.0 预发布解析与排序（`0.0.4-rc.1 < 0.0.4-rc.2 < 0.0.4`）及按通道隔离的 `ota-latest.json` 缓存；桌面端「设置 → 通用 → 软件更新」新增「接收预发布测试版」开关，CLI `zenpie update check|apply` 新增 `--channel` / `--prerelease` 选项。

### Changed

- **OTA 默认通道统一收敛为稳定版**：取消 `0.x` 阶段隐式自动探测预发布的行为，无论 `0.x` 还是 `1.x` 均默认仅接收正式版本，需用户主动开启预发布通道才推送 `-rc.N` 候选版。
- **插件管理页与安装确认弹窗体验重构**：点击插件市场「查看并安装」立即同帧弹出含骨架屏的安装确认弹窗并异步拉取权限说明（支持随时取消丢弃迟到回调与失败内联重试）；弹窗新增插件简介展示、同类型权限合并收敛、来源仓库下默认折叠校验值、右上角关闭按钮及「仅安装 / 安装并启用」双操作；插件管理主分段精简为「已安装 / 插件市场」，移除核心组件状态栏，已安装列表改为整行点击打开详情并将状态标签右置，刷新入口上移至主标题旁，「管理插件源」改为分段右侧文字入口并重构为标准 `520px` 滑出抽屉，「自动更新常规插件」与「隐藏已安装」统一对齐至分类筛选栏右侧，官方插件源与标签分别更新为 `ZenPie Official Plugins @ ZenAppDev` 与 `ZenAppDev社区`。

### Fixed

- **macOS 磨砂主题启动白屏与透明背板层级遮挡**：修复 macOS 下启用 Vibrancy 主题时的启动白屏及透明背板遮挡问题（#111）。

## [0.0.3] - 2026-12-11

### Added

- **纯 Rust CPUI 桌面端迁移**：彻底移除 `gpui-kit` 与 `tray-icon`，迁移至纯 Rust CPU 即时模式渲染框架 `cpui` / `cpui-desktop` / `cpui-icons`（`harfrust` + `skrifa` + `zeno` + `winit` + `softbuffer` + `accesskit`），1:1 复刻全部 16 个工作台页面、14 套主题（含 Win11 Mica/Acrylic 与 macOS Vibrancy 透底支持）、3 秒悬浮气泡提示、自绘托盘浮层/右键菜单及基于 `cpui::Offscreen` 的无头预览渲染，消除 GPU 上下文开销。
- **`Slot::Tools` 动态反射至 `/mcp` 与零拷贝媒体代理**：启用 `Slot::Tools` 运行时与多槽位总线（`provider:<id>`），自动将激活的工具插件反射至 `/mcp` 与桌面端「MCP 服务」矩阵；新增 `<cache>/media/` 临时盘 LRU（`256 MiB` / `1h` TTL）与 `/v1/media/{id}` 鉴权下载、`/v1/videos/{id}/content` 零拷贝流式代理，并按 `output_modalities` 过滤纯媒体模型不进入对话路线。
- **全量跨设备配置同步与端到端加密远程密钥**：同步范围扩展至 `router` / `zone_profiles`、`policy.json`、`providers.json`（`model_visibility`）、`agent-active.json`、`agent-sync-policies.json` 与过滤窗口坐标的 `DesktopPrefs`；新增 15 分钟双向自动同步（`auto_sync`）、`latest_wins` 冲突裁决及经本机 `MasterKey` 加密备份在 `desktop-nodes.keys.json` 的远程管理密钥端到端加密同步。
- **远程服务器全工作区直管与配对自动推导**：支持一键粘贴 `zenpie://connect?...`、URL 或裸 IP / Tailscale 地址并自动推导 `:3626` / `:3625` 端口与网络范围，自动签发专用 `api_key`；支持直管远端供应商、模型、受管技能（`/api/v1/skills*`）、`AGENTS.md`（`/api/v1/agent-rules`）与同步策略（`/api/v1/agent-policies`），同时锁定本机配置文件写入。
- **插件生态与脱敏对比面板**：官方索引接入小米 MiMo、阶跃星辰 StepFun 等供应商及 `tools-web-search` / `tools-media-gen`；插件详情页新增 `middleware-redact` 脱敏前后对比预览卡片。

### Changed

- **工作区 14→11 crate 收敛与统一 `0.0.3` 版本**：将 `zenpie-edit` 并入 `zenpie-agent::edit`、`zenpie-client` 并入 `zenpie-desktop::client`、`zenpie-plugin-test` 并入 `zenpie-plugin::testing`；全部 11 个工作区 crate（含 `zenpie-abi` / `zenpie-decl` / `zenpie-api` / `zenpie-plugin`）统一跟随 `[workspace.package].version = "0.0.3"`；精简 `tracing` / `reqwest` / `url` / `bytes` / `futures-util` 并更新 `serde` 至 `1.0.230`（`Cargo.lock` 依赖包由 940 降至 483）。
- **移除 WebSearch 硬编码与统一目录/上下文上限裁剪**：删除 `web_search` 9 厂商硬编码表、模型名猜图启发式与桌面端固定 5 引擎搜索卡片，全面改为插件能力声明与通用 `ui-decl`；首次安装 `Slot::Provider`/`Slot::Tools` 插件自动激活并向已接入 AI 工具同步默认模型，`models_dev`（v2）与路由/推理全程严格执行 `output <= min(context, effective_cap)` 与真实思考强度裁剪。
- **全工作区零 C 守门收紧与本机时区日志**：移除全平台 `freetype-sys` 例外与 Linux 图形 `-dev` 依赖；新增纯 Rust `zenpie-x::local_time`，统一网关日志、日切归档与桌面端统计至本地 OS 时区，并完成全端列表/矩阵像素级列对齐与冷缓存提示修复。

### Fixed

- **瞬时 `502..=504` 重试与仅确认配额耗尽才冷却 `429`**：网关对上游瞬时 `502..=504` 最多重试 2 次且不拉黑健康密钥，仅在 `429` 响应体确认配额耗尽时才触发冷却与密钥轮换。
- **macOS 编译与 `cargo-deny` 依赖校验修复**：移除 macOS 下未使用的 `mark_started_minimized` 死代码以通过 `-D dead-code` 构建门禁，并为工作区 `cpui` / `cpui-desktop` / `cpui-icons` git 依赖补全版本号以通过 `cargo-deny` 通配符校验。

## [0.0.2] - 2026-12-11

### Added

- **全局外部技能发现与一键挪入共管**：`zenpie-agent` 与桌面端技能库新增本机多工具全局技能扫描（`~/.agents/skills`、`~/.pi/agent/skills`、`~/.claude/skills`、`~/.codex/skills`、`~/.config/opencode/skills`、DSH 等）、去重合并、失效符号链接清理与一键「挪入共管 / 仅复制」（自动快照备份与跨设备逻辑路径规约）；同步新增 `local/skills-manifest.json` 与受管 `local/skills/<id>/**` Git 同步。
- **四协议模型工具调用追踪与托盘请求记录**：网关与桌面端完整记录并展示 OpenAI Chat / Responses、Anthropic、Gemini 的声明工具数与触发工具调用明细，并将请求记录「工具调用」筛选扩展至模型工具调用；托盘小窗以固定高度分页的「请求记录」页签替换「本地服务」。

### Fixed

- **全部退出与自动 OTA 停服全链路加固**：修复「全部退出」未能彻底停止本地 `zenpie serve` 且在待更新状态下误取消已装弹后台 OTA 替换器的问题；停服流程调整为先断开 SSE 连接再依次执行 IPC `stop` → HTTP `/admin/shutdown` 兜底 → 超时核验非自身 PID 安全终结，并为 `zenpie serve` 退出加上有界 `shutdown_timeout(2s)`，避免 Windows 映像锁阻塞自动 OTA 替换。
- **全供应商思考强度系统性富化与上下文自动同步**：`models_dev` 补全取消硬编码厂商限制，支持任意 `<vendor>/<model>` 动态查询、计划/区域后缀剥离、跨目录回退、Meta Muse 全族规则与旧兜底缓存升级；桌面端与托盘修改上下文上限后自动重同步已接入 AI 工具配置并提醒已开会话重载生效。
- **缓存命中与写入统计修复**：统一兼容 `cache_write_tokens` / `cache_creation_tokens` / `cache_creation.ephemeral_*` 等缓存字段别名，采用非零优先与流式单调取大合并防尾包 `0` 覆盖，修正总输入归一化与无缓存数据时的展示口径。
- **技能库隔离、路由清晰化、实时流图与托盘计数**：按 `Capability` 严格隔离技能库与 MCP 粘贴/手动导入表单；将路由「请求处理顺序」按钮改为明确分段选中态并补充模拟试跑计数说明；请求动态流向画布改为严格实时并在空闲后自动退场；修复托盘技能计数误计空 `local/` 目录问题，并精准静默无害的 `gpui-kit-font-that-is-not-installed` 探针日志告警。

## [0.0.1] - 2026-12-10

### Added

- **统一单二进制架构 `zenpie`（ADR-0020）**：将桌面工作台与本地服务收敛为唯一可执行文件 `zenpie`（按 `zenpie`、`zenpie-gateway`、`zenpie-desktop` 三 crate 分层）。Windows 与 macOS 原生发行包默认运行 CLI，传入 `--gui` 或通过 `ZenPie.app` / 快捷方式 / 双击启动桌面界面并自动拉起本地服务；Linux 统一通过多架构 Docker 镜像 `ghcr.io/zenappdev/zenpie` 交付（`--no-default-features` 无头构建，零图形依赖）。
- **远程服务器一键配对与 `zenpie key` 密钥管理**：无头或 Docker 首次启动自动生成主密钥、初始管理密钥（`zpa_...`）与 AI 调用密钥（`zpk_...`），并在终端输出 `zenpie://connect?...` 配对链接；新增 `zenpie key list|add|pair|remove|rotate` 命令，桌面端顶栏切换器与 `Ctrl+K` 支持粘贴配对链接一键连接远程服务器并实时切换管理视图。
- **9 槽位插件体系与 7 分类双轴插件管理**：插件宿主扩展至 9 个槽位（`router`、`mcp`、`skills`、`protocol`、`provider`、`agent`、`tools`、`middleware`、`observer`），桌面端「插件管理」重构为「已安装的插件 / 插件市场」双轴视图与 7 类分类胶囊（全部、核心组件、模型供应商、AI 工具、实用工具、请求处理、用量统计），支持核心组件状态栏、实时安装状态关联与桌面本地仓库插件预览安装。
- **石墨原生桌面工作台、2D 工具分配矩阵与发现黄页**：默认启用纯净石墨主题（`GraphiteLight` / `GraphiteDark`，ADR-0008）与 `gpui-kit` `Presence` 动效（空闲帧零 CPU/GPU 占用）；重构双栏「模型供应商」、顶部切换「路由与转发」（含内联 `4×4` 接口格式兼容矩阵），在「MCP 服务」与「技能库」内置按 AI 工具逐列开关的 2D 分配矩阵、分类发现黄页与自动脱敏粘贴导入面板，并将全端界面文案统一为直白中文。
- **单二进制纯 Rust 自更新与跨设备同步**：内置基于四重流式 SHA-256 校验、进程退出等待与三振熔断对账的桌面/本地服务自更新，支持基于系统 `git` 的私有仓库多设备配置同步与本机 AI 工具配置差异预览、保格式写入与回滚。

### Changed

- **全工作区零 C 守门收紧与依赖/代码清理（ADR-0021）**：随着 CPUI 迁移彻底移除全平台 `freetype-sys` 例外与 Linux 图形 `-dev` 编译依赖；推进工作区 crate 与第三方依赖收敛，统一跨 crate 重复公共原语（递归清理、进程终止、推理强度阶梯、MCP 标识归一化、网络区域判定与百分比编码），将 `docstrata` 锁定至 `v3.0.0`，并同步刷新架构文档、架构图与 CI 配置。

- **全栈密码学与日志依赖瘦身**：核心、宿主与网关全栈保持零 C 编译（ADR-0012）；密码学原语统一收敛至 `graviola`（`zenpie-x::crypto`），以纯 `std` 按日滚动后台写盘器与 `tracing_subscriber::filter::Targets` 替代 `tracing-appender` 与正则过滤，桥接运行时日志至桌面实时流，并移除 `serde-saphyr`、`anyhow` 等单点依赖。
- **模块化拆分与永久质量门禁**：全仓代码按职责拆分为内聚子模块，并在 `[workspace.lints]` 与 `zenpie-deps-guard` 启用永久门禁：`dead_code = "deny"`、`mod_module_files = "deny"`、`unused_dependencies = "warn"`、零 `mod.rs`、零 `allow(...)` 属性以及单文本文件 `<= 1100` 行硬上限。

[Unreleased]: https://github.com/ZenAppDev/zenpie/compare/v0.0.6-rc.6...HEAD
[0.0.6-rc.6]: https://github.com/ZenAppDev/zenpie/compare/v0.0.6-rc.5...v0.0.6-rc.6
[0.0.5]: https://github.com/ZenAppDev/zenpie/compare/v0.0.4...v0.0.5
[0.0.4]: https://github.com/ZenAppDev/zenpie/compare/v0.0.3...v0.0.4
[0.0.3]: https://github.com/ZenAppDev/zenpie/compare/v0.0.2...v0.0.3
[0.0.2]: https://github.com/ZenAppDev/zenpie/compare/v0.0.1...v0.0.2
[0.0.1]: https://github.com/ZenAppDev/zenpie/releases/tag/v0.0.1
