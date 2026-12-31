//! Adding, opening, and removing vendors.

use zenpie_api::{
    CapabilityDiff, ConfigSchema, FieldKind, FieldSpec, PluginUiDescribe, PoolKeyStatus,
    PoolStatus, ProviderAuthMethod, ProviderDescriptorInfo, ProviderModelFetchStatus,
    ProviderModelItem, ProviderModelsEntry, ProviderModelsResponse, RegistryEntryInfo,
    RegistrySlot, UpdateProviderModelsSelectionRequest,
};
use zenpie_gui::live::{Addable, Fetch, Live, NewPlugin, Target, VendorId};
use zenpie_gui_model::hub::{CustomProviderPresetsMeta, Request};
use zenpie_gui_model::plugins::{
    ApprovalDialogModel, CatalogPluginRow, InstalledPluginRow, LocalPluginsSnapshot, PluginHost,
    RemoteCatalogSnapshot,
};
use zenpie_gui_model::session::{Command, Update};
use zenpie_x::json::{Map, json};

const TYPED: &str = "provider-custom";

fn at(plugin: &str, id: &str) -> VendorId {
    VendorId {
        plugin: plugin.into(),
        id: id.into(),
    }
}

fn describe(live: &mut Live, vendors: &[(&str, &str)]) {
    let all = vendors.iter().map(|(plugin, id)| ProviderDescriptorInfo {
        plugin_id: (*plugin).into(),
        provider_id: (*id).into(),
        name: (*id).into(),
        auth: vec!["api_key".into()],
        ..Default::default()
    });
    live.receive(Update::Providers(all.collect()));
}

