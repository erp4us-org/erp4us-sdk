use erp4us_registry_models::{
    Budget, BudgetState, BudgetUnknownReason, Capability, ConfigurationFile,
    ConfigurationManagement, Currency, EndpointPolicy, Euro, ProfileReason, ProviderProtocol, Role,
    Status,
};
use serde_json::{Value, json};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/status-v1.json")).unwrap()
}

#[test]
fn effective_must_be_present_even_when_null() {
    let mut status = fixture()["no_model"].clone();
    let disabled: Status = serde_json::from_value(status.clone()).unwrap();
    assert_eq!(
        disabled.configuration_management,
        ConfigurationManagement::OperatorFileRestart
    );
    assert_eq!(
        disabled.configuration_file,
        ConfigurationFile::NotConfigured
    );
    assert!(disabled.effective.is_none());
    status.as_object_mut().unwrap().remove("effective");
    assert!(serde_json::from_value::<Status>(status).is_err());
}

#[test]
fn unknown_and_not_configured_budgets_are_distinct_from_known_zero() {
    let data = fixture();
    let mut budget = data["unknown_budget"].clone();
    let unknown: Budget = serde_json::from_value(budget.clone()).unwrap();
    assert_eq!(
        unknown.state,
        BudgetState::Unknown {
            reason: BudgetUnknownReason::LedgerUnsettled
        }
    );
    assert_eq!(unknown.limit.unwrap().as_str(), "20.000000");
    assert_eq!(unknown.demo_ceiling.unwrap().as_str(), "20.000000");
    budget["available"] = json!(null);
    assert!(serde_json::from_value::<Budget>(budget).is_err());

    let absent: Budget = serde_json::from_value(data["not_configured_budget"].clone()).unwrap();
    assert_eq!(absent.state, BudgetState::NotConfigured);
    assert_eq!((absent.limit, absent.demo_ceiling), (None, None));

    let mut budget = data["known"]["effective"]["budget"].clone();
    budget["spent"] = json!("0.000000");
    budget["reserved"] = json!("0.000000");
    budget["available"] = json!("20.000000");
    budget["warning"] = json!(false);
    let zero: Budget = serde_json::from_value(budget).unwrap();
    assert!(
        matches!(zero.state, BudgetState::Known { spent, warning: false, .. }
        if spent.as_str() == "0.000000")
    );
}

#[test]
fn reads_effective_profiles_and_exact_budget_amounts() {
    let status: Status = serde_json::from_value(fixture()["known"].clone()).unwrap();
    assert_eq!(
        status.configuration_file,
        ConfigurationFile::RestartRequired
    );
    let model = status.effective.unwrap();
    assert_eq!(model.endpoint_policy, EndpointPolicy::LoopbackNoUpstream);
    let [fast, assistant, reasoning, embedding] = model.profiles;
    assert_eq!(
        [fast.role, assistant.role, reasoning.role, embedding.role],
        [
            Role::Fast,
            Role::Assistant,
            Role::Reasoning,
            Role::Embedding
        ]
    );
    assert!(fast.configured && fast.usable);
    assert_eq!(fast.capability, Some(Capability::Text));
    assert_eq!(fast.reason, None);
    assert_eq!(fast.profile_id.as_deref(), Some("fixture-text"));
    let provider = fast.provider.unwrap();
    assert_eq!(provider.protocol, ProviderProtocol::OpenaiCompatible);
    assert_eq!(provider.model, "fixture-text-model");
    assert_eq!(provider.max_input_tokens.get(), 4096);
    assert_eq!(provider.secret_reference, None);
    assert!(fast.connection_test_available);
    assert!(assistant.configured && !assistant.usable);
    assert_eq!(assistant.reason, Some(ProfileReason::Disabled));
    assert_eq!(assistant.capability, Some(Capability::StructuredProposal));
    assert!(!reasoning.configured && !reasoning.usable);
    assert_eq!(reasoning.reason, Some(ProfileReason::Unrouted));
    assert_eq!(reasoning.profile_id, None);
    assert!(embedding.configured && !embedding.usable);
    assert_eq!(embedding.embedding_dimensions, Some(768));
    assert_eq!(embedding.reason, Some(ProfileReason::AdapterUnavailable));

    assert_eq!(model.budget.currency, Currency::Eur);
    assert_eq!(model.budget.limit.unwrap().as_str(), "20.000000");
    assert_eq!(model.budget.demo_ceiling, None);
    let BudgetState::Known {
        month,
        spent,
        reserved,
        available,
        warning,
    } = model.budget.state
    else {
        panic!("expected a known budget");
    };
    assert_eq!(month, "2026-12");
    assert_eq!(spent.to_string(), "15.999999");
    assert_eq!(reserved.as_str(), "0.000002");
    assert_eq!(available.as_str(), "3.999999");
    assert!(warning);
}

