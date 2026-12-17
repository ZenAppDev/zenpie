//! 路由配置生效视图与向 `Slot::Router` 插件合成设置（运行时自动过滤已停用候选节点）。

use serde_json::{Value, json};
use zenpie_core::config::GatewayConfig;
use zenpie_host::Slot;
use zenpie_host::bus::SlotBus;

use super::Shared;

/// 读取生效路由配置（优先一等 `cfg.router`，否则回退当前活跃或已声明 `Slot::Router` 插件的遗留 `default` 设置）。
pub(crate) fn effective_router_config(s: &Shared) -> zenpie_core::router::RouterConfig {
    let cfg = s.config();
    if !cfg.router.is_empty() {
        return cfg.router.clone();
    }
    if let Some(active) = s.bus.active(Slot::Router) {
        return zenpie_core::router::RouterConfig::from_legacy_value(
            &cfg.settings(&active.plugin_id, "default"),
        );
    }
    if let Some(pid) = s
        .plugin_infos()
        .into_iter()
        .find(|info| info.slots.iter().any(|sl| sl.slot == "router"))
        .map(|info| info.id)
    {
        return zenpie_core::router::RouterConfig::from_legacy_value(
            &cfg.settings(&pid, "default"),
        );
    }
    zenpie_core::router::RouterConfig::default()
}

/// 面向管理面与配置同步的合成视图（保留已停用候选节点，便于界面展示与重新启用）。
pub(crate) fn synthesize_router_settings(
    cfg: &GatewayConfig,
    bus: &SlotBus,
    plugin_id: &str,
    module_id: &str,
) -> Value {
    synthesize_router_settings_inner(cfg, bus, plugin_id, module_id, false)
}

/// 面向运行时 `Slot::Router` 插件的合成视图（过滤 `enabled == false` 的候选节点）。
pub(super) fn synthesize_router_settings_for_runtime(
    cfg: &GatewayConfig,
    bus: &SlotBus,
    plugin_id: &str,
    module_id: &str,
) -> Value {
    synthesize_router_settings_inner(cfg, bus, plugin_id, module_id, true)
}

fn synthesize_router_settings_inner(
    cfg: &GatewayConfig,
    bus: &SlotBus,
    plugin_id: &str,
    module_id: &str,
    filter_disabled_candidates: bool,
) -> Value {
    let base = cfg.settings(plugin_id, module_id);
    if module_id != "default" || cfg.router.is_empty() {
        return base;
    }
    let is_active_router = bus
        .active(Slot::Router)
        .is_some_and(|route| route.plugin_id == plugin_id);
    if !is_active_router {
        return base;
    }
    let mut out = match base {
        Value::Object(m) => m,
        _ => serde_json::Map::new(),
    };
    let routes_val = if filter_disabled_candidates {
        let active_routes: Vec<_> = cfg
            .router
            .routes
            .iter()
            .filter(|r| r.enabled)
            .cloned()
            .map(|mut r| {
                r.candidates.retain(|c| c.enabled);
                r
            })
            .collect();
        serde_json::to_value(&active_routes).unwrap_or_else(|_| json!([]))
    } else {
        serde_json::to_value(&cfg.router.routes).unwrap_or_else(|_| json!([]))
    };
    out.insert("routes".into(), routes_val);
    out.insert(
        "aliases".into(),
        serde_json::to_value(&cfg.router.aliases).unwrap_or_else(|_| json!({})),
    );
    let effective_default = cfg.router.default_route.as_deref().filter(|def| {
        if !filter_disabled_candidates {
            return true;
        }
        if cfg.router.is_direct_model_disabled(def) {
            return false;
        }
        !cfg.router
            .routes
            .iter()
            .any(|r| r.name == *def && !r.enabled)
    });
    match effective_default {
        Some(def) => {
            out.insert("default_route".into(), json!(def));
        }
        None => {
            out.remove("default_route");
        }
    }
    if !cfg.router.disabled_direct_models.is_empty() {
        out.insert(
            "disabled_direct_models".into(),
            serde_json::to_value(&cfg.router.disabled_direct_models).unwrap_or_else(|_| json!([])),
        );
    } else {
        out.remove("disabled_direct_models");
    }
    Value::Object(out)
}