fn keys(live: &mut Live, pools: &[(&str, &str, &[u64])]) {
    let all = pools.iter().map(|(plugin, pool, ids)| PoolStatus {
        plugin: (*plugin).into(),
        pool: (*pool).into(),
        keys: ids
            .iter()
            .map(|id| PoolKeyStatus {
                id: *id,
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    });
    live.receive(Update::KeyPools(all.collect()));
}

fn typed_in(live: &mut Live, ids: &[&str]) {
    let instances: Map<_, _> = ids
        .iter()
        .map(|id| {
            let entry = json!({"kind": "openai", "label": id, "base_url": "https://a.example"});
            (id.to_string(), entry)
        })
        .collect();
    live.receive(Update::ProviderStdSettings(json!({"instances": instances})));
    live.receive(Update::CustomProviderPresets {
        plugin_id: Some(TYPED.into()),
        meta: Some(CustomProviderPresetsMeta::default()),
    });
}

fn answer(live: &mut Live, vendor: &VendorId, entry: ProviderModelsEntry) {
    live.receive(Update::ProviderModels(ProviderModelsResponse {
        providers: vec![ProviderModelsEntry {
            plugin_id: vendor.plugin.clone(),
            provider_id: vendor.id.clone(),
            ..entry
        }],
        ..Default::default()
    }));
}

fn models(mode: &str, all: &[(&str, bool)]) -> ProviderModelsEntry {
    let models = all.iter().map(|(id, enabled)| ProviderModelItem {
        id: (*id).into(),
        enabled: *enabled,
        ..Default::default()
    });
    ProviderModelsEntry {
        selection_mode: mode.into(),
        models: models.collect(),
        ..Default::default()
    }
}

fn names(live: &Live) -> Vec<String> {
    live.vendor_rows().into_iter().map(|r| r.at.id).collect()
}

fn selection(commands: Vec<Command>) -> UpdateProviderModelsSelectionRequest {
    match commands.into_iter().next() {
        Some(Command::UpdateProviderModelsSelection(request)) => request,
        _ => panic!("the choice must be sent to the backend"),
    }
}

/// One vendor typed in by hand, with two keys.
fn live() -> (Live, VendorId) {
    let mut live = Live::default();
    describe(&mut live, &[(TYPED, "mine"), ("zenmux", "zenmux")]);
    typed_in(&mut live, &["mine"]);
    keys(&mut live, &[(TYPED, "mine", &[1, 2])]);
    (live, at(TYPED, "mine"))
}

#[test]
fn a_vendor_is_either_listed_or_offered_for_adding() {
    let (mut live, _) = live();
    let offered = |live: &Live| {
        live.addable("")
            .iter()
            .any(|a| matches!(a, Addable::Ready { plugin, .. } if plugin == "zenmux"))
    };
    assert!(names(&live) == ["mine"] && offered(&live));
    keys(
        &mut live,
        &[(TYPED, "mine", &[1]), ("zenmux", "zenmux", &[3])],
    );
    assert!(names(&live) == ["mine", "zenmux"] && !offered(&live));
}

#[test]
fn a_new_vendor_goes_to_the_end_even_when_its_name_sorts_first() {
    let (mut live, _) = live();
    describe(&mut live, &[(TYPED, "aaa"), (TYPED, "mine")]);
    typed_in(&mut live, &["aaa", "mine"]);
    assert_eq!(names(&live), ["mine", "aaa"]);
}

#[test]
fn a_rejected_key_is_called_that() {
    let (mut live, mine) = live();
    let refused = ProviderModelsEntry {
        status: ProviderModelFetchStatus::Error,
        error: Some("获取 mine 模型列表失败：上游返回 401".into()),
        ..models("all", &[])
    };
    answer(&mut live, &mine, refused);
    let row = live.vendor_row(&mine).expect("still listed");
    assert_eq!(row.fetch, Fetch::Failed("密钥无效".into()));

    // The backend stops using the key, and from then on calls the vendor unconfigured.
    let unconfigured = ProviderModelsEntry {
        status: ProviderModelFetchStatus::Unconfigured,
        ..models("all", &[])
    };
    answer(&mut live, &mine, unconfigured);
    let refused = PoolKeyStatus {
        id: 1,
        health: "invalid".into(),
        ..Default::default()
    };
    live.receive(Update::KeyPools(vec![PoolStatus {
        plugin: TYPED.into(),
        pool: "mine".into(),
        keys: vec![refused],
        ..Default::default()
    }]));
    let row = live.vendor_row(&mine).expect("still listed");
    assert_eq!(row.fetch, Fetch::Failed("密钥无效".into()));
}

#[test]
fn closing_one_model_keeps_later_models_open() {
    let (mut live, mine) = live();
    answer(&mut live, &mine, models("all", &[("a", true), ("b", true)]));
    let sent = selection(live.offer(&mine, &["b".into()], false));
    assert_eq!(
        (sent.mode.as_str(), sent.disabled),
        ("all", vec!["b".into()])
    );
    let shown = live.vendor_row(&mine).expect("listed").models;
    assert_eq!(
        shown.iter().map(|m| m.on).collect::<Vec<_>>(),
        [true, false]
    );
}

#[test]
fn opening_one_model_of_a_picked_list_leaves_the_rest_closed() {
    let (mut live, mine) = live();
    let picked = [("a", true), ("b", false), ("c", false)];
    answer(&mut live, &mine, models("allowlist", &picked));
    let sent = selection(live.offer(&mine, &["b".into()], true));
    assert_eq!(sent.mode, "allowlist");
    assert_eq!(sent.enabled, ["a", "b"]);
}

#[test]
fn a_removed_vendor_is_hidden_at_once_and_deleted_only_when_not_undone() {
    let (mut live, mine) = live();
    live.hide(Target::Vendor(mine.clone()));
    assert!(names(&live).is_empty());
    live.restore(&Target::Vendor(mine.clone()));
    assert_eq!(names(&live), ["mine"]);
    let undone = live.finish_removal(&Target::Vendor(mine.clone()));
    assert!(undone.request.is_none() && undone.commands.is_empty());

    live.hide(Target::Vendor(mine.clone()));
    let removal = live.finish_removal(&Target::Vendor(mine.clone()));
    assert!(matches!(
        removal.request,
        Some(Request::DeleteProviderStdInstance { id, .. }) if id == "mine"
    ));
    assert_eq!(removal.commands.len(), 2, "both keys go too");
    assert!(
        names(&live).is_empty(),
        "stays hidden until the backend is done"
    );
}

#[test]
fn removing_one_key_leaves_the_vendor_and_the_other_key() {
    let (mut live, mine) = live();
    live.hide(Target::Key(mine.clone(), 1));
    let row = live.vendor_row(&mine).expect("listed");
    assert_eq!(row.keys.iter().map(|k| k.id).collect::<Vec<_>>(), [2]);
    let removal = live.finish_removal(&Target::Key(mine.clone(), 1));
    assert!(removal.request.is_none());
    assert!(matches!(
        removal.commands.as_slice(),
        [Command::RemovePoolKey { key_id: 1, .. }]
    ));
}

#[test]
fn adding_sends_the_key_before_the_address_and_never_reuses_a_name() {
    let (live, _) = live();
    let (vendor, requests) = live
        .add_address("", "Mine", "https://b.example/v1", "openai", "sk-test")
        .expect("valid");
    assert_eq!(vendor.id, "mine-2");
    assert!(matches!(
        requests.as_slice(),
        [
            Request::AddPoolKey { .. },
            Request::SaveProviderStdInstance { .. }
        ]
    ));
    let (vendor, requests) = live
        .add_address("", "公司中转", "http://10.0.0.2/v1", "openai", "")
        .expect("a name without latin letters, and no key, are fine");
    assert_eq!((vendor.id.as_str(), requests.len()), ("vendor", 1));
}

#[test]
fn a_wrong_address_is_refused_before_anything_is_stored() {
    let (live, _) = live();
    assert!(
        live.add_address("", "x", "b.example", "openai", "sk-test")
            .is_err()
    );
}

fn slot_of(id: &str) -> String {
    let slot = match id.split_once('-') {
        Some(("protocol", _)) => "protocol",
        Some(("agent", _)) => "agent",
        _ => "provider",
    };
    slot.into()
}

fn index(live: &mut Live, plugins: &[(&str, &str, &str)]) {
    let catalog = plugins.iter().map(|(id, name, about)| CatalogPluginRow {
        source_id: "official".into(),
        entry: RegistryEntryInfo {
            id: (*id).into(),
            name: (*name).into(),
            description: (*about).into(),
            slots: vec![RegistrySlot {
                slot: slot_of(id),
                ..Default::default()
            }],
            ..Default::default()
        },
        host: PluginHost::Gateway,
        installed: false,
        new_in_registry: false,
        incompatible: None,
    });
    live.receive(Update::RemoteCatalog(RemoteCatalogSnapshot {
        catalog: catalog.collect(),
        ..Default::default()
    }));
}

fn installed(id: &str, active: bool) -> InstalledPluginRow {
    InstalledPluginRow {
        id: id.into(),
        name: id.into(),
        version: "1.0.0".into(),
        kind: "wasm".into(),
        slots: vec![slot_of(id)],
        host: PluginHost::Gateway,
        source: String::new(),
        enabled: active,
        active,
        state_label: String::new(),
        sha256: Some("sha".into()),
        update: None,
        can_rollback: false,
        pinned: false,
        pending_reasons: Vec::new(),
        capabilities: json!({"http_allow_hosts": ["api.a.example"], "storage": true}),
    }
}

fn plugins(live: &mut Live, rows: Vec<InstalledPluginRow>) {
    live.receive(Update::LocalPlugins(LocalPluginsSnapshot {
        installed: rows,
        ..Default::default()
    }));
}

fn plan(plugin: &str, id: &str, plan: &str, region: &str) -> ProviderDescriptorInfo {
    ProviderDescriptorInfo {
        plugin_id: plugin.into(),
        plugin_name: "智谱 GLM".into(),
        provider_id: id.into(),
        name: format!("GLM {id}"),
        auth: vec!["api_key".into()],
        plan_label: Some(plan.into()),
        region: Some(region.into()),
        ..Default::default()
    }
}

fn package(id: &str, hosts: &[&str]) -> ApprovalDialogModel {
    ApprovalDialogModel {
        plugin_id: id.into(),
        host: PluginHost::Gateway,
        repository: String::new(),
        from_version: None,
        to_version: "1.0.0".into(),
        old_combined_sha256: None,
        new_combined_sha256: "sha".into(),
        package_sha256: String::new(),
        kind: "wasm".into(),
        kind_escalated: false,
        high_risk_amber: true,
        no_new_permissions: false,
        permission_diffs: Vec::new(),
        added: CapabilityDiff {
            http_allow_hosts: hosts.iter().map(|h| h.to_string()).collect(),
            ..Default::default()
        },
        primary_action: "",
    }
}

fn offered(live: &Live, search: &str) -> Vec<String> {
    let all = live.addable(search);
    all.iter().map(|a| a.name().to_string()).collect()
}

fn first(live: &Live, search: &str) -> NewPlugin {
    match live.addable(search).into_iter().next() {
        Some(Addable::Plugin(plugin)) => plugin,
        other => panic!("not a plugin to get: {other:?}"),
    }
}

/// Three vendors in the index, none installed.
fn fresh() -> Live {
    let mut live = Live::default();
    let all = [
        ("provider-a", "A", "接入甲"),
        ("provider-codex", "Codex", "账号登录"),
        ("provider-glm", "智谱 GLM", "接入 A 的对手"),
        ("provider-volcengine", "Volcengine", "火山引擎方舟"),
        (TYPED, "自定义", "任意地址"),
    ];
    index(&mut live, &all);
    live
}

#[test]
fn a_fresh_app_offers_every_vendor_it_can_set_up() {
    let live = fresh();
    assert_eq!(offered(&live, ""), ["A", "Codex", "智谱 GLM", "Volcengine"]);
    assert!(live.any_address().is_some_and(|a| a.is_any_address()));
}

#[test]
fn a_search_looks_at_names_first_and_descriptions_only_when_no_name_fits() {
    let live = fresh();
    assert_eq!(offered(&live, "glm"), ["智谱 GLM"]);
    assert_eq!(offered(&live, "火山"), ["Volcengine"]);
    assert!(offered(&live, "nothing").is_empty());
}

#[test]
fn a_plugin_is_installed_only_after_showing_what_it_needs() {
    let mut live = fresh();
    let plugin = first(&live, "glm");
    let asked = live.look_into(&plugin);
    let [Command::PreviewInstall { request_id, id, .. }] = asked.as_slice() else {
        panic!("must ask what it needs");
    };
    assert_eq!(id, "provider-glm");
    assert!(live.get_plugin().is_empty(), "nothing was shown yet");

    let dialog = package(id, &["api.a.example", "auth.a.example", "b.example"]);
    live.receive(Update::InstallPreviewReady {
        request_id: request_id - 1,
        dialog: dialog.clone(),
    });
    let needs = |live: &Live| {
        let needs = live.getting.clone().and_then(|g| g.needs)?;
        Some(needs.into_iter().map(|n| n.text).collect::<Vec<_>>())
    };
    assert_eq!(needs(&live), None, "an older answer is not about this one");
    live.receive(Update::InstallPreviewReady {
        request_id: *request_id,
        dialog,
    });
    let shown = needs(&live).expect("shown now");
    assert_eq!(shown, ["访问网络"]);
    let confirmed = live.get_plugin();
    assert!(matches!(
        confirmed.as_slice(),
        [Command::ConfirmApply { confirmed_sha256, enable_after_install: true, .. }]
            if confirmed_sha256 == "sha"
    ));
    assert!(live.get_plugin().is_empty(), "a second click does nothing");
}

#[test]
fn a_failed_installation_is_told_in_its_place_and_can_be_tried_again() {
    let mut live = fresh();
    let plugin = first(&live, "glm");
    live.look_into(&plugin);
    live.receive(Update::InstallPreviewReady {
        request_id: 1,
        dialog: package("provider-glm", &["a.example"]),
    });
    live.get_plugin();
    let told = live.receive(Update::Error("磁盘满了".into()));
    assert_eq!(told, None, "not a second time in a corner");
    let problem = live.getting.as_ref().and_then(|g| g.problem.clone());
    assert_eq!(problem.as_deref(), Some("磁盘满了"));
    assert_eq!(live.get_plugin().len(), 1);
}

#[test]
fn a_switched_off_plugin_is_switched_on_instead_of_downloaded() {
    let mut live = fresh();
    plugins(&mut live, vec![installed("provider-glm", false)]);
    let plugin = first(&live, "glm");
    assert!(plugin.paused && live.look_into(&plugin).is_empty());
    assert!(matches!(
        live.get_plugin().as_slice(),
        [Command::SetPluginEnabled { enabled: true, .. }]
    ));
}

#[test]
fn a_vendor_keeps_its_place_when_its_plugin_starts_and_then_shows_its_plans() {
    let mut live = fresh();
    plugins(&mut live, vec![installed("provider-glm", true)]);
    live.receive(Update::Providers(vec![
        plan("provider-glm", "payg-cn", "按量付费", "cn"),
        plan("provider-glm", "coding-cn", "Coding Plan", "cn"),
        plan("provider-glm", "payg", "按量付费", "global"),
        plan("provider-glm", "one", "Token Plan", "cn"),
        plan("provider-glm", "two", "Token Plan", "cn"),
    ]));
    assert_eq!(offered(&live, ""), ["A", "Codex", "智谱 GLM", "Volcengine"]);
    let Some(Addable::Ready { plans, .. }) = live.now_ready("provider-glm") else {
        panic!("waits for a key");
    };
    let names: Vec<_> = plans.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "按量付费 国内",
            "Coding Plan 国内",
            "按量付费 国际",
            "GLM one",
            "GLM two"
        ],
        "two plans with one name fall back to what the vendor calls them"
    );

    keys(&mut live, &[("provider-glm", "coding-cn", &[1])]);
    let row = &live.vendor_rows()[0];
    assert_eq!(row.title(), "智谱 GLM Coding Plan 国内");
    let Some(Addable::Ready { plans, .. }) = live.now_ready("provider-glm") else {
        panic!("the other plans can still be added");
    };
    assert_eq!(plans.len(), 4);
}

