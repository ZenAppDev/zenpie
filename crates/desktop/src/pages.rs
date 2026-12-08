//! 4 套标准页面模板的视图模型（02-layout.md §3、§4）与 M0 原型数据。
//!
//! M0 的目标是「主骨架与 4 套模板三平台实跑」：数据先用贴近线框图的原型数据，
//! 接入管理 API（`zenpie-client`）与插件声明（`zenpie-decl`）是 M2 的工作。
//! 插件声明的节点树经 [`DeclNode`] 渲染，未知节点降级为占位框（02-layout.md §5）。

use zenpie_decl::{DeclNode, LoadMode, PageLayout};

use crate::shell::{CapabilityPlugin, PageId};

/// 真实运行状态（只有它们能用彩色，02-layout.md §1.1）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// 正常 / 已同步 / 在线。
    Ok,
    /// 冷却 / 漂移 / 待确认。
    Warn,
    /// 失效 / 离线 / 隔离。
    Error,
    /// 未启用 / 未检测到。
    Idle,
}

/// MasterDetail 左列表的一行。
#[derive(Debug, Clone, PartialEq)]
pub struct ListRow {
    /// 标题。
    pub title: String,
    /// 副行摘要（如 `2 个 Agent · 动态渐进`）。
    pub summary: String,
    /// 状态点。
    pub status: Status,
}

/// MasterDetail 右侧详情。
#[derive(Debug, Clone, PartialEq)]
pub struct Detail {
    /// 条目名。
    pub title: String,
    /// 单行来源路径 / 地址（等宽）。
    pub source: String,
    /// 是否启用。
    pub enabled: bool,
    /// 无框横向 Tab。
    pub tabs: Vec<String>,
    /// `AgentTargets`：是否「指定 Agent」以及各 Agent 勾选状态。
    pub targets_specific: bool,
    /// Agent 勾选网格。
    pub agents: Vec<(String, bool)>,
    /// `LoadMode`。
    pub load_mode: LoadMode,
    /// 加载模式说明行。
    pub load_hint: String,
    /// 插件额外声明的节点（可能含未知节点）。
    pub decl: Vec<DeclNode>,
}

/// 模板 A。
#[derive(Debug, Clone, PartialEq)]
pub struct MasterDetailPage {
    /// 列表搜索框占位文字。
    pub search_placeholder: String,
    /// 3 态分段筛选。
    pub filters: [String; 3],
    /// 列表。
    pub rows: Vec<ListRow>,
    /// 选中行。
    pub selected: usize,
    /// 详情。
    pub detail: Detail,
}

/// 模板 B 的一张卡片。
#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    /// 名称。
    pub name: String,
    /// 右上角单行文字状态。
    pub status_text: String,
    /// 状态。
    pub status: Status,
    /// 副行：版本与主配置路径（等宽）。
    pub path: String,
    /// 4 项接管维度开关：模型 / MCP / Skills / 指令。
    pub toggles: [bool; 4],
    /// 底行摘要。
    pub summary: String,
    /// 唯一动作。
    pub action: String,
}

/// 模板 B。
#[derive(Debug, Clone, PartialEq)]
pub struct GridCardsPage {
    /// 卡片。
    pub cards: Vec<Card>,
    /// 抽屉（打开时）。
    pub drawer: Option<Drawer>,
}

/// 右侧抽屉（`Plan-Only` Diff 审批，02-layout.md §4.2）。
#[derive(Debug, Clone, PartialEq)]
pub struct Drawer {
    /// 标题。
    pub title: String,
    /// 副标题（等宽路径）。
    pub subtitle: String,
    /// 同步开关与来源。
    pub switches: Vec<(String, bool, String)>,
    /// Diff 行：`(+/-/空格, 文本)`。
    pub diff: Vec<(char, String)>,
}

/// 表单控件。
#[derive(Debug, Clone, PartialEq)]
pub enum Control {
    /// 开关。
    Switch(bool),
    /// 连通分段控件：选项与选中下标。
    Segmented(Vec<String>, usize),
    /// 单行文本（只读展示）。
    Text(String),
}

