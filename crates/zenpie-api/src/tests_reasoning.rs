use serde_json::json;

use crate::{FederationModel, ProviderModelLimit, RouterConfigDto, RouterRouteDto};

#[test]
fn router_route_dto_reasoning_efforts_serde_is_backward_compatible() {
    let legacy = json!({
        "routes": [{
            "name": "legacy-route",
            "candidates": []
        }]
    });
    let parsed: RouterConfigDto = serde_json::from_value(legacy).expect("deserialize legacy");
    assert_eq!(parsed.routes.len(), 1);
    assert!(parsed.routes[0].reasoning_efforts.is_empty());

    let serialized_empty = serde_json::to_value(&parsed.routes[0]).expect("serialize empty");
    assert!(
        serialized_empty.get("reasoning_efforts").is_none(),
        "empty reasoning_efforts must be omitted"
    );

    let with_efforts = RouterRouteDto {
        name: "custom-route".into(),
        reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
        ..Default::default()
    };
    let wire = serde_json::to_value(&with_efforts).expect("serialize explicit");
    assert_eq!(wire["reasoning_efforts"], json!(["low", "medium", "high"]));
    let roundtrip: RouterRouteDto = serde_json::from_value(wire).expect("roundtrip");
    assert_eq!(roundtrip, with_efforts);
}

#[test]
fn federation_model_reasoning_and_limit_serde_is_backward_compatible() {
    let legacy = json!({
        "id": "gpt-5",
        "protocols": ["openai_chat"],
        "health": "healthy"
    });
    let parsed: FederationModel = serde_json::from_value(legacy).expect("deserialize legacy");
    assert_eq!(parsed.id, "gpt-5");
    assert!(parsed.reasoning_efforts.is_empty());
    assert_eq!(parsed.default_reasoning_effort, None);
    assert_eq!(parsed.limit, None);

    let wire_empty = serde_json::to_value(&parsed).expect("serialize empty");
    assert!(wire_empty.get("reasoning_efforts").is_none());
    assert!(wire_empty.get("default_reasoning_effort").is_none());
    assert!(wire_empty.get("limit").is_none());

    let rich = FederationModel {
        id: "o3-pro".into(),
        protocols: vec!["openai_responses".into()],
        health: "healthy".into(),
        upstream_summary: None,
        reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
        default_reasoning_effort: Some("medium".into()),
        limit: Some(ProviderModelLimit {
            context: Some(200_000),
            output: Some(100_000),
        }),
    };
    let wire = serde_json::to_value(&rich).expect("serialize rich");
    assert_eq!(wire["reasoning_efforts"], json!(["low", "medium", "high"]));
    assert_eq!(wire["default_reasoning_effort"], json!("medium"));
    assert_eq!(
        wire["limit"],
        json!({"context": 200_000, "output": 100_000})
    );
    let roundtrip: FederationModel = serde_json::from_value(wire).expect("roundtrip");
    assert_eq!(roundtrip, rich);
}