#[test]
fn agents_on_this_machine_come_first_and_never_mix_with_vendors() {
    let mut live = fresh();
    index(
        &mut live,
        &[
            ("provider-a", "A", ""),
            ("agent-aider", "Aider", ""),
            ("agent-claude", "Claude Code", ""),
        ],
    );
    live.look_for_agents(|names| {
        assert!(names.contains(&"claude"));
        vec!["claude".into()]
    });
    let agents: Vec<(String, bool)> = live
        .new_agents()
        .into_iter()
        .map(|a| (a.plugin.name, a.found))
        .collect();
    assert_eq!(
        agents,
        [("Claude Code".to_string(), true), ("Aider".into(), false)]
    );
    assert_eq!(offered(&live, ""), ["A"]);
}

#[test]
fn registry_agents_match_both_cli_names_and_desktop_app_paths() {
    let mut live = fresh();
    index(
        &mut live,
        &[
            ("agent-agy", "Antigravity CLI", ""),
            ("agent-cursor", "Cursor", ""),
            ("agent-kiro-crew", "Kiro Crew", ""),
            ("agent-omp", "Oh My Pi", ""),
            ("agent-trae", "Trae", ""),
            ("agent-zed", "Zed", ""),
            ("agent-cline", "Cline", ""),
            ("agent-roo", "Roo Code", ""),
            ("agent-dsh", "Dsh", ""),
            ("agent-freehand", "Freehand", ""),
        ],
    );
    live.look_for_agents(|names| {
        for expected in [
            "agy",
            "cursor",
            "/Applications/Cursor.app/Contents/MacOS/Cursor",
            "kiro-cli",
            "omp",
            "trae",
            "zed",
            "cline",
            "roo",
            "dsh",
            "freehand",
        ] {
            assert!(
                names.contains(&expected),
                "missing probe candidate: {expected}"
            );
        }
        vec![
            "agy".into(),
            "/Applications/Cursor.app/Contents/MacOS/Cursor".into(),
            "kiro-cli".into(),
        ]
    });
    let found_names: Vec<String> = live
        .new_agents()
        .into_iter()
        .filter(|a| a.found)
        .map(|a| a.plugin.name)
        .collect();
    assert_eq!(found_names, ["Antigravity CLI", "Cursor", "Kiro Crew"]);
}