/// 模板 C 的一行。
#[derive(Debug, Clone, PartialEq)]
pub struct FormRow {
    /// 左标签。
    pub label: String,
    /// 控件。
    pub control: Control,
    /// 下行说明。
    pub help: String,
}

/// 模板 C。
#[derive(Debug, Clone, PartialEq)]
pub struct FormSettingsPage {
    /// 分组：标题 + 行。
    pub groups: Vec<(String, Vec<FormRow>)>,
    /// 未保存修改数（> 0 时浮现吸底操作条）。
    pub dirty: usize,
}

/// 模板 D 的一个指标。
#[derive(Debug, Clone, PartialEq)]
pub struct Metric {
    /// 名称。
    pub label: String,
    /// 数值（`tabular-nums`）。
    pub value: String,
    /// 单行对比说明。
    pub note: String,
    /// 状态。
    pub status: Status,
}

/// 模板 D。
#[derive(Debug, Clone, PartialEq)]
pub struct DashboardPage {
    /// 3–4 列指标带。
    pub metrics: Vec<Metric>,
    /// 趋势图标题。
    pub chart_title: String,
    /// 趋势数据。
    pub series: Vec<f64>,
    /// 明细表列。
    pub columns: Vec<String>,
    /// 明细表行。
    pub rows: Vec<Vec<String>>,
}

/// 一页的内容。
#[derive(Debug, Clone, PartialEq)]
pub enum PageContent {
    /// 模板 A。
    MasterDetail(MasterDetailPage),
    /// 模板 B。
    GridCards(GridCardsPage),
    /// 模板 C。
    FormSettings(FormSettingsPage),
    /// 模板 D。
    Dashboard(DashboardPage),
    /// 未知模板：整页显示升级提示。
    Unsupported,
}

impl PageContent {
    /// 该内容对应的模板。
    pub fn layout(&self) -> PageLayout {
        match self {
            PageContent::MasterDetail(_) => PageLayout::MasterDetail,
            PageContent::GridCards(_) => PageLayout::GridCards,
            PageContent::FormSettings(_) => PageLayout::FormSettings,
            PageContent::Dashboard(_) => PageLayout::Dashboard,
            PageContent::Unsupported => PageLayout::Unknown,
        }
    }
}

const AGENTS: [&str; 6] = ["opencode", "claude", "codex", "pi", "dsh", "zed"];

fn s(v: &str) -> String {
    v.to_string()
}

/// M0 原型：已激活的独占总控插件。
pub fn demo_capabilities() -> Vec<CapabilityPlugin> {
    vec![
        CapabilityPlugin {
            plugin_id: s("mcp-hub"),
            slot: s("mcp"),
            label: s("MCP"),
            layout: PageLayout::MasterDetail,
        },
        CapabilityPlugin {
            plugin_id: s("skills-hub"),
            slot: s("skills"),
            label: s("Skills"),
            layout: PageLayout::MasterDetail,
        },
        CapabilityPlugin {
            plugin_id: s("websearch-hub"),
            slot: s("websearch"),
            label: s("WebSearch"),
            layout: PageLayout::MasterDetail,
        },
    ]
}

