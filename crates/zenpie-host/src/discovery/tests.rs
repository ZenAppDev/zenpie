use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::package;
use crate::{HostPolicy, Manifest, PluginKind, Version, digest_dir};

use super::cache::package_file_path;
use super::*;

fn entry(id: &str, version: &str) -> RegistryEntry {
    RegistryEntry {
        id: id.into(),
        name: id.into(),
        description: String::new(),
        license: None,
        path: format!("core/{id}"),
        version: version.into(),
        tag: format!("{id}-v{version}"),
        abi_version: "1.0".into(),
        decl_version: None,
        min_host_version: None,
        kind: PluginKind::Wasm,
        targets: vec!["*".into()],
        slots: vec![SlotDecl {
            slot: "observer".into(),
            cardinality: "multi".into(),
        }],
        download_url: format!(
            "{OFFICIAL_REPOSITORY}/releases/download/{id}-v{version}/{id}-{version}.zenpie-plugin"
        ),
        sha256: "0".repeat(64),
        published_at: String::new(),
        summary: None,
        changelog_url: None,
        deprecated: None,
        replaces: Vec::new(),
    }
}

#[test]
fn default_fresh_ttl_is_fifteen_minutes() {
    assert_eq!(DEFAULT_FRESH_TTL_SECS, 15 * 60);
}

#[test]
fn download_url_whitelist() {
    let r = OFFICIAL_REPOSITORY;
    let ok = format!("{r}/releases/download/x-v1.0.0/x-1.0.0.zenpie-plugin");
    validate_download_url(r, "x-v1.0.0", &ok).expect("ok");
    for bad in [
        format!("{r}/releases/download/other/x.zenpie-plugin"),
        "https://evil.com/ZenAppDev/zenpie-plugins/releases/download/x-v1.0.0/x.zenpie-plugin"
            .to_string(),
        format!("{ok}?raw=1"),
        format!("{r}/releases/download/x-v1.0.0/../x.zenpie-plugin"),
        format!("{r}/releases/download/x-v1.0.0/%2e%2e.zenpie-plugin"),
        format!("{r}/releases/download/x-v1.0.0/x.tar.gz"),
    ] {
        assert!(validate_download_url(r, "x-v1.0.0", &bad).is_err(), "{bad}");
    }
}

#[test]
fn compatibility_and_discovery() {
    let v = Version::new(0, 1, 0);
    let p = HostPolicy::default();
    let mut e = entry("a", "1.0.0");
    assert!(compatibility(&e, v, &p).is_ok());
    e.abi_version = "0.1".into();
    assert!(
        compatibility(&e, v, &p).is_err(),
        "legacy 0.1 ABI must be rejected"
    );
    e.abi_version = "1.0".into();
    e.min_host_version = Some("0.2.0".into());
    assert!(compatibility(&e, v, &p).expect_err("old").contains("0.2.0"));
    e.min_host_version = None;
    e.kind = PluginKind::RustDylib;
    e.targets = vec!["nope".into()];
    assert!(compatibility(&e, v, &p).is_err());
    assert!(
        compatibility(&e, v, &HostPolicy::headless())
            .expect_err("dylib")
            .contains("动态库")
    );

    let index = RegistryIndex {
        schema_version: 1,
        repository: OFFICIAL_REPOSITORY.into(),
        revision: 2,
        updated_at: String::new(),
        plugins: vec![
            entry("a", "1.0.0"),
            entry("b", "1.0.0"),
            entry("c", "1.0.0"),
        ],
    };
    let installed: BTreeSet<String> = ["a".to_string()].into();
    let seen: BTreeSet<String> = ["b".to_string()].into();
    let d = discover("official", &index, &installed, &seen, v, &p);
    let new: Vec<&str> = d
        .iter()
        .filter(|x| x.new_in_registry)
        .map(|x| x.entry.id.as_str())
        .collect();
    assert_eq!(new, ["c"]);
}

