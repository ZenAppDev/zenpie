#[derive(Debug, Clone, Copy)]
pub struct Layer {
    pub name: &'static str,
    pub role: &'static str,
    pub allows: &'static [&'static str],
}

const L0: &[&str] = &[];

pub const LAYERS: &[Layer] = &[
    Layer {
        name: "zenpie-x",
        role: "三平台系统原语",
        allows: L0,
    },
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
    Layer {
        name: "zenpie-core",
        role: "网关双平面 / KeyPool / 加密存储",
        allows: &["zenpie-abi", "zenpie-api", "zenpie-decl", "zenpie-x"],
    },
    Layer {
        name: "zenpie-host",
        role: "插件加载器与能力槽位总线",
        allows: &["zenpie-abi", "zenpie-core", "zenpie-decl", "zenpie-x"],
    },
    Layer {
        name: "zenpie-plugin",
        role: "插件作者 SDK（双端编译，含 testing 特性）",
        allows: &["zenpie-abi", "zenpie-decl"],
    },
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
    Layer {
        name: "zenpie-deps-guard",
        role: "架构守门测试（仅本仓库，不发布）",
        allows: &[],
    },
    Layer {
        name: "zenpie-e2e",
        role: "端到端测试承载 crate（仅本仓库，不发布）",
        allows: &[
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
    Layer {
        name: "zenpie",
        role: "统一单二进制入口（serve 无头网关，--tray 独立托盘，--gui 主界面）",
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

pub fn layer_of(name: &str) -> Option<&'static Layer> {
    LAYERS.iter().find(|l| l.name == name)
}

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

    #[test]
    fn section_8_red_lines() {
        assert!(!allowed("zenpie-desktop", "zenpie-core"));
        assert!(!allowed("zenpie-desktop", "zenpie-gateway"));
        assert!(!allowed("zenpie-desktop", "zenpie-host"));
        assert!(!allowed("zenpie-desktop", "zenpie-plugin"));
        assert!(!allowed("zenpie-desktop", "zenpie"));
        assert!(allowed("zenpie-desktop", "zenpie-agent"));
        assert!(!allowed("zenpie-gateway", "zenpie-agent"));
        assert!(!allowed("zenpie-gateway", "zenpie-desktop"));
        assert!(!allowed("zenpie-gateway", "zenpie"));
        assert!(!allowed("zenpie-decl", "zenpie-host"));
        assert!(!allowed("zenpie-plugin", "zenpie-host"));
        assert!(!allowed("zenpie-abi", "zenpie-core"));
    }
}
