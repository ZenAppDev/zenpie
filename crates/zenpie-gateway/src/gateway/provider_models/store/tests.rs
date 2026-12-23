use zenpie_core::config::NewPoolKey;
use zenpie_core::crypto::MasterKey;

use super::*;

fn configured_cfg(plugin_id: &str, pool: &str) -> GatewayConfig {
    let key = MasterKey::from_bytes([9u8; 32]);
    let mut cfg = GatewayConfig::default();
    cfg.add_pool_key(
        &key,
        plugin_id,
        pool,
        NewPoolKey {
            label: "k1",
            secret: "sk-test-0001",
            weight: 1,
            priority: 0,
        },
    )
    .expect("add key");
    cfg
}

#[test]
fn next_refresh_delay_backs_off_non_ok_and_stale_entries_without_1hz_spin() {
    let tmp = tempfile::tempdir().expect("tmp");
    let store = ProviderModelsStore::open_with_ttl(tmp.path(), 900);
    let active = BTreeSet::from(["provider-alpha".to_string()]);
    let cfg = configured_cfg("provider-alpha", "alpha");

    assert_eq!(
        store.next_refresh_delay(1_000, &active, &GatewayConfig::default()),
        None
    );

    let meta = ProviderMeta {
        plugin_id: "provider-alpha",
        provider_id: "alpha",
        label: "Alpha",
        pool: "alpha",
        protocols: &[],
    };
    store.record_result(
        meta,
        Ok(vec![ProviderModelItem {
            id: "m1".into(),
            enabled: true,
            ..Default::default()
        }]),
        10,
        1_000,
    );

    assert_eq!(
        store.next_refresh_delay(1_100, &active, &cfg),
        Some(Duration::from_secs(800))
    );

    assert_eq!(
        store.next_refresh_delay(2_000, &active, &cfg),
        Some(AUTO_REFRESH_POLL_INTERVAL)
    );

    for status in [
        ProviderModelFetchStatus::Unconfigured,
        ProviderModelFetchStatus::Unsupported,
        ProviderModelFetchStatus::Error,
    ] {
        store.record_result(meta, Err((status, "auth failed".into())), 5, 2_000);
        assert_eq!(
            store.next_refresh_delay(2_000, &active, &cfg),
            Some(AUTO_REFRESH_POLL_INTERVAL),
            "status {status:?} must back off instead of 1 Hz spin"
        );
    }
}