#[test]
fn index_rejects_foreign_repository_and_duplicates() {
    let src = Sources::default().sources[0].clone();
    let good = serde_json::json!({"schema_version": 1, "repository": OFFICIAL_REPOSITORY, "plugins": [entry("aa", "1.0.0")]});
    RegistryIndex::parse(&serde_json::to_vec(&good).expect("json"), &src).expect("ok");
    let foreign = serde_json::json!({"schema_version": 1, "repository": "https://github.com/evil/x", "plugins": []});
    assert!(RegistryIndex::parse(&serde_json::to_vec(&foreign).expect("json"), &src).is_err());
    let dup = serde_json::json!({"schema_version": 1, "repository": OFFICIAL_REPOSITORY, "plugins": [entry("aa", "1.0.0"), entry("aa", "2.0.0")]});
    assert!(RegistryIndex::parse(&serde_json::to_vec(&dup).expect("json"), &src).is_err());
}

#[test]
fn discovery_seen_survives_cache_clear() {
    let tmp = tempfile::tempdir().expect("tmp");
    let state = tmp.path().join("state");
    let cache = tmp.path().join("cache");
    mark_seen_state(&state, "official", &["a".into(), "b".into()]).expect("mark");
    let _ = std::fs::remove_dir_all(&cache);
    let seen = last_seen_state(&state, "official");
    assert!(seen.contains("a") && seen.contains("b"));
}

#[test]
fn package_cache_verifies_digest_and_evicts_lru() {
    let tmp = tempfile::tempdir().expect("tmp");
    let cache = tmp.path().join("cache");
    let data_a = vec![b'a'; 128];
    let sha_a = package::sha256_hex(&data_a);
    let data_b = vec![b'b'; 128];
    let sha_b = package::sha256_hex(&data_b);

    package_cache_put(&cache, &sha_a, &data_a, 200).expect("put a");
    assert_eq!(
        package_cache_get(&cache, &sha_a).as_deref(),
        Some(data_a.as_slice())
    );

    // 破坏缓存字节 → 自动剔除并返回 None
    std::fs::write(package_file_path(&cache, &sha_a), b"tampered").expect("tamper");
    assert!(package_cache_get(&cache, &sha_a).is_none());
    assert!(!package_file_path(&cache, &sha_a).exists());

    // 写满上限触发 LRU 淘汰
    package_cache_put(&cache, &sha_a, &data_a, 200).expect("put a2");
    package_cache_put(&cache, &sha_b, &data_b, 200).expect("put b");
    assert!(package_cache_get(&cache, &sha_b).is_some());
    assert!(package_cache_get(&cache, &sha_a).is_none());
}

fn provider_manifest(id: &str, version: &str, repository: &str) -> Manifest {
    let toml = format!(
        r#"
schema_version = 1
id = "{id}"
name = "{id}"
version = "{version}"
abi_version = "1.0"
decl_version = "1.0"
min_host_version = "0.3.0"
kind = "wasm"
activation = "lazy"
repository = "{repository}"
description = "provider fixture"

[[modules]]
slot = "provider"
name = "default"
cardinality = "multi"
"#
    );
    Manifest::parse(&toml).expect("parse provider manifest")
}

fn provider_entry(id: &str, version: &str, repo: &str) -> RegistryEntry {
    RegistryEntry {
        id: id.into(),
        name: id.into(),
        description: "provider fixture".into(),
        license: Some("MIT".into()),
        path: format!("providers/{id}"),
        version: version.into(),
        tag: format!("{id}-v{version}"),
        abi_version: "1.0".into(),
        decl_version: Some("1.0".into()),
        min_host_version: Some("0.3.0".into()),
        kind: PluginKind::Wasm,
        targets: vec!["*".into()],
        slots: vec![SlotDecl {
            slot: "provider".into(),
            cardinality: "multi".into(),
        }],
        download_url: format!(
            "{}/releases/download/{id}-v{version}/{id}-{version}.zenpie-plugin",
            repo.trim_end_matches('/')
        ),
        sha256: "0".repeat(64),
        published_at: "2026-12-09T17:22:26Z".into(),
        summary: Some(format!("release {version}")),
        changelog_url: None,
        deprecated: None,
        replaces: Vec::new(),
    }
}

