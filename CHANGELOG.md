# Changelog

## [Unreleased]

## [0.4.8] - 2026-12-10

- **纯插件瘦身与多源黄页外置（ADR-0019）**：彻底移除宿主内置 `mcp_hub.rs`、`catalog_cache.rs`、旧版内置 MCP/Skills 开关与硬编码黄页抓取器，将多源 MCP 黄页（精选 / Official Registry / Glama / Smithery）与 `skills.sh`/GitHub 发现分别委托给外部 `mcp-hub`（`1.2.0`）与 `skills-hub`（`1.2.0`）插件；保留宿主 `HttpPolicy` 复检、有界预览摘要缓存与防篡改加密确认落盘原语，`LocalHost` 接入统一 HTTP 传输并保留固定提交拉取与 SHA-256 审计，旧配置启动时单向无损迁移至 `plugin_settings["mcp-hub"]["default"]`。
- **推理期原生与插件模拟混合联网搜索（WebSearch）**：新增全局与按供应商的 `WebSearchMode`（`auto` / `native_only` / `emulate` / `off`）及 `GET/PUT /api/v1/web-search/policy`，在模型目录结构化声明原生搜索能力与协议怪癖；推理管线支持四协议原生直通、同协议合成历史清洗、`x-zenpie-searching` 防环门禁以及调用激活 `Slot::Mcp` 插件的有界多轮搜索模拟回环（附流式引用与追踪遥测），桌面端「常规设置」新增紧凑模式切换器。
- **双向霓虹充能实时流向画布与界面精简**：用量与请求日志流向画布升级为四阶段双向霓虹充能动效（`Agent → 网关 → 模型` 去程青色充能与 `模型 → 网关 → Agent` 回程翠绿光脉，失败弹回珊瑚红，空闲零帧耗与零模拟流量）；全桌面端侧栏、总览、常规设置、托盘与快捷浮层清理冗余 `:3625` 端口状态标签，MCP 黄页抽屉新增多来源筛选标签与署名标注。

## [0.4.7] - 2026-12-10

- **MCP 与 Skills 中枢解耦为独立插件并开放只读 `$ZENPIE_SKILLS/` 原语（ADR-0018）**：新增只读 `$ZENPIE_SKILLS/` 虚拟路径（仅限 `skills` 槽位）与 `Manifest.replaces` 迁移声明，Skills 设置改传元数据以按需读取正文与资产，MCP 精选目录改为从官方插件仓拉取并保留离线兜底；旧版内置 MCP/搜索配置启动时自动镜像迁移至 `plugin_settings["mcp-hub"]["default"]`，桌面端按槽位动态解析并在未安装插件时提供一键前往插件中心入口。
- **全供应商 `models.dev` 思考强度动态补全与规范英文档位**：网关新增 6 小时 TTL 的 `models.dev` 思考能力缓存与原厂优先矩阵，覆盖 `zenmux`/`provider-std`/`minimax` 等全供应商及带前缀模型名，推理前执行档位钳制并按各协议（OpenAI Chat/Responses、Anthropic、Gemini）精准注入与关闭思考参数；桌面端与 AI 工具统一展示 `off`/`minimal`/`low`/`medium`/`high`/`xhigh`/`max` 规范英文档位，切换模型时就近对齐而非跳至最高档。
- **旧版 `0.1.0 -> 1.0.x` 插件更新诊断与托盘右键一键直更**：支持在本地 `plugin.toml` 匹配官方订阅源时提供一键切换官方源，依据 `replaces` 识别更名插件（如 `protocol-hub` → `protocol-bridge`）并给出替代安装入口；桌面端与托盘共享 OTA 更新快照缓存避免重复检查，托盘右键菜单与「本地服务」更新项支持单次点击直接下载、优雅排空 `zenpied` 并重启应用，客户端已是最新时自动执行无权限扩张的安全插件更新。
- **Windows 托盘零延迟常驻复用、零滚动条与紧凑外观皮肤改版**：Windows 托盘弹窗与右键菜单改为常驻隐藏窗口复用（保留 D3D11/DXGI 管线与字体图集，消除混合显卡冷启动卡顿），锁定 `392px` 固定高度与任务栏稳定停靠消除切页漂移，并将窗口定位移出 GPUI 可变借用周期以清零运行期报错；全桌面端移除可见滚动条改为翻页/平滑滚动，外观设置重构为 `960×640` 单屏紧凑 6×2 主题网格与 4×3 顶栏快捷皮肤浮层。
- **AI 工具真实二进制检测、一键上下文切换与路由/代理表单修复**：`LocalHost` 改为严格基于可执行文件探测本机已装 AI 工具（覆盖 `PATH` 与常见非 `PATH` 安装路径，不再因残留配置文件或已启用适配器插件误判未装工具），「AI 工具」页、总览、路由策略与托盘仅展示真实检出的工具并提供「重新检测」与行内一键上下文窗口切换；同步修复插件抽屉原生态跳转、代理输入被后台刷新覆盖、供应商调用预算计时与模型 `supports_images` 透传。
- **非对话推理协议同协议透传（`embeddings` / `rerank` / `systemone`）**：`zenpied` 推理面新增 `POST /v1/embeddings`、`POST /v1/rerank` 与 `POST /v1/systemone` 端点，支持以同一把网关 API Key 复用多密钥池轮换、跨候选故障切换、安全域门禁、中间件/观察者管线、单跳对等联邦与 JSON 用量追踪；强制同协议直通（零跨协议转换、零 `reasoning_effort` 注入、同名模型原始字节透传与 `BodyHandle` 流式回传），供应商模型目录从 `supported_apis` 自动识别透传协议并原地自愈 `auto_discovered` 路由，桌面端在向编程 Agent 同步配置时自动剔除纯透传模型以避免污染对话模型列表。