#[test]
fn rejects_malformed_budget_states_and_keeps_additive_fields_compatible() {
    let data = fixture();
    let known = &data["known"]["effective"]["budget"];
    let unknown = &data["unknown_budget"];
    let absent = &data["not_configured_budget"];
    for (base, field, value) in [
        (known, "currency", json!("USD")),
        (known, "month", json!("2026-13")),
        (known, "reserved", json!(null)),
        (known, "reason", json!(null)),
        (unknown, "available", json!("0.000000")),
        (absent, "warning", json!(false)),
    ] {
        let mut budget = base.clone();
        budget[field] = value;
        assert!(serde_json::from_value::<Budget>(budget).is_err(), "{field}");
    }
    for (base, field) in [
        (known, "spent"),
        (known, "limit"),
        (absent, "demo_ceiling"),
        (unknown, "reason"),
    ] {
        let mut budget = base.clone();
        budget.as_object_mut().unwrap().remove(field);
        assert!(serde_json::from_value::<Budget>(budget).is_err(), "{field}");
    }
    let duplicate = known.to_string().replacen('{', "{\"state\":\"known\",", 1);
    assert!(serde_json::from_str::<Budget>(&duplicate).is_err());
    let mut extended = known.clone();
    extended["future"] = json!(true);
    assert_eq!(
        serde_json::from_value::<Budget>(extended).unwrap(),
        serde_json::from_value::<Budget>(known.clone()).unwrap()
    );
}

#[test]
fn rejects_invalid_profiles_and_missing_nullable_fields() {
    let known = fixture()["known"].clone();
    let profile = known["effective"]["profiles"][0].clone();
    let mut reordered = known.clone();
    reordered["effective"]["profiles"]
        .as_array_mut()
        .unwrap()
        .swap(0, 1);
    let mut duplicate_role = known.clone();
    duplicate_role["effective"]["profiles"][1]["role"] = json!("fast");
    let mut extra = known.clone();
    extra["effective"]["profiles"]
        .as_array_mut()
        .unwrap()
        .push(profile);
    let mut short = known.clone();
    short["effective"]["profiles"].as_array_mut().unwrap().pop();
    let mut invalid_provider = known.clone();
    invalid_provider["effective"]["profiles"][0]["provider"]["max_input_tokens"] = json!(0);
    let mut invalid_reason = known.clone();
    invalid_reason["effective"]["profiles"][0]["reason"] = json!("disabled");
    for invalid in [
        reordered,
        duplicate_role,
        extra,
        short,
        invalid_provider,
        invalid_reason,
    ] {
        assert!(serde_json::from_value::<Status>(invalid).is_err());
    }
    for field in [
        "profile_id",
        "reason",
        "capability",
        "provider",
        "embedding_dimensions",
    ] {
        let mut missing = known.clone();
        missing["effective"]["profiles"][0]
            .as_object_mut()
            .unwrap()
            .remove(field);
        assert!(
            serde_json::from_value::<Status>(missing).is_err(),
            "{field}"
        );
    }
    let mut missing = known.clone();
    missing["effective"]["profiles"][0]["provider"]
        .as_object_mut()
        .unwrap()
        .remove("secret_reference");
    assert!(serde_json::from_value::<Status>(missing).is_err());
}

#[test]
fn euro_preserves_six_decimal_places_and_rejects_noncanonical_values() {
    for amount in [
        "0.000000",
        "18446744073709.551615",
        "1000000000000000000000000.000001",
    ] {
        assert_eq!(
            serde_json::from_value::<Euro>(json!(amount))
                .unwrap()
                .as_str(),
            amount
        );
    }
    for invalid in [
        json!("01.000000"),
        json!("-1.000000"),
        json!("+1.000000"),
        json!("1e0"),
        json!("0.00000"),
        json!("0.0000001"),
        json!("１.000000"),
        json!(0.0),
    ] {
        assert!(serde_json::from_value::<Euro>(invalid).is_err());
    }
}