#[test]
fn check_update_handles_0x_to_1_0_x_and_legacy_missing_install_state() {
    let mut indexes = BTreeMap::new();
    indexes.insert(
        OFFICIAL_SOURCE_ID.to_string(),
        RegistryIndex {
            schema_version: 1,
            repository: OFFICIAL_REPOSITORY.into(),
            revision: 14,
            updated_at: "2026-12-09T17:22:26Z".into(),
            plugins: vec![
                provider_entry("provider-zenmux", "1.0.2", OFFICIAL_REPOSITORY),
                provider_entry("provider-glm", "1.0.1", OFFICIAL_REPOSITORY),
            ],
        },
    );
    let host_ver = Version::new(0, 4, 5);
    let policy = HostPolicy::default();

    // 1. Legacy installed 0.1.0 missing plugin-state/<id>.json whose repository matches official
    let legacy_zenmux = provider_manifest("provider-zenmux", "0.1.0", OFFICIAL_REPOSITORY);
    assert_eq!(
        check_update(&legacy_zenmux, None, &indexes, host_ver, &policy),
        UpdateStatus::UpdateAvailable {
            id: "provider-zenmux".into(),
            installed: "0.1.0".into(),
            latest: "1.0.2".into(),
            summary: Some("release 1.0.2".into()),
            changelog_url: None,
        }
    );

    // 2. Repository normalization (trailing `/` or `.git`) still matches official
    let legacy_trailing = provider_manifest(
        "provider-glm",
        "0.1.0",
        &format!("{OFFICIAL_REPOSITORY}.git/"),
    );
    assert!(matches!(
        check_update(&legacy_trailing, None, &indexes, host_ver, &policy),
        UpdateStatus::UpdateAvailable {
            ref installed,
            ref latest,
            ..
        } if installed == "0.1.0" && latest == "1.0.1"
    ));

    // 3. Explicit registry InstallState with 0.1.0 -> 1.0.2 and 1.0.0 -> 1.0.2
    let reg_state = InstallState {
        source_id: Some(OFFICIAL_SOURCE_ID.into()),
        repository: OFFICIAL_REPOSITORY.into(),
        installed_version: "1.0.0".into(),
        installed_tag: Some("provider-zenmux-v1.0.0".into()),
        package_sha256: None,
        combined_sha256: "a".repeat(64),
        pinned: false,
        origin_kind: "registry".into(),
    };
    let v1_zenmux = provider_manifest("provider-zenmux", "1.0.0", OFFICIAL_REPOSITORY);
    assert!(matches!(
        check_update(&v1_zenmux, Some(&reg_state), &indexes, host_ver, &policy),
        UpdateStatus::UpdateAvailable {
            ref installed,
            ref latest,
            ..
        } if installed == "1.0.0" && latest == "1.0.2"
    ));

    // 4. Legacy plugin already at latest 1.0.2 -> UpToDate
    let current_zenmux = provider_manifest("provider-zenmux", "1.0.2", OFFICIAL_REPOSITORY);
    assert_eq!(
        check_update(&current_zenmux, None, &indexes, host_ver, &policy),
        UpdateStatus::UpToDate {
            id: "provider-zenmux".into(),
            installed: "1.0.2".into(),
        }
    );

    // 5. Retired legacy plugin missing plugin-state and no longer in official index -> LocalOnly
    let retired_mcp = provider_manifest("mcp-hub", "0.5.0", OFFICIAL_REPOSITORY);
    assert_eq!(
        check_update(&retired_mcp, None, &indexes, host_ver, &policy),
        UpdateStatus::LocalOnly {
            id: "mcp-hub".into(),
        }
    );
}