#[test]
fn the_first_agent_brings_the_protocol_plugin_and_later_ones_do_not() {
    let mut live = fresh();
    index(
        &mut live,
        &[
            ("agent-claude", "Claude Code", ""),
            ("protocol-bridge", "Bridge", ""),
        ],
    );
    let brought = |live: &mut Live| {
        let plugin = live.new_plugin("agent-claude").expect("offered");
        let Some(Command::PreviewInstall { request_id, .. }) = live.look_into(&plugin).pop() else {
            panic!("asks what it needs");
        };
        live.receive(Update::InstallPreviewReady {
            request_id,
            dialog: package("agent-claude", &["a.example"]),
        });
        live.get_plugin().into_iter().find_map(|c| match c {
            Command::InstallRecommendedPlugins { ids } => Some(ids),
            _ => None,
        })
    };
    assert_eq!(
        brought(&mut live),
        Some(vec!["protocol-bridge".to_string()])
    );
    plugins(&mut live, vec![installed("protocol-bridge", true)]);
    assert_eq!(brought(&mut live), None);
}

#[test]
fn first_agent_never_auto_brings_non_official_or_non_wasm_bridge() {
    for (source_id, kind) in [("community", "wasm"), ("official", "rust-dylib")] {
        let mut live = fresh();
        live.receive(Update::RemoteCatalog(RemoteCatalogSnapshot {
            catalog: vec![
                CatalogPluginRow {
                    source_id: "official".into(),
                    entry: RegistryEntryInfo {
                        id: "agent-claude".into(),
                        name: "Claude Code".into(),
                        kind: "declarative".into(),
                        slots: vec![RegistrySlot {
                            slot: "agent".into(),
                            ..Default::default()
                        }],
                        ..Default::default()
                    },
                    host: PluginHost::Gateway,
                    installed: false,
                    new_in_registry: false,
                    incompatible: None,
                },
                CatalogPluginRow {
                    source_id: source_id.into(),
                    entry: RegistryEntryInfo {
                        id: "protocol-bridge".into(),
                        name: "Bridge".into(),
                        kind: kind.into(),
                        slots: vec![RegistrySlot {
                            slot: "protocol".into(),
                            ..Default::default()
                        }],
                        ..Default::default()
                    },
                    host: PluginHost::Gateway,
                    installed: false,
                    new_in_registry: false,
                    incompatible: None,
                },
            ],
            ..Default::default()
        }));
        let plugin = live.new_plugin("agent-claude").expect("offered");
        let Some(Command::PreviewInstall { request_id, .. }) = live.look_into(&plugin).pop() else {
            panic!("asks what it needs");
        };
        live.receive(Update::InstallPreviewReady {
            request_id,
            dialog: package("agent-claude", &["a.example"]),
        });
        let recommended: Vec<_> = live
            .get_plugin()
            .into_iter()
            .filter(|c| matches!(c, Command::InstallRecommendedPlugins { .. }))
            .collect();
        assert!(
            recommended.is_empty(),
            "must NOT auto-attach protocol-bridge from source={source_id}, kind={kind}, got {recommended:?}"
        );
    }
}

