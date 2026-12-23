use crate::ui::components::ContainerDynExt;
use cpui::Ui;
use cpui_icons::IconName;

use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, hairline_h, label, mono_text, pointer_on_hover, segmented_control, surface_card, weight,
};

const REMOTE_OPS_STATE_KEY: &str = "settings-remote-ops-guide-state";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum RemoteOpsMode {
    #[default]
    Docker,
    Binary,
}

impl RemoteOpsMode {
    const LABELS: [&'static str; 2] = ["Docker 容器", "直接运行"];

    const fn index(self) -> usize {
        match self {
            Self::Docker => 0,
            Self::Binary => 1,
        }
    }

    const fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::Binary,
            _ => Self::Docker,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum RemoteOpsTab {
    #[default]
    Deploy,
    Keys,
    PluginsAndRecovery,
    EnvVars,
}

impl RemoteOpsTab {
    const LABELS: [&'static str; 4] = ["部署与启停", "配对与密钥", "插件与排障", "环境变量"];

    const fn index(self) -> usize {
        match self {
            Self::Deploy => 0,
            Self::Keys => 1,
            Self::PluginsAndRecovery => 2,
            Self::EnvVars => 3,
        }
    }

    const fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::Keys,
            2 => Self::PluginsAndRecovery,
            3 => Self::EnvVars,
            _ => Self::Deploy,
        }
    }
}

#[derive(Debug, Clone, Default)]
struct RemoteOpsGuideState {
    mode: RemoteOpsMode,
    tab: RemoteOpsTab,
    last_copied_id: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct OpsCommandItem {
    pub(super) id: &'static str,
    pub(super) title: &'static str,
    pub(super) summary: &'static str,
    pub(super) command: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct OpsEnvItem {
    pub(super) name: &'static str,
    pub(super) example: &'static str,
    pub(super) description: &'static str,
}

const DOCKER_DEPLOY_COMMANDS: &[OpsCommandItem] = &[
    OpsCommandItem {
        id: "docker-run",
        title: "启动远程服务器容器",
        summary: "映射 AI 接口端口 3625 与管理接口端口 3626，并将配置与密钥持久化到 zenpie-data 卷（跨网部署可追加 -e ZENPIE_PUBLIC_HOST=<IP或域名>）。",
        command: "docker run -d --name zenpie --restart unless-stopped -p 3625:3625 -p 3626:3626 -v zenpie-data:/data ghcr.io/zenappdev/zenpie:latest",
    },
    OpsCommandItem {
        id: "docker-logs",
        title: "查看首次启动配对串与实时日志",
        summary: "首次启动自动生成主密钥，并在日志中打印一次包含 zenpie://connect?... 的连接信息框；日常可用于跟踪运行日志。",
        command: "docker logs -f zenpie",
    },
    OpsCommandItem {
        id: "docker-status",
        title: "查看服务运行状态",
        summary: "输出实例 ID、版本号、监听端口、当前请求数与安全模式状态。",
        command: "docker exec zenpie zenpie status",
    },
    OpsCommandItem {
        id: "docker-restart",
        title: "重启远程服务容器",
        summary: "修改配置或处理异常后重启容器，/data 卷中的密钥与数据不受影响。",
        command: "docker restart zenpie",
    },
    OpsCommandItem {
        id: "docker-compose-upgrade",
        title: "升级镜像并重建（Docker Compose）",
        summary: "容器镜像默认禁用进程内自更新；使用 docker-compose.yml 部署时通过拉取最新镜像平滑升级。",
        command: "docker compose pull && docker compose up -d",
    },
];

const BINARY_DEPLOY_COMMANDS: &[OpsCommandItem] = &[
    OpsCommandItem {
        id: "bin-serve",
        title: "启动无头远程服务",
        summary: "监听 0.0.0.0:3625（AI 接口）与 0.0.0.0:3626（管理接口），首次空库启动自动生成主密钥并输出配对串（无头模式默认关闭本地 stdio MCP）。",
        command: "zenpie serve --headless --inference-addr 0.0.0.0:3625 --admin-addr 0.0.0.0:3626",
    },
    OpsCommandItem {
        id: "bin-status",
        title: "查看服务运行状态",
        summary: "经本机 IPC 查询实例 ID、版本号、监听端口、当前请求数与安全模式状态。",
        command: "zenpie status",
    },
    OpsCommandItem {
        id: "bin-stop",
        title: "优雅停止服务",
        summary: "等待当前在途请求完成后安全退出进程，避免中断正在生成的回答。",
        command: "zenpie stop",
    },
    OpsCommandItem {
        id: "bin-update",
        title: "检查并安装新版本",
        summary: "校验官方发布包并替换当前可执行文件；若交由 systemd 等服务管理器重启，可追加 --no-relaunch。",
        command: "zenpie update check && zenpie update apply --yes",
    },
    OpsCommandItem {
        id: "bin-update-auto",
        title: "查看或开关空闲自动更新",
        summary: "省略参数查看当前策略；追加 --on 开启网关空闲自动重启更新，追加 --off 关闭。",
        command: "zenpie update auto",
    },
];

const DOCKER_KEY_COMMANDS: &[OpsCommandItem] = &[
    OpsCommandItem {
        id: "docker-key-pair",
        title: "重新生成一键连接配对串",
        summary: "同时签发新的管理密钥与 AI 调用密钥并输出 zenpie://connect?...；经 Caddy / Nginx 同域反代时可将 --url 改为 https://ai.example.com。",
        command: "docker exec zenpie zenpie key pair --url https://ai.example.com:3626 --label desktop",
    },
    OpsCommandItem {
        id: "docker-key-list",
        title: "列出全部管理密钥与 AI 调用密钥",
        summary: "查看已签发的管理密钥（adm_...）和 AI 调用密钥（key_...）ID 与备注；追加 --json 可用于脚本解析。",
        command: "docker exec zenpie zenpie key list",
    },
    OpsCommandItem {
        id: "docker-key-add",
        title: "签发新密钥（AI 调用 / 管理）",
        summary: "默认 --api 仅允许调用 /v1/* 与 /mcp；改为 --admin 可签发管理密钥（zpa_...），明文仅本次显示。",
        command: "docker exec zenpie zenpie key add --api --label laptop",
    },
    OpsCommandItem {
        id: "docker-key-rotate",
        title: "轮换指定密钥",
        summary: "保留原备注与访问范围限制，签发新密钥并立即吊销旧密钥。",
        command: "docker exec zenpie zenpie key rotate <key-id>",
    },
    OpsCommandItem {
        id: "docker-key-remove",
        title: "吊销指定密钥",
        summary: "立即吊销不再使用的管理密钥或 AI 调用密钥（服务运行中走 IPC，停服时自动回退离线修改）。",
        command: "docker exec zenpie zenpie key remove <key-id>",
    },
];

const BINARY_KEY_COMMANDS: &[OpsCommandItem] = &[
    OpsCommandItem {
        id: "bin-key-pair",
        title: "重新生成一键连接配对串",
        summary: "同时签发新的管理密钥与 AI 调用密钥并输出 zenpie://connect?...；经 Caddy / Nginx 同域反代时可将 --url 改为 https://ai.example.com。",
        command: "zenpie key pair --url https://ai.example.com:3626 --label desktop",
    },
    OpsCommandItem {
        id: "bin-key-list",
        title: "列出全部管理密钥与 AI 调用密钥",
        summary: "查看已签发的管理密钥（adm_...）和 AI 调用密钥（key_...）ID 与备注；追加 --json 可用于脚本解析。",
        command: "zenpie key list",
    },
    OpsCommandItem {
        id: "bin-key-add",
        title: "签发新密钥（AI 调用 / 管理）",
        summary: "默认 --api 仅允许调用 /v1/* 与 /mcp；改为 --admin 可签发管理密钥（zpa_...），明文仅本次显示。",
        command: "zenpie key add --api --label laptop",
    },
    OpsCommandItem {
        id: "bin-key-rotate",
        title: "轮换指定密钥",
        summary: "保留原备注与访问范围限制，签发新密钥并立即吊销旧密钥。",
        command: "zenpie key rotate <key-id>",
    },
    OpsCommandItem {
        id: "bin-key-remove",
        title: "吊销指定密钥",
        summary: "立即吊销不再使用的管理密钥或 AI 调用密钥（服务运行中走 IPC，停服时自动回退离线修改）。",
        command: "zenpie key remove <key-id>",
    },
];

const DOCKER_RECOVERY_COMMANDS: &[OpsCommandItem] = &[
    OpsCommandItem {
        id: "docker-plugins-list",
        title: "查看已安装插件与启用状态",
        summary: "列出远程服务器上已安装的插件版本、槽位分类与运行状态。",
        command: "docker exec zenpie zenpie plugins list",
    },
    OpsCommandItem {
        id: "docker-plugins-update",
        title: "检查并更新常规插件",
        summary: "检查已安装插件的新版本，并一键更新无需新增权限的常规插件；涉及新权限的插件需核对 SHA-256 后确认。",
        command: "docker exec zenpie zenpie plugins check-updates && docker exec zenpie zenpie plugins update --yes-unchanged-perms",
    },
    OpsCommandItem {
        id: "docker-peers-list",
        title: "检查服务器已连接的转发节点",
        summary: "列出该远程服务器已配置的下游转发节点与健康状态；单节点探活可执行 zenpie peers probe <id>。",
        command: "docker exec zenpie zenpie peers list",
    },
    OpsCommandItem {
        id: "docker-safemode-status",
        title: "查看安全模式与异常停用插件",
        summary: "服务若在 60 秒内多次非正常退出会自动进入安全模式；该命令可查看当前是否受限以及被隔离的插件。",
        command: "docker exec zenpie zenpie safe-mode --state-dir /data/state status",
    },
    OpsCommandItem {
        id: "docker-safemode-clear",
        title: "退出安全模式（或恢复单个插件）",
        summary: "排查完成后清除安全模式标记并重启容器生效；若仅需恢复某个被隔离插件，将末尾 clear 改为 release <plugin-id>。",
        command: "docker exec zenpie zenpie safe-mode --state-dir /data/state clear",
    },
];

const BINARY_RECOVERY_COMMANDS: &[OpsCommandItem] = &[
    OpsCommandItem {
        id: "bin-plugins-list",
        title: "查看已安装插件与启用状态",
        summary: "列出远程服务器上已安装的插件版本、槽位分类与运行状态。",
        command: "zenpie plugins list",
    },
    OpsCommandItem {
        id: "bin-plugins-update",
        title: "检查并更新常规插件",
        summary: "检查已安装插件的新版本，并一键更新无需新增权限的常规插件；涉及新权限的插件需核对 SHA-256 后确认。",
        command: "zenpie plugins check-updates && zenpie plugins update --yes-unchanged-perms",
    },
    OpsCommandItem {
        id: "bin-peers-list",
        title: "检查服务器已连接的转发节点",
        summary: "列出该远程服务器已配置的下游转发节点与健康状态；单节点探活可执行 zenpie peers probe <id>。",
        command: "zenpie peers list",
    },
    OpsCommandItem {
        id: "bin-safemode-status",
        title: "查看安全模式与异常停用插件",
        summary: "服务若在 60 秒内多次非正常退出会自动进入安全模式；如自定义了 --home，请将状态目录替换为对应 <home>/state。",
        command: "zenpie safe-mode --state-dir ~/.zenpie/state status",
    },
    OpsCommandItem {
        id: "bin-safemode-clear",
        title: "退出安全模式（或恢复单个插件）",
        summary: "排查完成后清除安全模式标记并重启服务生效；若仅需恢复某个被隔离插件，将末尾 clear 改为 release <plugin-id>。",
        command: "zenpie safe-mode --state-dir ~/.zenpie/state clear",
    },
];

const ENV_VARS: &[OpsEnvItem] = &[
    OpsEnvItem {
        name: "ZENPIE_HOME",
        example: "ZENPIE_HOME=/data",
        description: "配置、密钥、插件与日志根目录（Docker 镜像默认 /data，直接运行默认 ~/.zenpie）。",
    },
    OpsEnvItem {
        name: "ZENPIE_PUBLIC_HOST",
        example: "ZENPIE_PUBLIC_HOST=ai.example.com",
        description: "指定对外可访问的服务器 IP 或域名，生成首次启动配对串时优先使用该地址。",
    },
    OpsEnvItem {
        name: "ZENPIE_ZONE",
        example: "ZENPIE_ZONE=intranet",
        description: "声明当前服务器网络范围：local（本机）、intranet（局域网）或 external（公网）。",
    },
    OpsEnvItem {
        name: "ZENPIE_ENV",
        example: "ZENPIE_ENV=公司GPU服务器",
        description: "环境备注标签（如 公司 / 家里 / 云服务器），便于在桌面端快速区分多台节点。",
    },
    OpsEnvItem {
        name: "ZENPIE_LOG",
        example: "ZENPIE_LOG=info",
        description: "控制日志输出级别（如 info / debug / warn，Docker 镜像默认 info）。",
    },
    OpsEnvItem {
        name: "ZENPIE_MASTER_KEY",
        example: "ZENPIE_MASTER_KEY=<主密钥>",
        description: "可选：注入固定主密钥；未设置时首次启动会自动生成 0600 权限的主密钥文件。",
    },
    OpsEnvItem {
        name: "ZENPIE_ADMIN_KEY",
        example: "ZENPIE_ADMIN_KEY=zpa_...",
        description: "可选：预置引导管理密钥，适合容器编排或自动化脚本在首次启动时固定凭据。",
    },
    OpsEnvItem {
        name: "ZENPIE_ALLOW_STDIO_MCP",
        example: "ZENPIE_ALLOW_STDIO_MCP=1",
        description: "无头模式默认关闭本地命令行 stdio MCP；设为 1 后允许运行受管 stdio MCP 进程。",
    },
    OpsEnvItem {
        name: "ZENPIE_NO_UPDATE",
        example: "ZENPIE_NO_UPDATE=1",
        description: "禁用进程内自更新（Docker 镜像默认已开启，交由容器镜像更新流程统一升级）。",
    },
];

pub(super) fn commands_for(mode: RemoteOpsMode, tab: RemoteOpsTab) -> &'static [OpsCommandItem] {
    match (mode, tab) {
        (RemoteOpsMode::Docker, RemoteOpsTab::Deploy) => DOCKER_DEPLOY_COMMANDS,
        (RemoteOpsMode::Binary, RemoteOpsTab::Deploy) => BINARY_DEPLOY_COMMANDS,
        (RemoteOpsMode::Docker, RemoteOpsTab::Keys) => DOCKER_KEY_COMMANDS,
        (RemoteOpsMode::Binary, RemoteOpsTab::Keys) => BINARY_KEY_COMMANDS,
        (RemoteOpsMode::Docker, RemoteOpsTab::PluginsAndRecovery) => DOCKER_RECOVERY_COMMANDS,
        (RemoteOpsMode::Binary, RemoteOpsTab::PluginsAndRecovery) => BINARY_RECOVERY_COMMANDS,
        (_, RemoteOpsTab::EnvVars) => &[],
    }
}

pub(super) fn env_vars() -> &'static [OpsEnvItem] {
    ENV_VARS
}

impl ShellView {
    pub(super) fn settings_remote_ops_card(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let mut state: RemoteOpsGuideState = ui.local_mut(
            REMOTE_OPS_STATE_KEY,
            RemoteOpsGuideState::default,
            std::mem::take,
        );
        let mut copied_toast: Option<String> = None;

        surface_card(ui, &p).gap(0.0).show(|ui| {
            ui.row()
                .w_fill()
                .px(20.0)
                .py(14.0)
                .items_center()
                .justify_between()
                .gap(12.0)
                .show(|ui| {
                    ui.column().min_w(0.0).gap(3.0).show(|ui| {
                        label(ui, type_scale::GROUP, p.text_primary, "部署与运维指令");
                        label(
                            ui,
                            type_scale::CAPTION,
                            p.text_tertiary,
                            "AI 接口端口 3625 · 管理接口端口 3626",
                        );
                    });
                    if let Some(idx) =
                        segmented_control(ui, &p, &RemoteOpsMode::LABELS, state.mode.index())
                    {
                        state.mode = RemoteOpsMode::from_index(idx);
                        state.last_copied_id = None;
                    }
                });

            hairline_h(ui, &p);

            ui.row().w_fill().px(20.0).pt(10.0).pb(4.0).items_center().show(|ui| {
                ui.row().items_center().gap(22.0).show(|ui| {
                    for (idx, title) in RemoteOpsTab::LABELS.iter().enumerate() {
                        let active = state.tab.index() == idx;
                        let (_, resp) = ui
                            .column()
                            .pt(4.0)
                            .gap(7.0)
                            .items_center()
                            .show_with_response(|ui| {
                                label(
                                    ui,
                                    type_scale::SUB,
                                    if active { p.accent_text } else { p.text_secondary },
                                    *title,
                                )
                                .font_weight(weight(if active { 600 } else { 500 }));
                                ui.row().w_fill().h(2.0).rounded(1.0).bg(c(if active {
                                    p.accent
                                } else {
                                    p.elevated
                                }));
                            });
                        pointer_on_hover(ui, &resp);
                        if resp.clicked() && !active {
                            state.tab = RemoteOpsTab::from_index(idx);
                            state.last_copied_id = None;
                        }
                    }
                });
            });

            hairline_h(ui, &p);

            ui.column().w_fill().px(20.0).pt(12.0).pb(2.0).show(|ui| {
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    match state.mode {
                        RemoteOpsMode::Docker => {
                            "在远程 Linux 主机或 NAS 上管理 Docker 容器（默认容器名 zenpie，数据卷挂载至 /data）时可按需复制执行。"
                        }
                        RemoteOpsMode::Binary => {
                            "在远程服务器终端直接运行 zenpie 可执行文件时可按需复制执行；自定义数据目录可附加 --home <目录>。"
                        }
                    },
                )
                .w_fill();
            });

            if state.tab == RemoteOpsTab::EnvVars {
                for item in env_vars() {
                    hairline_h(ui, &p);
                    if let Some(toast) = render_env_row(
                        ui,
                        &p,
                        item,
                        state.last_copied_id.as_deref() == Some(item.name),
                    ) {
                        state.last_copied_id = Some(item.name.to_string());
                        copied_toast = Some(toast);
                    }
                }
            } else {
                for item in commands_for(state.mode, state.tab) {
                    hairline_h(ui, &p);
                    if let Some(toast) = render_command_row(
                        ui,
                        &p,
                        item,
                        state.last_copied_id.as_deref() == Some(item.id),
                    ) {
                        state.last_copied_id = Some(item.id.to_string());
                        copied_toast = Some(toast);
                    }
                }
            }

            hairline_h(ui, &p);
            ui.column().w_fill().px(20.0).py(12.0).show(|ui| {
                label(
                    ui,
                    type_scale::CAPTION,
                    p.text_tertiary,
                    "配对串中的密钥明文仅输出一次，请勿提交到公开仓库；公网暴露建议配合 HTTPS 反向代理或 Tailscale / SSH 隧道访问。",
                )
                .w_fill();
            });
        });