## [0.4.6] - 2026-12-10

- **12 套主题、10 种强调色、7 套字体方案与按需开源字体下载**：主题预设从 6 套扩展至 12 套（新增暖纸书卷、暮咖暖黑、北欧冰蓝、午夜深蓝、晚霞渐变与樱雾渐变，渐变主题保留当前明暗极性），强调色扩展至 10 种（160 组配色全量通过 WCAG AA 校验）；新增 7 套精选字体方案（5 套系统预装组合 + `Inter`/`JetBrains Mono`/`LXGW WenKai` 等按需下载的 SIL OFL 开源字体，实时检测本机已装字体并热加载至 `~/.zenpie/data/fonts/`，无需重启）；顶栏 `已更新到 vX.Y.Z` 提示在 8 秒后或点击后自动收起，不覆盖新版本下载/重启提示。
- **插件安全自动更新、旧版 `0.x -> 1.0.x` 更新识别与详情抽屉换行**：严格遵循 ADR-0013 来源绑定与 Stage 0 权限审查，支持仅依赖 `plugin.toml` 的 `repository` 字段识别缺失 `plugin-state/<id>.json` 的旧版插件更新（`0.x -> 1.0.x`）并升级更新摘要缓存至 v2；新增「自动更新安全插件」开关与一键安全更新，无权限扩张且非 `rust-dylib` 升级时直接应用，权限扩张或新装插件仍强制弹窗确认；修复插件详情抽屉 `DeclNode::KeyValue` 长文本横向溢出裁剪。
- **ZenMux 管理密钥配额提示、百余模型无截断滚动与路由二级导航**：修复 `GET /api/v1/providers/quota?configured_only=true` 在仅配置主推理池时隐藏独立管理密钥池提示的问题（兼容声明式 `quota_pool` 与旧版错误提示池名提取），用量页按 `(plugin_id, quota_pool)` 去重展示；系统性修复 Taffy Flexbox 下的滚动折叠并移除路由候选/别名与模型列表的硬编码截断，支持 100+ 供应商模型流畅滚动；重构「路由与限制」为内部二级左侧导航栏，区分自定义路线与默认折叠的自动同步路线。
- **AI 工具自适应思考强度与纯真实流量画布**：「AI 工具」与「上下文与思考强度」仅展示已安装工具插件及已有策略覆盖，移除未安装工具占位与「未检测到其他工具」栏；统一思考强度文案为「思考强度（关闭 / 极低 / 低 / 中 / 高 / 极高 / 最高）」，支持按模型真实能力自动切换并默认最高支持档位、对非思考模型隐藏档位；请求日志实时流向画布仅渲染真实请求中出现过的 Agent 与供应商节点，无流量时展示简洁待机罗盘。
- **Windows 托盘浮层精修与退出重开网关稳定性**：托盘浮层与右键菜单按 HiDPI 坐标左对齐停靠于托盘图标正上方，内容紧凑贴合高度并消除底部留白；修复 Windows 托盘浮层激活与点击外部自动关闭；加固 Windows Named Pipe IPC、带界关闭排空、退出时提前释放单实例端点、单飞启动排队与 `session.rs` 退避重试，修复退出后立刻重开桌面端时界面卡在「未就绪」的问题；同步修复非 macOS 平台 `autostart.rs` 的 `dead_code` 告警。
- **macOS 原生登录项自启与后台归属修复**：macOS 13+ 发行包改用原生 `SMAppService.mainApp` 注册到系统「登录时打开」，正确展示 `ZenPie.app` 名称与图标，启动时自动迁移并清理旧版 `~/Library/LaunchAgents/*.plist`，并通过 `NSAppleEventManager` 识别登录项启动以静默进入菜单栏托盘；兜底 LaunchAgent plist 补充 `AssociatedBundleIdentifiers`、`.app` 补充 `CFBundleDisplayName`，消除系统「后台 App 活动」回退显示签名作者名与默认图标的问题。
- **跨协议转换边界与原生 Responses 路由加固**：当供应商 `supported_apis` 声明支持 `responses` 时自动补齐 `openai_responses` 以命中原生 `/v1/responses` 路由；按协议安全降级警告门控转换后的 `reasoning_effort` 注入，并在联邦节点跨协议转发时透传清洗后的请求头。
- **桌面端托盘点击、插件详情抽屉与路由字段修复**：修复 macOS 点击托盘图标误触发主窗口重开的问题（保留 Dock 重开）；保持插件详情检查器视图状态并加固加载门控与配置可达性，保留路由决策字段，并将官方协议插件引用同步为 `protocol-bridge`。