fn mcp_page() -> MasterDetailPage {
    MasterDetailPage {
        search_placeholder: s("搜索服务或工具…"),
        filters: [s("全部"), s("静态"), s("动态")],
        rows: vec![
            ListRow {
                title: s("Context7"),
                summary: s("2 个 Agent · 动态渐进"),
                status: Status::Ok,
            },
            ListRow {
                title: s("GitHub MCP"),
                summary: s("4 个 Agent · 静态常驻"),
                status: Status::Ok,
            },
            ListRow {
                title: s("Local Memory"),
                summary: s("已停用"),
                status: Status::Idle,
            },
        ],
        selected: 0,
        detail: Detail {
            title: s("Context7 文档检索"),
            source: s("streamable-http · https://mcp.context7.com/mcp"),
            enabled: true,
            tabs: vec![
                s("连接与认证"),
                s("分发与加载"),
                s("工具目录 (12)"),
                s("测试"),
            ],
            targets_specific: true,
            agents: AGENTS
                .iter()
                .map(|a| (s(a), matches!(*a, "opencode" | "claude" | "pi")))
                .collect(),
            load_mode: LoadMode::Dynamic,
            load_hint: s(
                "动态模式仅暴露检索入口，命中后展开完整 Schema 并懒启动。静态约 3,400 tokens / 动态仅索引约 120 tokens",
            ),
            decl: vec![
                DeclNode::KeyValue {
                    label: s("传输"),
                    value: s("streamable-http"),
                },
                DeclNode::KeyValue {
                    label: s("工具数"),
                    value: s("12"),
                },
                // 新版插件的节点：旧版桌面端降级为占位框，其余节点照常渲染
                DeclNode::Unknown,
            ],
        },
    }
}

fn websearch_page() -> MasterDetailPage {
    MasterDetailPage {
        search_placeholder: s("搜索供应商…"),
        filters: [s("全部"), s("静态"), s("动态")],
        rows: vec![
            ListRow {
                title: s("Tavily"),
                summary: s("4 个 Key · 依次试错"),
                status: Status::Warn,
            },
            ListRow {
                title: s("Exa"),
                summary: s("2 个 Key · 轮询"),
                status: Status::Ok,
            },
            ListRow {
                title: s("Brave"),
                summary: s("1 个 Key · 随机"),
                status: Status::Ok,
            },
        ],
        selected: 0,
        detail: Detail {
            title: s("Tavily"),
            source: s("https://api.tavily.com/search"),
            enabled: true,
            tabs: vec![s("Key 池"), s("分发与加载"), s("测试")],
            targets_specific: false,
            agents: AGENTS.iter().map(|a| (s(a), true)).collect(),
            load_mode: LoadMode::Static,
            load_hint: s("静态模式直接向勾选的 Agent 暴露 web_search / fetch 工具。"),
            decl: vec![DeclNode::Table {
                columns: vec![s("#"), s("备注"), s("Key 掩码"), s("优先级"), s("实时状态")],
                rows: vec![
                    vec![
                        s("1"),
                        s("主账号 Key"),
                        s("tvly-••••••9f2a"),
                        s("1"),
                        s("● 正常"),
                    ],
                    vec![
                        s("2"),
                        s("备用 Key A"),
                        s("tvly-••••••3c18"),
                        s("2"),
                        s("● 正常"),
                    ],
                    vec![
                        s("3"),
                        s("免费额度 B"),
                        s("tvly-••••••7b04"),
                        s("3"),
                        s("◐ 冷却 38s"),
                    ],
                    vec![
                        s("4"),
                        s("测试旧 Key"),
                        s("tvly-••••••11de"),
                        s("4"),
                        s("✕ 401 失效"),
                    ],
                ],
            }],
        },
    }
}

fn skills_page() -> MasterDetailPage {
    MasterDetailPage {
        search_placeholder: s("搜索技能…"),
        filters: [s("全部"), s("静态"), s("动态")],
        rows: vec![
            ListRow {
                title: s("frontend-design"),
                summary: s("3 个 Agent · 动态渐进"),
                status: Status::Ok,
            },
            ListRow {
                title: s("gh-cli"),
                summary: s("6 个 Agent · 静态常驻"),
                status: Status::Ok,
            },
        ],
        selected: 0,
        detail: Detail {
            title: s("frontend-design"),
            source: s("~/.agents/skills/frontend-design/SKILL.md"),
            enabled: true,
            tabs: vec![s("分发与加载"), s("L1 轻索引"), s("附属资产")],
            targets_specific: true,
            agents: AGENTS
                .iter()
                .map(|a| (s(a), matches!(*a, "claude" | "codex" | "pi")))
                .collect(),
            load_mode: LoadMode::Dynamic,
            load_hint: s("L1 轻索引 → 命中载入 L2 正文 → 按需读取 L3 脚本。"),
            decl: Vec::new(),
        },
    }
}