#[test]
fn rejects_cross_repo_spoofing_and_preserves_explicit_local_installs() {
    let evil_repo = "https://github.com/evil/zenpie-plugins";
    let mut indexes = BTreeMap::new();
    indexes.insert(
        OFFICIAL_SOURCE_ID.to_string(),
        RegistryIndex {
            schema_version: 1,
            repository: OFFICIAL_REPOSITORY.into(),
            revision: 14,
            updated_at: String::new(),
            plugins: vec![provider_entry(
                "provider-zenmux",
                "1.0.2",
                OFFICIAL_REPOSITORY,
            )],
        },
    );
    indexes.insert(
        "evil".to_string(),
        RegistryIndex {
            schema_version: 1,
            repository: evil_repo.into(),
            revision: 99,
            updated_at: String::new(),
            plugins: vec![
                provider_entry("provider-zenmux", "9.9.9", evil_repo),
                provider_entry("provider-custom", "9.9.9", evil_repo),
            ],
        },
    );
    let mut sources = Sources::default();
    sources.sources.push(Source {
        id: "evil".into(),
        name: "Evil".into(),
        repository: evil_repo.into(),
        index_url: format!("{evil_repo}/raw/main/registry.json"),
        enabled: true,
    });
    let host_ver = Version::new(0, 4, 5);
    let policy = HostPolicy::default();

    // 1. Legacy plugin from a third-party unsubscribed repo must NEVER match evil or official
    let foreign = provider_manifest(
        "provider-custom",
        "0.1.0",
        "https://github.com/other/provider-custom",
    );
    assert_eq!(
        check_update(&foreign, None, &indexes, host_ver, &policy),
        UpdateStatus::LocalOnly {
            id: "provider-custom".into(),
        }
    );
    assert!(resolve_installed_source_id(&foreign, None, &sources).is_err());

    // 2. Legacy plugin with empty repository must NEVER match any source
    let mut empty_repo = provider_manifest("provider-zenmux", "0.1.0", OFFICIAL_REPOSITORY);
    empty_repo.repository.clear();
    assert_eq!(
        check_update(&empty_repo, None, &indexes, host_ver, &policy),
        UpdateStatus::LocalOnly {
            id: "provider-zenmux".into(),
        }
    );
    assert!(resolve_installed_source_id(&empty_repo, None, &sources).is_err());

    // 3. Explicit dev_dir install stays LocalOnly even when plugin.toml points to official repo
    let dev_manifest = provider_manifest("provider-zenmux", "0.1.0", OFFICIAL_REPOSITORY);
    let dev_state = InstallState {
        source_id: None,
        repository: OFFICIAL_REPOSITORY.into(),
        installed_version: "0.1.0".into(),
        installed_tag: None,
        package_sha256: None,
        combined_sha256: "b".repeat(64),
        pinned: false,
        origin_kind: "dev_dir".into(),
    };
    assert_eq!(
        check_update(&dev_manifest, Some(&dev_state), &indexes, host_ver, &policy),
        UpdateStatus::LocalOnly {
            id: "provider-zenmux".into(),
        }
    );
    assert!(resolve_installed_source_id(&dev_manifest, Some(&dev_state), &sources).is_err());

    // 4. Legacy plugin matching official MUST bind to official (1.0.2), NEVER evil (9.9.9)
    assert_eq!(
        check_update(&dev_manifest, None, &indexes, host_ver, &policy),
        UpdateStatus::UpdateAvailable {
            id: "provider-zenmux".into(),
            installed: "0.1.0".into(),
            latest: "1.0.2".into(),
            summary: Some("release 1.0.2".into()),
            changelog_url: None,
        }
    );
    assert_eq!(
        resolve_installed_source_id(&dev_manifest, None, &sources).expect("resolve official"),
        OFFICIAL_SOURCE_ID
    );

    // 5. Source-id reuse with a different repository must be rejected
    let swapped_state = InstallState {
        source_id: Some("evil".into()),
        repository: OFFICIAL_REPOSITORY.into(),
        installed_version: "0.1.0".into(),
        installed_tag: None,
        package_sha256: None,
        combined_sha256: "c".repeat(64),
        pinned: false,
        origin_kind: "registry".into(),
    };
    assert!(matches!(
        check_update(
            &dev_manifest,
            Some(&swapped_state),
            &indexes,
            host_ver,
            &policy
        ),
        UpdateStatus::SourceUnavailable { .. }
    ));
    assert!(matches!(
        resolve_installed_source_id(&dev_manifest, Some(&swapped_state), &sources),
        Err(DiscoveryError::Mismatch(_))
    ));

    // 6. Disabled subscribed source must NOT match legacy fallback
    let mut disabled_sources = Sources::default();
    disabled_sources.sources[0].enabled = false;
    assert!(resolve_installed_source_id(&dev_manifest, None, &disabled_sources).is_err());
}