## [0.4.5] - 2026-12-09

- **模型供应商两级主从视图与可选配额凭据**：将「模型供应商」重构为品牌家族 + 区域/计费方案两级主从布局，统一主次操作按钮层级，支持通用可选配额/附加凭据池管理与模型开关抽屉即时同步。
- **端到端模型过滤、去重与 AI 工具页分栏对齐**：在网关目录（`/v1/models`、`/v1beta/models`、`/v1/federation/catalog`、`/api/v1/providers/models`）与桌面端选型器过滤已停用模型与未配置供应商，删除 KeyPool 最后一把 Key 时即时淘汰缓存模型与自动路由，消除单配置供应商的重复条目，并固定 AI 工具行分栏宽度。
- **请求日志实时流向画布与列表滚动修复**：在「用量与请求日志」新增实时 `Agent -> ZenPie -> Provider` 轨道流向画布，同时修复画布下方请求日志列表与「插件中心」页面/抽屉在 Flex 布局下的滚动折叠问题。
- **四协议转换矩阵与接入指引**：在「路由与限制」页提供 4 协议 12 组互转矩阵、协议转换详情抽屉与网关接入代码片段，清晰呈现同协议直通、异构转换与降级模式。
- **托盘空闲内存回收与 Windows 弹窗圆角修复**：最小化或关闭到托盘时销毁主窗口并延后脱离 D3D11/VSync、`--minimized` 直接无头进入托盘、空闲期节流 SSE 并触发 `mimalloc` 与工作集回收；Windows 托盘浮层与右键菜单改用透明无边框 `WS_POPUP` 并清除根底色，消除圆角外方角与 8px DWM 残影。
- **OTA 升级后自动对齐本机 `zenpied` 版本**：在桌面端启动、`DaemonCtl::start()`、Windows 自安装与全部 OTA 退出路径自动检测旧版运行中 `zenpied`，完整等待 IPC、回环端口与 Windows 镜像句柄释放后拉起新版二进制，无需手动重启网关服务。
- **MCP / Skills 顶栏总开关与联网搜索源弹窗修复**：关闭 MCP / Skills 总开关时同步停用外部独占插件并支持编辑内置回退行；联网搜索添加/编辑弹窗自动隐藏已添加的单实例内置引擎、为多实例 SearXNG 生成唯一 ID、校验 ID 与 URL、自动绑定初始 Key 并保留匿名 `pool: null` 与删除清空状态。
- **发布流水线稳定性**：在 Windows 发布 runner 缺少 `unzip` 时自动提供基于 Python 标准库 `zipfile` 的回退垫片，确保 `cargo-auditable` 安装与全平台产物构建稳定。

