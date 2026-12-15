use zenpie_api::{
    AddPeerRequest, AddPoolKeyRequest, ClearLogsResult, NewKeyResponse, SyncConfigDto,
    SyncConfigUpdateResponse, SyncGatewaySnapshot, SyncTestRequest, UpdatePeerRequest,
    UpdatePoolKeyRequest, paths,
};

#[test]
fn clear_logs_contract_roundtrips_and_defaults() {
    assert_eq!(paths::LOGS_CLEAR, "/api/v1/logs/clear");
    let res = ClearLogsResult {
        freed_bytes: 12_345,
        removed_files: 3,
        truncated_files: 2,
    };
    let json = serde_json::to_string(&res).expect("ser");
    assert_eq!(
        serde_json::from_str::<ClearLogsResult>(&json).expect("de"),
        res
    );
    let empty: ClearLogsResult = serde_json::from_str("{}").expect("default");
    assert_eq!(empty, ClearLogsResult::default());
}

#[test]
fn secret_bearing_dtos_redact_credentials_in_debug() {
    let secret = "super-secret-value-987654321";

    let new_key = NewKeyResponse {
        id: "k1".into(),
        secret: secret.into(),
    };
    assert!(!format!("{new_key:?}").contains(secret));

    let add_pool = AddPoolKeyRequest {
        label: "l".into(),
        secret: secret.into(),
        ..AddPoolKeyRequest::default()
    };
    assert!(!format!("{add_pool:?}").contains(secret));

    let upd_pool = UpdatePoolKeyRequest {
        secret: Some(secret.into()),
        ..UpdatePoolKeyRequest::default()
    };
    assert!(!format!("{upd_pool:?}").contains(secret));

    let add_peer = AddPeerRequest {
        id: "p1".into(),
        inference_url: "http://127.0.0.1:3625".into(),
        api_key: secret.into(),
        ..AddPeerRequest::default()
    };
    assert!(!format!("{add_peer:?}").contains(secret));

    let upd_peer = UpdatePeerRequest {
        api_key: Some(secret.into()),
        ..UpdatePeerRequest::default()
    };
    assert!(!format!("{upd_peer:?}").contains(secret));

    let sync_cfg = SyncConfigDto {
        git_token: Some(secret.into()),
        ..SyncConfigDto::default()
    };
    assert!(!format!("{sync_cfg:?}").contains(secret));

    let sync_upd = SyncConfigUpdateResponse {
        generated_sync_key: Some(secret.into()),
        ..SyncConfigUpdateResponse::default()
    };
    assert!(!format!("{sync_upd:?}").contains(secret));

    let sync_test = SyncTestRequest {
        git_token: Some(secret.into()),
        ..SyncTestRequest::default()
    };
    assert!(!format!("{sync_test:?}").contains(secret));

    let mut secrets_map = std::collections::BTreeMap::new();
    secrets_map.insert("k".into(), secret.into());
    let snap = SyncGatewaySnapshot {
        secrets: secrets_map,
        ..SyncGatewaySnapshot::default()
    };
    assert!(!format!("{snap:?}").contains(secret));
}
