//! 工作区分层表：`docs/architecture/01-architecture.md`「两个仓库怎么分工」一节的可执行版本。
//!
//! 用「允许集」而不是「禁止边」表达：新增 crate 时默认什么都依赖不了，
//! 必须显式登记才能连边。这样「两个仓库怎么分工」一节的意图（`zenpie-desktop` 只经管理 API 契约与网关通信、
//! 独立发版的契约 crate 不能反向依赖宿主）不会因为漏写一条禁止边而失效。

/// 一个 crate 在分层里的位置与它被允许依赖的下层。
#[derive(Debug, Clone, Copy)]
pub struct Layer {
    /// crate 名（与 `Cargo.toml` 的 `name` 一致）。
    pub name: &'static str,
    /// 分层说明，仅用于报错时给人看。
    pub role: &'static str,
    /// 允许依赖的 crate 名列表；不在列表里的任何工作区 crate 都视为违规。
    pub allows: &'static [&'static str],
}

/// L0：零内部依赖的基础 crate（系统原语）。
const L0: &[&str] = &[];

/// 整个分层表，从上到下即依赖方向（上层只能往下看）。
pub const LAYERS: &[Layer] = &[
    // ---------- L0 基础原语 ----------
    Layer {
        name: "zenpie-x",
        role: "三平台系统原语",
        allows: L0,
    },
    // ---------- L1 公开契约（独立发版，不得反向依赖任何宿主实现） ----------
    Layer {
        name: "zenpie-decl",
        role: "声明式界面与 SyncPlan 契约",
        allows: &["zenpie-x"],
    },
    Layer {
        name: "zenpie-abi",
        role: "WIT 绑定与稳定 ABI 契约",
        allows: &[],
    },
    Layer {
        name: "zenpie-api",
        role: "管理 API 契约",
        allows: &["zenpie-decl"],
    },
    // ---------- L2 运行时实现 ----------
    Layer {
        name: "zenpie-core",
        role: "网关双平面 / KeyPool / 加密存储",
        allows: &["zenpie-abi", "zenpie-decl", "zenpie-x"],
    },
    Layer {
        name: "zenpie-host",
        role: "插件加载器与能力槽位总线",
        allows: &["zenpie-abi", "zenpie-core", "zenpie-decl", "zenpie-x"],
    },
    // 插件作者 SDK（含可选 `testing` 合规测试套件）：只能看契约，看不到宿主实现，否则社区插件会绑死宿主版本。
    Layer {
        name: "zenpie-plugin",
        role: "插件作者 SDK（双端编译，含 testing 特性）",
        allows: &["zenpie-abi", "zenpie-decl"],
    },
    // ---------- L3 外壳与进程 ----------
    Layer {
        name: "zenpie-agent",
        role: "桌面端内嵌本地加载器与保格式配置同步",
        allows: &[
            "zenpie-abi",
            "zenpie-core",
            "zenpie-decl",
            "zenpie-host",
            "zenpie-plugin",
            "zenpie-x",
        ],
    },
    Layer {
        name: "zenpie-gateway",
        role: "网关库与运行时（无头、真零 C）",
        allows: &[
            "zenpie-abi",
            "zenpie-api",
            "zenpie-core",
            "zenpie-decl",
            "zenpie-host",
            "zenpie-x",
        ],
    },
    // 仓库自带的测试承载 crate：不对外发布，也不代表运行时结构。
    Layer {
        name: "zenpie-deps-guard",
        role: "架构守门测试（仅本仓库，不发布）",
        allows: &[],
    },
    Layer {
        name: "zenpie-e2e",
        role: "端到端测试承载 crate（仅本仓库，不发布）",
        allows: &[
            // Layer C：无头驱动 zenpie-desktop 的 daemonctl、内置 client 与能力中心矩阵（docs/architecture/05-e2e-testing.md 的「五层测试」一节）
            "zenpie-desktop",
            "zenpie-abi",
            "zenpie-agent",
            "zenpie-api",
            "zenpie-core",
            "zenpie-decl",
            "zenpie-host",
            "zenpie-plugin",
            "zenpie-x",
        ],
    },
    Layer {
        name: "zenpie-preview",
        role: "插件声明式界面与桌面页面离线预览工具（不发布）",
        allows: &["zenpie-decl", "zenpie-host", "zenpie-desktop"],
    },
    Layer {
        name: "desktop-model",
        role: "桌面端数据与状态模型",
        allows: &["zenpie-agent", "zenpie-api", "zenpie-decl", "zenpie-x"],
    },
    Layer {
        name: "desktop-widgets",
        role: "桌面端 CPUI 组件与视图辅助",
        allows: &[
            "desktop-model",
            "zenpie-agent",
            "zenpie-api",
            "zenpie-decl",
            "zenpie-x",
        ],
    },
    Layer {
        name: "desktop-pages",
        role: "桌面端 CPUI 页面与外壳视图",
        allows: &[
            "desktop-model",
            "desktop-widgets",
            "zenpie-agent",
            "zenpie-api",
            "zenpie-decl",
            "zenpie-x",
        ],
    },
    Layer {
        name: "zenpie-desktop",
        role: "cpui 桌面端外壳库",
        allows: &[
            "desktop-model",
            "desktop-pages",
            "desktop-widgets",
            "zenpie-agent",
            "zenpie-api",
            "zenpie-decl",
            "zenpie-x",
        ],
    },
    // 统一单二进制入口：组合 CLI/网关与可选 GUI（`gui` feature），
    // 核心隔离红线继续由 `zenpie-gateway` 与 `zenpie-desktop` 的严格分层保证。
    Layer {
        name: "zenpie",
        role: "统一单二进制入口（默认 CLI/网关，--gui 启动桌面）",
        allows: &[
            "zenpie-api",
            "zenpie-core",
            "zenpie-desktop",
            "zenpie-gateway",
            "zenpie-host",
            "zenpie-x",
        ],
    },
];