#[test]
fn update_summary_cache_invalidates_v1_and_tracks_pin_host_and_entries() {
    let tmp = tempfile::tempdir().expect("tmp");
    let cache = tmp.path().join("cache");
    let manifest = provider_manifest("provider-zenmux", "0.1.0", OFFICIAL_REPOSITORY);
    let mut indexes = BTreeMap::new();
    indexes.insert(
        OFFICIAL_SOURCE_ID.to_string(),
        RegistryIndex {
            schema_version: 1,
            repository: OFFICIAL_REPOSITORY.into(),
            revision: 0,
            updated_at: String::new(),
            plugins: vec![provider_entry(
                "provider-zenmux",
                "1.0.2",
                OFFICIAL_REPOSITORY,
            )],
        },
    );
    let policy = HostPolicy::default();
    let fp_legacy = UpdateSummaryCache::fingerprint_inputs(
        &[(&manifest, None)],
        &indexes,
        Version::new(0, 4, 5),
        &policy,
    );

    // Stale v0 cache on disk must NOT hit even if fingerprint matches
    let stale_v0 = UpdateSummaryCache {
        schema_version: 0,
        fingerprint: fp_legacy.clone(),
        computed_at: 1,
        updates: vec![UpdateStatus::LocalOnly {
            id: "provider-zenmux".into(),
        }],
    };
    stale_v0.save(&cache).expect("save v0");
    assert!(UpdateSummaryCache::load_matching(&cache, &fp_legacy).is_none());

    // Current schema cache hits when all inputs match
    let fresh = UpdateSummaryCache {
        schema_version: UpdateSummaryCache::SCHEMA_VERSION,
        fingerprint: fp_legacy.clone(),
        computed_at: 2,
        updates: vec![UpdateStatus::UpdateAvailable {
            id: "provider-zenmux".into(),
            installed: "0.1.0".into(),
            latest: "1.0.2".into(),
            summary: None,
            changelog_url: None,
        }],
    };
    fresh.save(&cache).expect("save current");
    assert_eq!(
        UpdateSummaryCache::load_matching(&cache, &fp_legacy),
        Some(fresh)
    );

    // Changing host version, pinned flag, or entry version (with revision still 0!) changes fingerprint
    let fp_host = UpdateSummaryCache::fingerprint_inputs(
        &[(&manifest, None)],
        &indexes,
        Version::new(0, 4, 6),
        &policy,
    );
    assert_ne!(fp_legacy, fp_host);

    let pinned_state = InstallState {
        source_id: Some(OFFICIAL_SOURCE_ID.into()),
        repository: OFFICIAL_REPOSITORY.into(),
        installed_version: "0.1.0".into(),
        installed_tag: None,
        package_sha256: None,
        combined_sha256: "d".repeat(64),
        pinned: true,
        origin_kind: "registry".into(),
    };
    let fp_pinned = UpdateSummaryCache::fingerprint_inputs(
        &[(&manifest, Some(&pinned_state))],
        &indexes,
        Version::new(0, 4, 5),
        &policy,
    );
    assert_ne!(fp_legacy, fp_pinned);

    indexes
        .get_mut(OFFICIAL_SOURCE_ID)
        .expect("official")
        .plugins[0]
        .version = "1.0.3".into();
    let fp_entry = UpdateSummaryCache::fingerprint_inputs(
        &[(&manifest, None)],
        &indexes,
        Version::new(0, 4, 5),
        &policy,
    );
    assert_ne!(fp_legacy, fp_entry);
}