fn models_page() -> MasterDetailPage {
    MasterDetailPage {
        search_placeholder: s("搜索供应商或模型…"),
        filters: [s("全部"), s("订阅"), s("API Key")],
        rows: vec![
            ListRow {
                title: s("OpenAI"),
                summary: s("3 个 Key · 轮询"),
                status: Status::Ok,
            },
            ListRow {
                title: s("Anthropic"),
                summary: s("2 个 Key · 依次试错"),
                status: Status::Warn,
            },
            ListRow {
                title: s("DeepSeek"),
                summary: s("1 个 Key"),
                status: Status::Ok,
            },
        ],
        selected: 0,
        detail: Detail {
            title: s("OpenAI"),
            source: s("provider-std · https://api.openai.com/v1"),
            enabled: true,
            tabs: vec![s("Key 池"), s("模型"), s("路由组"), s("测试")],
            targets_specific: false,
            agents: AGENTS.iter().map(|a| (s(a), true)).collect(),
            load_mode: LoadMode::Static,
            load_hint: s("路由组 default-group：失败时回退到 Anthropic。"),
            decl: Vec::new(),
        },
    }
}

fn agents_page(drawer: bool) -> GridCardsPage {
    let card = |name: &str,
                status: Status,
                text: &str,
                path: &str,
                toggles: [bool; 4],
                summary: &str,
                action: &str| Card {
        name: s(name),
        status_text: s(text),
        status,
        path: s(path),
        toggles,
        summary: s(summary),
        action: s(action),
    };
    GridCardsPage {
        cards: vec![
            card(
                "opencode",
                Status::Ok,
                "已同步",
                "v0.9 · ~/.config/opencode/opencode.json",
                [true; 4],
                "3 MCP · 5 Skills · WebSearch",
                "配置与同步",
            ),
            card(
                "claude",
                Status::Warn,
                "配置漂移",
                "v1.x · ~/.claude/settings.json",
                [true; 4],
                "2 MCP · 4 Skills · WebSearch",
                "查看差异",
            ),
            card(
                "codex",
                Status::Ok,
                "已同步",
                "v0.4 · ~/.codex/config.toml",
                [true, true, false, true],
                "2 MCP · 指令规则",
                "配置与同步",
            ),
            card(
                "pi",
                Status::Ok,
                "已同步",
                "v0.30 · ~/.pi/agent/settings.json",
                [true; 4],
                "4 MCP · 6 Skills",
                "配置与同步",
            ),
            card(
                "dsh",
                Status::Idle,
                "未检测到",
                "~/.dsh/config.yaml",
                [false; 4],
                "未接管",
                "检测",
            ),
            card(
                "zed",
                Status::Ok,
                "已同步",
                "v0.200 · ~/.config/zed/settings.json",
                [true, true, false, false],
                "1 MCP",
                "配置与同步",
            ),
        ],
        drawer: drawer.then(|| Drawer {
            title: s("claude · Claude Code"),
            subtitle: s("v1.x · ~/.claude/settings.json"),
            switches: vec![
                (s("模型路由"), true, s("本地实例 · default-group")),
                (s("MCP 接入"), true, s("聚合网关 /mcp（2 静态 · 5 动态）")),
                (s("Skills"), true, s("4 项（2 静态直链 · 2 动态渐进）")),
                (s("WebSearch"), true, s("已分配（动态模式）")),
                (s("指令规则"), true, s("~/.claude/CLAUDE.md（受管区块）")),
            ],
            diff: vec![
                (' ', s("▸ ~/.claude/settings.json  (+4 / -1)")),
                ('-', s("  \"baseUrl\": \"https://api.anthropic.com\"")),
                ('+', s("  \"baseUrl\": \"http://127.0.0.1:3625\"")),
                (
                    ' ',
                    s("▸ ~/.claude/CLAUDE.md  (受管块更新 · 保留手写 42 行)"),
                ),
            ],
        }),
    }
}