## [0.4.4] - 2026-12-09

- **桌面端 Google Material 3 全面改版与系统托盘**：重构全部桌面端页面（总览、模型与供应商、Agent 接入、MCP、技能库、用量与请求详情、运行日志、插件管理、网关节点与通用设置）与可折叠二级侧栏，新增 6 套主题（实体双色、原生磨砂与半透明渐变）、7 种 WCAG AA 强调色、自定义 UI/等宽字体与 `90–125%` 文本缩放；Windows 与 macOS 新增系统托盘、关闭最小化到托盘、左键 `440px` 磨砂快捷浮层与右键 `248px` 自绘磨砂菜单（区分「仅退出界面」与「全部退出」）。
- **内置四大核心中枢与 `zenpie-decl 1.1`（ADR-0014）**：`zenpied` 内置纯 Rust 路由引擎、MCP 与联网搜索 Hub 及 OpenAI Chat / OpenAI Responses / Anthropic / Gemini 四协议 12 组兜底转换，`zenpie-agent` 内置 Skills Hub（POSIX 相对路径分离远端锁入与本机技能，自动迁移压缩旧内联数据）；全新安装默认关闭内置 MCP 与技能库入口（按需一键启用，外部独占插件显式激活时仍优先接管）；`zenpie-decl` 以加法兼容方式新增 `1.1` 类型化配置、动作与状态 Schema。
- **网关模型治理与观测增强**：新增供应商模型可见性开关、模型级上下文窗口上限与推理强度配置、通用多 Key 池与路由策略配置、请求详情追踪及网络代理/日志管理 API。
- **Windows `~/.zenpie/bin/` 自安装与单实例体验**：发布版 `zenpie-desktop.exe` 首次启动自动原子安装到 `~/.zenpie/bin/` 并创建桌面与开始菜单快捷方式（设 `ZENPIE_NO_INSTALL=1` 可保持便携模式），`zenpie-desktop` 与 `zenpied` 均嵌入 Windows PE 图标资源，支持单实例拉起聚焦与 `--minimized` 静默开机自启。
- **0.x OTA 更新修复、本机网络代理与滚动日志**：修复 0.x 预发布版本的 OTA 更新识别与非阻塞检查状态；新增统一本机网络代理配置 `~/.zenpie/config/network.toml`（排除出跨设备 Git 同步）与按日滚动运行日志 `~/.zenpie/logs/`（默认保留 7 个文件）；精简工作区重复依赖并统一归档与 TLS 辅助实现。

## [0.4.3] - 2026-12-09

- 修复桌面端「插件中心」独占能力槽位漏展示 `protocol` 的问题：在「独占能力槽位」页补齐 `protocol`（网关）槽位的当前状态、停用与候选切换入口，并在「全部已安装」页统一走原子切换激活与独占槽位卸载风险提示；同步补齐 `zenpie-plugin-test` 独占槽位互斥校验与跨 crate 一致性测试。
- 优化发布流水线与官方 Docker 镜像：关闭镜像构建 provenance attestation，并将主 CI 工作流规范命名为 `.github/workflows/ci.yml`。

## [0.4.2] - 2026-12-09

- 新增 M×N 跨协议转换与独占 `protocol` 槽位（Core Wasm ABI `1.1`，ADR-0010）：宿主同时兼容 ABI `1.0` 与 `1.1` 插件；配合官方 `protocol-hub` 插件与新版 `router-core`，支持 OpenAI Chat、OpenAI Responses、Anthropic Messages 与 Gemini 之间全量非流式/流式 SSE 互转、同协议零拷贝直通、异构 Failover、有损降级（`best_effort` / `strict`）及对等联邦兜底转换。
- 面向插件和工具作者：契约 crate `zenpie-abi`、`zenpie-plugin`、`zenpie-plugin-test` 与 `zenpie-api` 独立升级至 `1.1.0`（`zenpie-decl` 保持 `1.0.0`），新增 `abi_section_1_1!`、`export_1_1!`、`protocol` 槽位接口常量与协议转换管理面查询契约；所有现有 ABI `1.0` 插件继续原样兼容。
- 桌面端与管理面新增协议转换视图：新增 `GET /api/v1/protocol/status` 与 `PUT /api/v1/protocol/config`，在「模型与路由」页面展示当前生效的协议转换插件、支持的协议对矩阵与降级模式开关，并接入跨设备配置同步。