        ui.local_mut(REMOTE_OPS_STATE_KEY, RemoteOpsGuideState::default, |slot| {
            *slot = state;
        });

        if let Some(msg) = copied_toast {
            self.push_toast(msg, false);
        }
    }
}

fn render_command_row(
    ui: &mut Ui<'_>,
    p: &Palette,
    item: &OpsCommandItem,
    recently_copied: bool,
) -> Option<String> {
    let mut copied_toast = None;
    ui.key(item.id, |ui| {
        ui.column()
            .w_fill()
            .px(20.0)
            .py(14.0)
            .min_w(0.0)
            .gap(6.0)
            .show(|ui| {
                label(ui, type_scale::BODY, p.text_primary, item.title).font_weight(weight(500));
                label(ui, type_scale::SUB, p.text_secondary, item.summary).w_fill();

                ui.row()
                    .w_fill()
                    .min_w(0.0)
                    .mt(2.0)
                    .pl(12.0)
                    .pr(6.0)
                    .py(6.0)
                    .gap(10.0)
                    .items_center()
                    .justify_between()
                    .rounded(size::COMPACT_TRACK_RADIUS)
                    .bg(c(p.surface_container_low))
                    .border(1.0, c(p.hairline))
                    .show(|ui| {
                        ui.column().w_fill().min_w(0.0).show(|ui| {
                            mono_text(ui, p.text_primary, item.command)
                                .w_fill()
                                .selectable();
                        });

                        if render_copy_button(ui, recently_copied, "复制指令") {
                            ui.copy_text(item.command);
                            copied_toast = Some(format!("已复制「{}」指令", item.title));
                        }
                    });
            });
    });
    copied_toast
}