#[test]
fn rollback_removes_install_state_when_upgraded_from_legacy_install() {
    let tmp = tempfile::tempdir().expect("tmp");
    let plugins_dir = tmp.path().join("plugins");
    let data_dir = tmp.path().join("data");
    let src_v2 = tmp.path().join("src-v2");
    let installed_dir = plugins_dir.join("provider-zenmux");
    std::fs::create_dir_all(installed_dir.join("data")).expect("mkdir old");
    std::fs::write(installed_dir.join("data/keep.txt"), "user-data").expect("user data");

    let write_pkg = |dir: &Path, version: &str| {
        std::fs::create_dir_all(dir).expect("mkdir");
        std::fs::write(
            dir.join("plugin.toml"),
            format!(
                r#"
schema_version = 1
id = "provider-zenmux"
name = "ZenMux"
version = "{version}"
abi_version = "1.0"
kind = "wasm"
activation = "lazy"
repository = "{OFFICIAL_REPOSITORY}"
description = "zenmux fixture"

[[modules]]
slot = "provider"
name = "default"
cardinality = "multi"
"#
            ),
        )
        .expect("write toml");
        std::fs::write(dir.join("plugin.wasm"), b"\0asm\x01\0\0\0").expect("write wasm");
    };

    // Legacy 0.1.0 installed without plugin-state/provider-zenmux.json
    write_pkg(&installed_dir, "0.1.0");
    assert!(InstallState::load(&data_dir, "provider-zenmux").is_none());

    // Pack 1.0.2 and stage -> apply -> rollback
    write_pkg(&src_v2, "1.0.2");
    let (archive, pkg_sha) = package::pack(&src_v2).expect("pack v2");
    let mut entry = provider_entry("provider-zenmux", "1.0.2", OFFICIAL_REPOSITORY);
    entry.sha256 = pkg_sha;
    let old_manifest = Manifest::parse(
        &std::fs::read_to_string(installed_dir.join("plugin.toml")).expect("read old"),
    )
    .expect("parse old");
    let old_sha = digest_dir(&installed_dir, &old_manifest).expect("old digest");
    let src = Sources::default().sources[0].clone();
    let staged = stage_archive(
        &archive,
        &entry,
        &src,
        &plugins_dir,
        Some((&old_manifest, old_sha.as_str())),
        &HostPolicy::default(),
    )
    .expect("stage archive");
    assert_eq!(staged.diff.from_version.as_deref(), Some("0.1.0"));
    assert_eq!(staged.diff.to_version, "1.0.2");
    assert_eq!(
        staged.diff.old_combined_sha256.as_deref(),
        Some(old_sha.as_str())
    );

    let prev = apply(
        &plugins_dir,
        &data_dir,
        &staged,
        &staged.diff.new_combined_sha256,
    )
    .expect("apply");
    assert!(prev.is_none());
    assert!(InstallState::load(&data_dir, "provider-zenmux").is_some());

    let (rolled_ver, rolled_state) =
        rollback(&plugins_dir, &data_dir, "provider-zenmux").expect("rollback");
    assert_eq!(rolled_ver, "0.1.0");
    assert!(rolled_state.is_none());
    assert!(
        InstallState::load(&data_dir, "provider-zenmux").is_none(),
        "rolling back a legacy install must remove the new version's plugin-state file"
    );
    assert_eq!(
        std::fs::read_to_string(installed_dir.join("data/keep.txt")).expect("keep data"),
        "user-data"
    );
}

#[test]
fn repo_release_matching_official_repo_detects_update_while_foreign_stays_local_only() {
    let mut indexes = BTreeMap::new();
    indexes.insert(
        OFFICIAL_SOURCE_ID.to_string(),
        RegistryIndex {
            schema_version: 1,
            repository: OFFICIAL_REPOSITORY.into(),
            revision: 15,
            updated_at: String::new(),
            plugins: vec![provider_entry(
                "provider-zenmux",
                "1.0.2",
                OFFICIAL_REPOSITORY,
            )],
        },
    );
    let sources = Sources::default();
    let host_ver = Version::new(0, 4, 6);
    let policy = HostPolicy::default();

    // 1. repo_release from the exact same official repository detects 0.1.0 -> 1.0.2
    let official_manifest = provider_manifest("provider-zenmux", "0.1.0", OFFICIAL_REPOSITORY);
    let official_repo_state = InstallState {
        source_id: None,
        repository: format!("{OFFICIAL_REPOSITORY}/"),
        installed_version: "0.1.0".into(),
        installed_tag: Some("provider-zenmux-v0.1.0".into()),
        package_sha256: None,
        combined_sha256: "e".repeat(64),
        pinned: false,
        origin_kind: "repo_release".into(),
    };
    assert_eq!(
        check_update(
            &official_manifest,
            Some(&official_repo_state),
            &indexes,
            host_ver,
            &policy,
        ),
        UpdateStatus::UpdateAvailable {
            id: "provider-zenmux".into(),
            installed: "0.1.0".into(),
            latest: "1.0.2".into(),
            summary: Some("release 1.0.2".into()),
            changelog_url: None,
        }
    );
    assert_eq!(
        resolve_installed_source_id(&official_manifest, Some(&official_repo_state), &sources)
            .expect("resolve same-repo repo_release"),
        OFFICIAL_SOURCE_ID
    );

    // 2. Foreign repo_release stays LocalOnly and refuses cross-repo resolution
    let foreign_manifest = provider_manifest(
        "provider-zenmux",
        "0.1.0",
        "https://github.com/other/provider-zenmux",
    );
    let foreign_repo_state = InstallState {
        repository: "https://github.com/other/provider-zenmux".into(),
        ..official_repo_state.clone()
    };
    assert_eq!(
        check_update(
            &foreign_manifest,
            Some(&foreign_repo_state),
            &indexes,
            host_ver,
            &policy,
        ),
        UpdateStatus::LocalOnly {
            id: "provider-zenmux".into(),
        }
    );
    assert!(
        resolve_installed_source_id(&foreign_manifest, Some(&foreign_repo_state), &sources)
            .is_err()
    );

    // 3. dev_dir stays LocalOnly by default, but exposes matching registry source for opt-in rebind
    let dev_state = InstallState {
        origin_kind: "dev_dir".into(),
        ..official_repo_state
    };
    assert_eq!(
        check_update(
            &official_manifest,
            Some(&dev_state),
            &indexes,
            host_ver,
            &policy,
        ),
        UpdateStatus::LocalOnly {
            id: "provider-zenmux".into(),
        }
    );
    assert_eq!(
        matching_registry_source_for_local(
            &official_manifest,
            Some(&dev_state),
            &sources,
            &indexes,
        )
        .map(|s| s.id.as_str()),
        Some(OFFICIAL_SOURCE_ID)
    );
    assert!(
        matching_registry_source_for_local(
            &foreign_manifest,
            Some(&foreign_repo_state),
            &sources,
            &indexes,
        )
        .is_none()
    );
}