## [0.4.1] - 2026-12-09

- 正式退役 ABI 0.1（ADR-0011）：宿主统一执行 Core Wasm ABI `1.0`，不再加载 `0.1` 过渡期插件；官方插件仓同步发布 15 个 `1.0.0` 正式插件包。
- 桌面端界面与工作流全面重构：升级应用主骨架与主题视觉、双宿主插件中心、供应商与 KeyPool 抽屉、逐 Agent 接管与维度开关（支持合并/全量接管及 Zed 钥匙串同步）以及完整的跨设备 Git 同步设置页。
- 供应商模型自动发现与 MCP 服务管理：新增上游 `/models` 自动与手动发现引擎（30 分钟磁盘 SWR 缓存、SingleFlight 去重与增量路由同步），以及内置精选 MCP 目录、自定义 HTTP/stdio MCP 服务 CRUD 与连通性测试。
- 实时 Token、Prompt Cache 与 TTFT 遥测：推理管线在零延迟透传的同时提取首字延迟、Token 用量及缓存读写统计，经 SSE 零轮询推送至桌面端「用量与日志」视图。
- 运行时性能与 Windows 零外部运行库依赖（ADR-0012）：`zenpied` 与 `zenpie-desktop` 接入 `mimalloc` 全局分配器与 Fat LTO 发布优化，Windows MSVC 产物经 `vc-ltl` 链接系统内置 CRT 消除 `VCRUNTIME140.dll` 依赖，核心库 `zenpie-core` / `zenpie-host` 继续保持零 C 零豁免守门。
- 官方 Docker 镜像：每次发版同步推送多架构（`linux/amd64` + `linux/arm64`）无头 `zenpied` 镜像 `ghcr.io/zenappdev/zenpie/zenpied:vX.Y.Z`；GitHub 上标为 Latest 的版本额外打上 `:latest`。容器以无头模式运行，需通过 `ZENPIE_MASTER_KEY` 或数据卷内已有的 `master.key` 提供主密钥。

## [0.4.0] - 2026-12-09

- 本地优先持久化与多层缓存：桌面端与网关目录统一收敛到 `~/.zenpie/`（自动无损迁移旧目录），新增本地持久化状态、条件刷新（ETag / SWR）与 Single-Flight 共享缓存，插件中心首帧零阻塞并支持离线兜底与损坏分级自愈。
- 中间件洋葱拦截链与异步观察者管线：`zenpied` 推理管线接入多例 `middleware.*` 洋葱拦截链（支持 `BodyHandle` 零拷贝透传/改写与 `fail_open`/`fail_closed` 策略隔离）及异步只读 `observer.*` 扇出总线，桌面端提供对应配置视图。
- 跨设备配置与四维 Profile 安全同步：基于用户自有私有 Git 仓库与系统 `git` CLI 零 C 实现多机配置同步，支持可选 `enc:sync:v1:` 端到端凭据加密、跨 OS 路径变量解耦、三方哈希冲突裁决及 CLI / 桌面端设置页管理。
- 一键发现 MCP 与 Skills：MCP 页面支持直连 Official MCP Registry 搜索并一键接入 Streamable HTTP 服务（含版本核对、凭据加密与按 Agent 授权）；Skills 页面支持从 `skills.sh` 与 GitHub 仓库发现、按提交哈希审查文件并经显式确认后安装。
- 原生 Gemini 协议与供应商配额：`zenpied` 推理面原生接入 Gemini `/v1beta/models/*:generateContent` 与 `:streamGenerateContent`（含路径模型改写、单跳联邦透传与原生 `User-Agent` / 非鉴权头透传）；新增 `GET /api/v1/providers/quota` 与桌面端「用量与日志」按需刷新配额卡片，配合插件仓新版 `provider-std`、`provider-glm`、`provider-minimax`、`provider-opendesign`、`provider-zenmux` 开箱即用。
- Windows 体验与 OTA 自更新修复：`zenpie-desktop.exe` 切换为 Windows GUI 子系统彻底消除启动黑框，全部后台子进程统一启用 `CREATE_NO_WINDOW`；修复 Windows OTA 句柄继承挂起、锁定备份兜底、系统代理回退及无头 `zenpied` 重启参数透传。
- macOS 安装包与公证：`.dmg` 新增 Retina 拖拽安装背景与 Finder 窗口图标排版，发布产物接入 Apple Developer ID 代码签名与官方公证。