#[test]
fn quota_reports_remaining_percentage_for_window() {
    let mut live = fresh();
    describe(&mut live, &[("provider-anthropic", "anthropic")]);
    keys(&mut live, &[("provider-anthropic", "anthropic", &[1])]);
    live.receive(Update::ProviderQuotas(zenpie_api::ProviderQuotaResponse {
        fetched_at: 0,
        remote_nodes: Vec::new(),
        entries: vec![zenpie_api::ProviderQuotaEntry {
            plugin_id: "provider-anthropic".into(),
            provider_id: "anthropic".into(),
            quota: Some(zenpie_api::ProviderQuotaSnapshot {
                windows: vec![zenpie_api::ProviderQuotaWindow {
                    name: "5 小时窗口".into(),
                    usage_percent: Some(38.0),
                    aside: false,
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        }],
    }));
    let rows = live.vendor_rows();
    let quota = rows[0].quota.as_ref().expect("quota projected");
    assert_eq!(quota.used, Some(38.0));
    assert_eq!(quota.text, "剩余 62% · 5 小时窗口");
}

#[test]
fn quota_text_and_reset_time_speak_of_the_same_window() {
    let hours = ("5小时", "2027-01-01T04:05:00Z");
    let week = ("本周", "2027-01-04T03:05:00Z");
    // Two windows with the same share left, in either order, and one that is clearly tighter.
    for (windows, want) in [
        ([(hours, 50.0), (week, 50.0)], week),
        ([(week, 50.0), (hours, 50.0)], hours),
        ([(hours, 80.0), (week, 50.0)], hours),
    ] {
        let mut live = fresh();
        describe(&mut live, &[("provider-anthropic", "anthropic")]);
        keys(&mut live, &[("provider-anthropic", "anthropic", &[1])]);
        live.receive(Update::ProviderQuotas(zenpie_api::ProviderQuotaResponse {
            fetched_at: 0,
            remote_nodes: Vec::new(),
            entries: vec![zenpie_api::ProviderQuotaEntry {
                plugin_id: "provider-anthropic".into(),
                provider_id: "anthropic".into(),
                quota: Some(zenpie_api::ProviderQuotaSnapshot {
                    windows: windows
                        .iter()
                        .map(
                            |((name, resets_at), used)| zenpie_api::ProviderQuotaWindow {
                                name: (*name).into(),
                                usage_percent: Some(*used),
                                resets_at: Some((*resets_at).into()),
                                ..Default::default()
                            },
                        )
                        .collect(),
                    ..Default::default()
                }),
                ..Default::default()
            }],
        }));
        let rows = live.vendor_rows();
        let quota = rows[0].quota.as_ref().expect("quota projected");
        assert!(quota.text.ends_with(want.0), "{}", quota.text);
        assert_eq!(quota.resets_at.as_deref(), Some(want.1));
    }
}

#[test]
fn subscription_and_config_schema_providers_are_offered_without_blocklist() {
    let mut live = Live::default();
    index(
        &mut live,
        &[
            ("provider-codex", "ChatGPT Codex", "ChatGPT 订阅"),
            ("provider-copilot", "GitHub Copilot", "GitHub 设备码"),
            ("provider-ollama", "Ollama", "本地模型"),
            ("provider-azure", "Azure OpenAI", "私有端点"),
        ],
    );
    assert_eq!(
        offered(&live, ""),
        ["ChatGPT Codex", "GitHub Copilot", "Ollama", "Azure OpenAI"]
    );

    plugins(
        &mut live,
        vec![
            installed("provider-codex", true),
            installed("provider-ollama", true),
        ],
    );
    live.receive(Update::Providers(vec![
        ProviderDescriptorInfo {
            plugin_id: "provider-codex".into(),
            provider_id: "codex".into(),
            name: "ChatGPT Codex".into(),
            auth: vec!["device_code".into(), "oauth".into()],
            auth_methods: vec![
                ProviderAuthMethod {
                    id: "device_code".into(),
                    label: "OpenAI 设备码登录".into(),
                    flow: Some("device_code".into()),
                },
                ProviderAuthMethod {
                    id: "oauth".into(),
                    label: "浏览器 OAuth (PKCE)".into(),
                    flow: Some("pkce".into()),
                },
            ],
            ..Default::default()
        },
        ProviderDescriptorInfo {
            plugin_id: "provider-ollama".into(),
            provider_id: "ollama".into(),
            name: "Ollama".into(),
            auth: vec!["none".into(), "api_key".into()],
            ..Default::default()
        },
    ]));
    live.receive(Update::PluginUiLoaded {
        plugin_id: "provider-ollama".into(),
        describe: Some(PluginUiDescribe {
            config_schema: Some(ConfigSchema {
                fields: vec![
                    FieldSpec {
                        key: "base_url".into(),
                        label: "Ollama 服务地址".into(),
                        kind: FieldKind::Text,
                        ..Default::default()
                    },
                    FieldSpec {
                        key: "granted_hosts".into(),
                        label: "允许访问的主机地址".into(),
                        kind: FieldKind::AllowHosts,
                        ..Default::default()
                    },
                    FieldSpec {
                        key: "api_key".into(),
                        label: "可选 API 密钥".into(),
                        kind: FieldKind::Secret {
                            pool: "ollama".into(),
                        },
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }),
            ..Default::default()
        }),
        status_view: None,
        error: None,
    });

    // Both Codex and Ollama are ready in addable (Codex via OAuth/device_code, Ollama keyless).
    let Some(Addable::Ready { plans, .. }) = live.now_ready("provider-codex") else {
        panic!("codex must be addable once installed");
    };
    assert_eq!(plans.len(), 1);
    assert!(!plans[0].keyless);
    assert_eq!(
        plans[0]
            .auth_methods
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["device_code", "oauth"]
    );

    let Some(Addable::Ready { plans, .. }) = live.now_ready("provider-ollama") else {
        panic!("ollama must be addable before configuration");
    };
    assert_eq!(plans.len(), 1);
    assert!(plans[0].keyless);
    assert!(plans[0].has_settings);

    // Decision 2A: configuring Ollama settings projects it directly into vendor_rows without any API key.
    live.mark_plugin_configured("provider-ollama");
    let rows = live.vendor_rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].at, at("provider-ollama", "ollama"));
    assert!(rows[0].keyless);
    assert!(rows[0].has_settings);
    assert!(rows[0].keys.is_empty());
    assert!(live.now_ready("provider-ollama").is_none());

    // Removing a keyless vendor disables its plugin and clears configured state.
    let target = Target::Vendor(at("provider-ollama", "ollama"));
    live.hide(target.clone());
    assert!(live.vendor_rows().is_empty());
    let removal = live.finish_removal(&target);
    assert!(matches!(
        removal.commands.as_slice(),
        [Command::SetPluginEnabled {
            id,
            host: PluginHost::Gateway,
            enabled: false
        }] if id == "provider-ollama"
    ));
}

#[test]
fn questions_request_plugin_ui_once_for_active_provider_with_descriptors() {
    let mut live = Live::default();
    plugins(&mut live, vec![installed("provider-azure", true)]);
    describe(&mut live, &[("provider-azure", "azure")]);
    let q1 = live.questions();
    assert!(matches!(
        q1.as_slice(),
        [Command::LoadPluginUi(id)] if id == "provider-azure"
    ));
    assert!(live.questions().is_empty(), "asked once per active plugin");
}

#[test]
fn preview_download_failure_preserves_actionable_cause() {
    let mut live = fresh();
    let plugin = first(&live, "glm");
    let asked = live.look_into(&plugin);
    let [Command::PreviewInstall { request_id, .. }] = asked.as_slice() else {
        panic!("expected preview install");
    };
    live.receive(Update::InstallPreviewFailed {
        request_id: *request_id,
        error: "request timed out while fetching tarball".into(),
    });
    assert_eq!(
        live.getting.as_ref().and_then(|g| g.problem.as_deref()),
        Some("下载超时，请检查网络或代理后重试")
    );
}