/// 按名字查一层。
pub fn layer_of(name: &str) -> Option<&'static Layer> {
    LAYERS.iter().find(|l| l.name == name)
}

/// `from` 是否允许依赖 `to`。
pub fn allowed(from: &str, to: &str) -> bool {
    layer_of(from).is_some_and(|l| l.allows.contains(&to))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_layer_is_unique() {
        let mut names: Vec<&str> = LAYERS.iter().map(|l| l.name).collect();
        names.sort_unstable();
        let count = names.len();
        names.dedup();
        assert_eq!(names.len(), count, "分层表里有重复 crate");
    }

    #[test]
    fn no_layer_allow_lists_unknown_crates() {
        for layer in LAYERS {
            for allowed in layer.allows {
                assert!(
                    layer_of(allowed).is_some(),
                    "{} 允许依赖未知 crate {allowed}",
                    layer.name
                );
            }
        }
    }

    #[test]
    fn no_cycles() {
        // 分层是 DAG：若 from 允许 to，则 to 不得（直接或间接）允许 from。
        fn reaches<'a>(start: &'a str, target: &str, seen: &mut Vec<&'a str>) -> bool {
            if start == target {
                return true;
            }
            if seen.contains(&start) {
                return false;
            }
            seen.push(start);
            match layer_of(start) {
                Some(l) => l
                    .allows
                    .iter()
                    .copied()
                    .any(|next| reaches(next, target, seen)),
                None => false,
            }
        }
        for layer in LAYERS {
            for to in layer.allows {
                let mut seen = Vec::new();
                assert!(
                    !reaches(to, layer.name, &mut seen),
                    "{} ↔ {to} 构成环",
                    layer.name
                );
            }
        }
    }

    /// 「两个仓库怎么分工」一节的红线逐条固化。
    #[test]
    fn section_8_red_lines() {
        assert!(!allowed("zenpie-desktop", "zenpie-core"));
        assert!(!allowed("zenpie-desktop", "zenpie-gateway"));
        assert!(!allowed("zenpie-desktop", "zenpie-host"));
        assert!(!allowed("zenpie-desktop", "zenpie-plugin"));
        assert!(!allowed("zenpie-desktop", "zenpie"));
        // D5：桌面端内嵌本地加载器，这条必须允许。
        assert!(allowed("zenpie-desktop", "zenpie-agent"));
        // zenpie-gateway 不得碰本地加载器与图形外壳。
        assert!(!allowed("zenpie-gateway", "zenpie-agent"));
        assert!(!allowed("zenpie-gateway", "zenpie-desktop"));
        assert!(!allowed("zenpie-gateway", "zenpie"));
        // 独立发版的契约 crate 不能反向依赖宿主。
        assert!(!allowed("zenpie-decl", "zenpie-host"));
        assert!(!allowed("zenpie-plugin", "zenpie-host"));
        assert!(!allowed("zenpie-abi", "zenpie-core"));
    }
}