## [0.3.0] - 2026-12-08

- 插件接口定版 1.0：插件 ABI、声明式界面协议和管理 API 从这一版起按语义化版本演进，1.x 内只新增、不删改，插件作者不必再为宿主小版本升级重新编译。新的插件 SDK 产出的插件声明 `abi_version = "1.0"`，需要本版或更新的宿主。
- 已发布的插件继续可用：`abi_version = "0.1"` 的插件不需要重新编译，本版宿主照常加载，这种兼容会保留到 2.0。插件仓的官方插件会随后以 1.0 重新发版，旧宿主上它们会显示为「需要升级宿主」，不会被推送更新。
- 面向插件和工具作者：`zenpie-abi`、`zenpie-decl`、`zenpie-api`、`zenpie-plugin`、`zenpie-plugin-test` 的版本号独立为 1.0.0，不再跟随宿主版本变化。这些 crate 里的结构体都可以用 `..Default::default()` 构造，以后新增字段不会让你的代码编译失败。

## [0.2.0] - 2026-12-08

- 新增多实例对等联邦：在「节点与联邦」里关联其他机器上的 `zenpied`，本机即可调用对端的模型和 MCP 工具。只汇聚一跳，不会经过对端再转给第三个节点；节点之间按本机、内网、远端划分安全域，默认不允许请求回退到更外层的节点。桌面端顶栏可以切换到任意受管节点，直接查看和编辑它的 Provider、KeyPool 与插件。命令行对应 `zenpied peers list|add|remove|probe`。
- 社区插件：没有 `registry.json` 的单插件 GitHub 仓库也能直接安装（读取其 Release 里的 `.zenpie-plugin` 和 `.sha256`）。router、mcp、skills 这类同时只能启用一个的插件，可以在插件中心或用 `zenpied plugins switch <id>` 一键切换。
- 插件开发工具：`zenpie-plugin-test` 提供 `FakeHost` 和 7 项合规检查；新增 `zenpie-preview`，离线校验 `plugin.toml` 并预览声明式页面。界面声明里出现旧版宿主不认识的节点时，会显示为占位框，不影响其他部分。
- 对等节点上的 MCP 工具改由本机 MCP 页面统一管理：每个节点占一行，可以选择给哪些 Agent 用、静态还是动态加载。新关联的节点默认对所有 Agent 隐藏，需要手动分配。需要 `mcp-hub` 0.3.0 或更高版本；旧版本 `mcp-hub` 下对等节点的工具不会出现。
- 新增安全域 Profile：把「只允许本机和公司内网」这类规则存成一个 Profile，多把 API Key 绑定后改一处即可同时收紧。Key 的实际可用范围是它自身限制和 Profile 的交集。
- 「用量与日志」新增跨节点请求追踪：按请求 ID 把本机和对端节点的记录串成一条调用链，显示每一跳的状态和耗时。对端节点需要先在「节点与联邦」里纳入直管，才会显示它内部的各跳。
- 其他节点的管理 Key 改存系统钥匙串（macOS 钥匙串、Windows 凭据管理器、Linux Secret Service）。Linux 上没有 Secret Service 时仍写在本地 `0600` 文件里。设置环境变量 `ZENPIE_SECRET_STORE=file` 可以强制只用文件。
- 路由插件 `router-core` 0.2.0（需要本版宿主）：路由候选可以直接指向对等节点；支持逻辑别名，把 `claude-sonnet-4-5` 这类无前缀模型名绑定到某个节点的模型；「允许跨安全域回退」开关可以设在整个路由组上，也可以设在单个候选上。

## [0.1.1] - 2026-12-08