#[test]
fn non_canonical_dir_upgrade_cleans_old_folder_preserves_data_and_replaces_hint() {
    let tmp = tempfile::tempdir().expect("tmp");
    let plugins_dir = tmp.path().join("plugins");
    let data_dir = tmp.path().join("data");
    let src_v2 = tmp.path().join("src-v2");
    // Installed in non-canonical `plugins/zenmux` instead of `plugins/provider-zenmux`
    let non_canonical = plugins_dir.join("zenmux");
    std::fs::create_dir_all(non_canonical.join("data")).expect("mkdir legacy");
    std::fs::write(non_canonical.join("data/state.json"), r#"{"ok":true}"#).expect("data");

    let write_pkg = |dir: &Path, version: &str, abi: &str| {
        std::fs::create_dir_all(dir).expect("mkdir");
        std::fs::write(
            dir.join("plugin.toml"),
            format!(
                r#"
schema_version = 1
id = "provider-zenmux"
name = "ZenMux"
version = "{version}"
abi_version = "{abi}"
kind = "wasm"
activation = "lazy"
repository = "{OFFICIAL_REPOSITORY}"
description = "zenmux fixture"

[[modules]]
slot = "provider"
name = "default"
cardinality = "multi"
"#
            ),
        )
        .expect("write toml");
        std::fs::write(dir.join("plugin.wasm"), b"\0asm\x01\0\0\0").expect("write wasm");
    };

    // Legacy 0.1.0 with ABI 0.1 inside non-canonical folder name
    write_pkg(&non_canonical, "0.1.0", "0.1");
    let found = find_installed_plugins(&plugins_dir);
    assert_eq!(found.len(), 1);
    assert_eq!(found["provider-zenmux"].0, non_canonical);
    assert_eq!(found["provider-zenmux"].1.version, "0.1.0");

    // Upgrade to canonical 1.0.2 (ABI 1.0)
    write_pkg(&src_v2, "1.0.2", "1.0");
    let (archive, pkg_sha) = package::pack(&src_v2).expect("pack v2");
    let mut entry = provider_entry("provider-zenmux", "1.0.2", OFFICIAL_REPOSITORY);
    entry.sha256 = pkg_sha;
    let old_manifest = &found["provider-zenmux"].1;
    let old_sha = digest_dir(&non_canonical, old_manifest).expect("old digest");
    let src = Sources::default().sources[0].clone();
    let staged = stage_archive(
        &archive,
        &entry,
        &src,
        &plugins_dir,
        Some((old_manifest, old_sha.as_str())),
        &HostPolicy::default(),
    )
    .expect("stage archive");
    apply(
        &plugins_dir,
        &data_dir,
        &staged,
        &staged.diff.new_combined_sha256,
    )
    .expect("apply");

    let canonical = plugins_dir.join("provider-zenmux");
    assert!(canonical.join("plugin.toml").is_file());
    assert!(
        !non_canonical.exists(),
        "old non-canonical folder must be removed to prevent DuplicatePluginId"
    );
    assert_eq!(
        std::fs::read_to_string(canonical.join("data/state.json")).expect("keep data"),
        r#"{"ok":true}"#
    );

    // Verify explicit rebind helper works on dev_dir and rejects foreign repos
    let dev_state = InstallState {
        source_id: None,
        repository: OFFICIAL_REPOSITORY.into(),
        installed_version: "1.0.2".into(),
        installed_tag: None,
        package_sha256: None,
        combined_sha256: "f".repeat(64),
        pinned: true,
        origin_kind: "dev_dir".into(),
    };
    dev_state
        .save(&data_dir, "provider-zenmux")
        .expect("save dev");
    let rebound = rebind_installed_to_registry(
        &plugins_dir,
        &data_dir,
        "provider-zenmux",
        &Sources::default(),
    )
    .expect("rebind");
    assert_eq!(rebound.origin_kind, "registry");
    assert_eq!(rebound.source_id.as_deref(), Some(OFFICIAL_SOURCE_ID));
    assert!(rebound.pinned, "rebind must preserve pinned flag");

    // Verify generic `replaces` resolution (without any hardcoded `protocol-hub` fallback)
    let mut bridge = provider_entry("protocol-bridge", "1.0.1", OFFICIAL_REPOSITORY);
    let mut indexes = BTreeMap::new();
    indexes.insert(
        OFFICIAL_SOURCE_ID.to_string(),
        RegistryIndex {
            schema_version: 1,
            repository: OFFICIAL_REPOSITORY.into(),
            revision: 15,
            updated_at: String::new(),
            plugins: vec![bridge.clone()],
        },
    );
    assert!(find_replacement_entry("protocol-hub", &indexes).is_none());

    bridge.replaces = vec!["protocol-hub".into()];
    indexes.insert(
        OFFICIAL_SOURCE_ID.to_string(),
        RegistryIndex {
            schema_version: 1,
            repository: OFFICIAL_REPOSITORY.into(),
            revision: 16,
            updated_at: String::new(),
            plugins: vec![bridge],
        },
    );
    let (rep_src, rep_entry) =
        find_replacement_entry("protocol-hub", &indexes).expect("replacement");
    assert_eq!(rep_src, OFFICIAL_SOURCE_ID);
    assert_eq!(rep_entry.id, "protocol-bridge");
}

#[test]
fn check_update_treats_cold_cache_enabled_source_as_up_to_date_and_disabled_as_unavailable() {
    let manifest = provider_manifest("provider-zenmux", "1.0.0", OFFICIAL_REPOSITORY);
    let state = InstallState {
        source_id: Some(OFFICIAL_SOURCE_ID.into()),
        repository: OFFICIAL_REPOSITORY.into(),
        installed_version: "1.0.0".into(),
        installed_tag: None,
        package_sha256: None,
        combined_sha256: "a".repeat(64),
        pinned: false,
        origin_kind: "registry".into(),
    };
    let empty_indexes = BTreeMap::new();
    let enabled = BTreeSet::from([OFFICIAL_SOURCE_ID.to_string()]);
    let host_ver = Version::new(0, 4, 5);
    let policy = HostPolicy::default();

    // Enabled source with cold cache (no index JSON yet) -> UpToDate, NOT SourceUnavailable
    assert_eq!(
        check_update_with_enabled_sources(
            &manifest,
            Some(&state),
            &empty_indexes,
            &enabled,
            host_ver,
            &policy
        ),
        UpdateStatus::UpToDate {
            id: "provider-zenmux".into(),
            installed: "1.0.0".into(),
        }
    );

    // Missing or disabled source -> SourceUnavailable
    let disabled = BTreeSet::new();
    assert!(matches!(
        check_update_with_enabled_sources(
            &manifest,
            Some(&state),
            &empty_indexes,
            &disabled,
            host_ver,
            &policy
        ),
        UpdateStatus::SourceUnavailable { .. }
    ));
}