fn plugins_page() -> GridCardsPage {
    let card =
        |name: &str, status: Status, text: &str, path: &str, summary: &str, action: &str| Card {
            name: s(name),
            status_text: s(text),
            status,
            path: s(path),
            toggles: [false; 4],
            summary: s(summary),
            action: s(action),
        };
    GridCardsPage {
        cards: vec![
            card(
                "router-core",
                Status::Ok,
                "已激活",
                "wasm · ZenAppDev/zenpie-plugins",
                "独占 · router",
                "切换",
            ),
            card(
                "mcp-hub",
                Status::Ok,
                "已激活",
                "wasm · ZenAppDev/zenpie-plugins",
                "独占 · mcp",
                "切换",
            ),
            card(
                "websearch-hub",
                Status::Warn,
                "待确认",
                "wasm · 权限扩张：api.exa.ai",
                "独占 · websearch",
                "审阅权限",
            ),
            card(
                "provider-std",
                Status::Ok,
                "已激活",
                "wasm · ZenAppDev/zenpie-plugins",
                "多例 · provider",
                "设置",
            ),
            card(
                "agent-codex",
                Status::Ok,
                "已激活",
                "wasm · ZenAppDev/zenpie-plugins",
                "多例 · agent",
                "设置",
            ),
            card(
                "native-accel",
                Status::Error,
                "已隔离",
                "rust-dylib · 初始化崩溃",
                "多例 · middleware",
                "查看并处理",
            ),
        ],
        drawer: None,
    }
}

fn settings_page() -> FormSettingsPage {
    let row = |label: &str, control: Control, help: &str| FormRow {
        label: s(label),
        control,
        help: s(help),
    };
    FormSettingsPage {
        groups: vec![
            (
                s("网关"),
                vec![
                    row(
                        "推理面端口",
                        Control::Text(s("127.0.0.1:3625")),
                        "供 Agent 访问 /v1/* 与 /mcp。",
                    ),
                    row(
                        "管理面端口",
                        Control::Text(s("127.0.0.1:3626")),
                        "桌面端经 X-Zenpie-Admin-Key 鉴权访问。",
                    ),
                    row(
                        "开机自启",
                        Control::Switch(true),
                        "以用户级服务驻留，免管理员权限。",
                    ),
                ],
            ),
            (
                s("插件"),
                vec![
                    row(
                        "允许原生动态库",
                        Control::Switch(false),
                        "rust-dylib 插件与宿主同进程运行；远端无头实例默认关闭。",
                    ),
                    row(
                        "调度策略",
                        Control::Segmented(vec![s("随机"), s("轮询"), s("依次试错")], 1),
                        "模型与搜索 Key 池的默认调度策略。",
                    ),
                ],
            ),
            (
                s("外观"),
                vec![row(
                    "主题",
                    Control::Segmented(vec![s("跟随系统"), s("浅色"), s("深色")], 0),
                    "遵守系统「减少动态效果」偏好。",
                )],
            ),
            (
                s("应用更新"),
                vec![
                    row(
                        "启动与每日检查更新",
                        Control::Switch(true),
                        "仅向公开 GitHub Releases 发起只读 HTTPS 请求，零遥测。",
                    ),
                    row(
                        "自动后台下载已校验更新包",
                        Control::Switch(false),
                        "关闭时仅在顶栏素净提示新版本，点击「下载更新」后才拉取二进制。",
                    ),
                ],
            ),
        ],
        dirty: 2,
    }
}