- 联网搜索不再是单独的插件：搜索工具 `web_search` / `fetch` 改由 MCP 插件提供，在桌面端 MCP 页面里配置搜索源、Key 和可以使用它的 Agent。新加的搜索工具默认对所有 Agent 隐藏，需要手动分配。`fetch` 通过搜索服务商的正文抽取接口获取网页内容，不允许抓取本机或内网地址。
- 插件接口变更：取消独立的 `websearch` 槽位，按旧接口编写的联网搜索插件不能再加载。
- 升级提示：已安装 `websearch-hub` 0.1.0 的用户，升级后该插件会因槽位不受支持而停止加载，原有搜索源设置和 Key 不会自动迁移。请把 `mcp-hub` 更新到 0.2.0 或更高版本，在 MCP 页面重新添加搜索源和 Key，并把 `web_search` / `fetch` 分配给需要的 Agent。

## [0.1.0] - 2026-12-08

### Added

- **纯 Rust 微内核插件加载器（Zero-C）**：基于 `wasmi` 的 Core Wasm 插件沙箱与 7 阶段生命周期（Stage 0 清单与联合 SHA-256 → Stage 2 信任账本与独占槽位守门 → Stage 4 静态校验 → Stage 6 无中断热重载 → Stage 7 崩溃探针隔离与安全模式），零 C/C++ 编译依赖（`CC=/usr/bin/false` 验证通过）。
- **双端口网关守护进程 `zenpied`**：独立推理面（`127.0.0.1:3625`，OpenAI `/v1/chat/completions`、Anthropic `/v1/messages` 与聚合 `/mcp`）与管理面（`127.0.0.1:3626`，`X-Zenpie-Admin-Key` + SSE 事件流）；内置加密 KeyPool（随机 / 轮询 / 故障转移与 429/401 冷却隔离）、本机安全 IPC、`zenpied mcp` stdio 桥接、`zenpied plugins install --dev` / `remove` 与多架构零 C `Dockerfile`。
- **本地 Agent 接入宿主 `zenpie-agent`**：`Plan-Only` 声明式配置变更计划、原生 LCS 逐行 Diff 预览、SHA-256 确认原子落盘、自动快照与一键回滚，兼容 `claude` / `codex` / `opencode` / `pi` / `zed` / `dsh` 及 `skills-hub`。
- **原生跨平台桌面端 `zenpie-desktop`（gpui）**：三区侧栏与四套标准页面模板、总览 / 模型与 KeyPool / Agent 接入 / 能力中心矩阵 / 插件中心 / 用量与日志 / 通用设置全实景接入、`⌘K / Ctrl+K` 命令面板、三平台单实例锁与用户级开机自启。
- **插件自发现、热更新与纯 Rust 双进程 OTA**：官方/社区多源 `registry.json`（ETag / 304 / 离线缓存）、Stage 0 权限 Diff 原生审批、热重载失败自动回滚（保留 `data/`）；以及四重校验、持久化暂存、三振熔断与三平台原子替换的桌面端和无头 `zenpied` 自更新闭环。

[Unreleased]: https://github.com/ZenAppDev/zenpie/compare/v0.4.8...HEAD
[0.4.8]: https://github.com/ZenAppDev/zenpie/compare/v0.4.7...v0.4.8
[0.4.7]: https://github.com/ZenAppDev/zenpie/compare/v0.4.6...v0.4.7
[0.4.4]: https://github.com/ZenAppDev/zenpie/compare/v0.4.3...v0.4.4
[0.4.2]: https://github.com/ZenAppDev/zenpie/compare/v0.4.1...v0.4.2
[0.4.1]: https://github.com/ZenAppDev/zenpie/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/ZenAppDev/zenpie/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/ZenAppDev/zenpie/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/ZenAppDev/zenpie/compare/v0.1.1...v0.2.0
[0.1.1]: https://github.com/ZenAppDev/zenpie/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/ZenAppDev/zenpie/releases/tag/v0.1.0
[0.4.3]: https://github.com/ZenAppDev/zenpie/compare/v0.4.2...v0.4.3
[0.4.5]: https://github.com/ZenAppDev/zenpie/compare/v0.4.4...v0.4.5
[0.4.6]: https://github.com/ZenAppDev/zenpie/compare/v0.4.5...v0.4.6