fn render_env_row(
    ui: &mut Ui<'_>,
    p: &Palette,
    item: &OpsEnvItem,
    recently_copied: bool,
) -> Option<String> {
    let mut copied_toast = None;
    ui.key(item.name, |ui| {
        ui.row()
            .w_fill()
            .px(20.0)
            .py(14.0)
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(16.0)
            .show(|ui| {
                ui.column().w_fill().min_w(0.0).gap(4.0).show(|ui| {
                    ui.row().flex_wrap().items_center().gap(10.0).show(|ui| {
                        mono_text(ui, p.text_primary, item.name).font_weight(weight(600));
                        mono_text(ui, p.text_tertiary, item.example).selectable();
                    });
                    label(ui, type_scale::SUB, p.text_secondary, item.description).w_fill();
                });

                if render_copy_button(ui, recently_copied, "复制环境变量") {
                    ui.copy_text(item.example);
                    copied_toast = Some(format!("已复制环境变量 {}", item.name));
                }
            });
    });
    copied_toast
}

fn render_copy_button(ui: &mut Ui<'_>, recently_copied: bool, tooltip: &str) -> bool {
    let icon = if recently_copied {
        IconName::Check
    } else {
        IconName::Copy
    };
    ui.button(if recently_copied {
        "已复制"
    } else {
        "复制"
    })
    .icon(icon)
    .ghost()
    .icon_only()
    .tooltip(if recently_copied {
        "已复制"
    } else {
        tooltip
    })
    .clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_ops_command_catalog_covers_both_modes_and_valid_cli_shapes() {
        for mode in [RemoteOpsMode::Docker, RemoteOpsMode::Binary] {
            for tab in [
                RemoteOpsTab::Deploy,
                RemoteOpsTab::Keys,
                RemoteOpsTab::PluginsAndRecovery,
            ] {
                let items = commands_for(mode, tab);
                assert!(
                    !items.is_empty(),
                    "mode {mode:?} tab {tab:?} must expose commands"
                );
                for item in items {
                    assert!(!item.command.trim().is_empty());
                    assert!(!item.summary.trim().is_empty());
                    if mode == RemoteOpsMode::Docker {
                        assert!(
                            item.command.starts_with("docker "),
                            "Docker mode command must start with `docker `: {}",
                            item.command
                        );
                    } else {
                        assert!(
                            item.command.starts_with("zenpie "),
                            "Binary mode command must start with `zenpie `: {}",
                            item.command
                        );
                    }
                }
            }
        }

        let recovery_bin = commands_for(RemoteOpsMode::Binary, RemoteOpsTab::PluginsAndRecovery);
        assert!(
            recovery_bin
                .iter()
                .any(|c| c.command == "zenpie safe-mode --state-dir ~/.zenpie/state status")
        );
        assert!(
            recovery_bin
                .iter()
                .any(|c| c.command == "zenpie safe-mode --state-dir ~/.zenpie/state clear")
        );
        assert!(env_vars().iter().any(|e| e.name == "ZENPIE_PUBLIC_HOST"));
        assert!(env_vars().iter().any(|e| e.name == "ZENPIE_MASTER_KEY"));
    }
}