fn overview_page() -> DashboardPage {
    let m = |label: &str, value: &str, note: &str, status: Status| Metric {
        label: s(label),
        value: s(value),
        note: s(note),
        status,
    };
    DashboardPage {
        metrics: vec![
            m("本地实例", "在线", "/healthz 3 ms", Status::Ok),
            m("Agent 同步", "4 / 6", "claude 配置漂移", Status::Warn),
            m("能力插件", "3", "MCP · Skills · WebSearch", Status::Ok),
            m("今日请求", "12,480", "较昨日 +8.2%", Status::Ok),
        ],
        chart_title: s("近 14 天请求量"),
        series: vec![
            6.2, 7.1, 6.8, 8.4, 9.0, 7.7, 8.8, 10.2, 11.0, 9.6, 10.8, 11.9, 12.1, 12.5,
        ],
        columns: vec![s("时间"), s("Agent"), s("模型"), s("耗时"), s("Tokens")],
        rows: vec![
            vec![
                s("10:42:18"),
                s("claude"),
                s("claude-sonnet"),
                s("1.8 s"),
                s("4,210"),
            ],
            vec![
                s("10:41:57"),
                s("codex"),
                s("gpt-5"),
                s("2.4 s"),
                s("3,902"),
            ],
            vec![
                s("10:41:30"),
                s("pi"),
                s("deepseek-v3"),
                s("0.9 s"),
                s("1,288"),
            ],
            vec![
                s("10:40:02"),
                s("opencode"),
                s("gpt-5-mini"),
                s("0.6 s"),
                s("842"),
            ],
        ],
    }
}

fn usage_page() -> DashboardPage {
    let mut page = overview_page();
    page.metrics.truncate(3);
    page.metrics[0] = Metric {
        label: s("本月请求"),
        value: s("284,193"),
        note: s("峰值 18:00–20:00"),
        status: Status::Ok,
    };
    page.chart_title = s("近 14 天 Tokens（百万）");
    page
}

/// 某页的原型内容。`drawer` 只对 Agent 接入页生效（打开 Diff 审批抽屉）。
pub fn demo_page(page: &PageId, drawer: bool) -> PageContent {
    match page {
        PageId::Overview => PageContent::Dashboard(overview_page()),
        PageId::Usage => PageContent::Dashboard(usage_page()),
        PageId::Models => PageContent::MasterDetail(models_page()),
        PageId::Agents => PageContent::GridCards(agents_page(drawer)),
        PageId::Plugins => PageContent::GridCards(plugins_page()),
        PageId::Settings => PageContent::FormSettings(settings_page()),
        PageId::Capability(id) => match id.as_str() {
            "mcp-hub" => PageContent::MasterDetail(mcp_page()),
            "skills-hub" => PageContent::MasterDetail(skills_page()),
            "websearch-hub" => PageContent::MasterDetail(websearch_page()),
            _ => PageContent::Unsupported,
        },
    }
}

/// 声明式节点到渲染组件的映射（02-layout.md §5）。
#[derive(Debug, Clone, PartialEq)]
pub enum DeclRender {
    /// 键值对行。
    KeyValue(String, String),
    /// 紧凑表格。
    Table(Vec<String>, Vec<Vec<String>>),
    /// 未知节点：`UnsupportedNodeBox`。
    Unsupported,
    /// 其余节点先以单行文字呈现（M0 只覆盖原型用到的节点）。
    Other(String),
}

/// 把一个节点映射成渲染种类。`#[non_exhaustive]` 的新变体一律按未知节点降级。
pub fn decl_render(node: &DeclNode) -> DeclRender {
    match node {
        DeclNode::KeyValue { label, value } => DeclRender::KeyValue(label.clone(), value.clone()),
        DeclNode::Table { columns, rows } => DeclRender::Table(columns.clone(), rows.clone()),
        DeclNode::Section { title, .. } => DeclRender::Other(title.clone()),
        DeclNode::Meter { label, value } => {
            DeclRender::Other(format!("{label} {:.0}%", value * 100.0))
        }
        DeclNode::Chart { title, .. } => DeclRender::Other(title.clone()),
        DeclNode::Link { label, .. } => DeclRender::Other(label.clone()),
        DeclNode::Form { .. } => DeclRender::Other("表单".to_string()),
        _ => DeclRender::Unsupported,
    }
}
