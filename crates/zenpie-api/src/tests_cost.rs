use super::{BillingMode, ModelPricing, UsageCostInput, calculate_usage_cost};

fn base_input<'a>(model_id: Option<&'a str>) -> UsageCostInput<'a> {
    UsageCostInput {
        input_tokens: 10_000,
        output_tokens: 2_000,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        cache_write_1h_tokens: 0,
        reasoning_tokens: 0,
        billing_mode: BillingMode::Payg,
        provider_multiplier: 1.0,
        service_tier: None,
        model_id,
    }
}

#[test]
fn one_hour_cache_write_only_charges_double_input_for_claude_by_default() {
    let pricing = ModelPricing {
        input: Some(2.0),
        output: Some(8.0),
        cache_write: Some(2.5),
        ..ModelPricing::default()
    };
    let mut input = base_input(Some("gpt-5.4"));
    input.input_tokens = 1_000;
    input.cache_write_tokens = 1_000;
    input.cache_write_1h_tokens = 1_000;
    let non_claude = calculate_usage_cost(Some(&pricing), input);
    assert!(non_claude.has_pricing);
    assert!((non_claude.cache_write_1h_usd - 0.0025).abs() < 1e-9);

    input.model_id = Some("anthropic/claude-sonnet-4-5");
    let claude = calculate_usage_cost(Some(&pricing), input);
    assert!((claude.cache_write_1h_usd - 0.004).abs() < 1e-9);

    let explicit = ModelPricing {
        cache_write_1h: Some(5.0),
        ..pricing.clone()
    };
    let explicit_claude = calculate_usage_cost(Some(&explicit), input);
    assert!((explicit_claude.cache_write_1h_usd - 0.005).abs() < 1e-9);
}

#[test]
fn tier_uses_total_prompt_including_cached_tokens_and_billing_modes_differ() {
    let pricing = ModelPricing {
        input: Some(2.0),
        output: Some(10.0),
        cache_read: Some(0.2),
        over_200k: Some(Box::new(super::ModelPricingTier {
            input: Some(4.0),
            output: Some(20.0),
            cache_read: Some(0.4),
            ..super::ModelPricingTier::default()
        })),
        ..ModelPricing::default()
    };
    let input = UsageCostInput {
        input_tokens: 200_100,
        output_tokens: 1_000,
        cache_read_tokens: 100_000,
        billing_mode: BillingMode::Subscription,
        ..base_input(Some("claude-sonnet-4-5"))
    };
    let out = calculate_usage_cost(Some(&pricing), input);
    assert!(out.has_pricing);
    assert_eq!(out.billed_usd, 0.0);
    assert!((out.input_usd - (100_100.0 * 4.0 / 1e6)).abs() < 1e-9);
    assert!((out.cache_read_usd - (100_000.0 * 0.4 / 1e6)).abs() < 1e-9);
    assert!(out.list_usd > 0.0);

    let local = calculate_usage_cost(
        Some(&pricing),
        UsageCostInput {
            billing_mode: BillingMode::Local,
            ..input
        },
    );
    assert!(!local.has_pricing);
    assert_eq!(local.list_usd, 0.0);
}
