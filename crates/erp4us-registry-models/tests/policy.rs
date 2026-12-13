use erp4us_registry_models::{
    Capability, EditableRole, Policy, PolicyInputError, PolicyRoutes, PolicySelection, PolicyState,
    ProfileId, ReplacePolicy,
};
use serde_json::{Value, json};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/policy-v1.json")).unwrap()
}

#[test]
fn decodes_owner_policy_and_encodes_one_complete_replacement() {
    let data = fixture();
    let before: Policy = serde_json::from_value(data["read_before_edit"].clone()).unwrap();
    assert_eq!(before.state, PolicyState::Disabled);
    assert_eq!(before.saved, None);
    assert_eq!(before.active, PolicyRoutes::default());
    assert_eq!(
        before.available_profiles[0].profile_id.as_str(),
        "local-assistant"
    );
    assert_eq!(before.available_profiles[0].capability, Capability::Text);
    assert_eq!(
        before.available_profiles[0].eligible_roles,
        [EditableRole::Assistant, EditableRole::Reasoning]
    );
    let after: Policy = serde_json::from_value(data["read_after_edit"].clone()).unwrap();
    assert_eq!(after.state, PolicyState::Active);
    assert_ne!(before.revision, after.revision);
    let selection = after.saved.unwrap();
    assert!(selection.enabled());
    assert_eq!(selection.routes(), &after.active);
    let command = ReplacePolicy::new(before.revision, selection);
    assert_eq!(serde_json::to_value(&command).unwrap(), data["replace"]);
}

#[test]
fn review_required_retains_saved_routes_without_inventing_active_routes() {
    let mut body = fixture()["read_after_edit"].clone();
    body["state"] = json!("review_required");
    body["active"] = json!({});
    body["available_profiles"] = json!([{
        "profile_id": "embedding-only", "capability": "embedding",
        "eligible_roles": [], "future_display_hint": "ignored"
    }]);
    body["future_member"] = json!({"ignored": true});
    let policy: Policy = serde_json::from_value(body).unwrap();
    assert_eq!(policy.state, PolicyState::ReviewRequired);
    assert_eq!(policy.active, PolicyRoutes::default());
    let retained = policy.saved.unwrap();
    assert!(retained.enabled());
    assert_eq!(
        retained.routes().assistant.as_ref().unwrap().as_str(),
        "local-assistant"
    );
    assert!(policy.available_profiles[0].eligible_roles.is_empty());
}

#[test]
fn rejects_unknown_roles_malformed_ids_and_missing_required_members() {
    let data = fixture();
    for (field, invalid) in [
        ("revision", json!("a".repeat(63))),
        ("revision", json!("A".repeat(64))),
        ("state", json!("enabled")),
        ("active", json!({"fast": "local-assistant"})),
        ("active", json!({"assistant": null})),
        ("active", json!({"assistant": "https://example.invalid"})),
        (
            "saved",
            json!({"enabled": true, "routes": {"reasoning": "local-reasoning"}}),
        ),
        (
            "saved",
            json!({"enabled": false, "routes": {}, "unexpected": true}),
        ),
        (
            "available_profiles",
            json!([{
                "profile_id": "local-assistant", "capability": "text", "eligible_roles": ["assistant", "assistant"]
            }]),
        ),
        (
            "available_profiles",
            json!([{
                "profile_id": "local-assistant", "capability": "text", "eligible_roles": ["embedding"]
            }]),
        ),
    ] {
        let mut bad = data["read_after_edit"].clone();
        bad[field] = invalid;
        assert!(serde_json::from_value::<Policy>(bad).is_err(), "{field}");
    }
    for field in ["revision", "state", "saved", "active", "available_profiles"] {
        let mut bad = data["read_before_edit"].clone();
        bad.as_object_mut().unwrap().remove(field);
        assert!(serde_json::from_value::<Policy>(bad).is_err(), "{field}");
    }
    let duplicate = r#"{"assistant":"local-assistant","assistant":"local-reasoning"}"#;
    assert!(serde_json::from_str::<PolicyRoutes>(duplicate).is_err());
}

#[test]
fn disabled_replacement_can_keep_routes_and_omits_unselected_roles() {
    assert_eq!(
        PolicySelection::new(true, PolicyRoutes::default()),
        Err(PolicyInputError::MissingAssistantRoute)
    );
    for id in ["", "-first", "a/first", "é", "a\n", &"a".repeat(65)] {
        assert_eq!(
            id.parse::<ProfileId>(),
            Err(PolicyInputError::InvalidProfileId)
        );
    }
    let data = fixture();
    let before: Policy = serde_json::from_value(data["read_before_edit"].clone()).unwrap();
    let selection = PolicySelection::new(
        false,
        PolicyRoutes {
            reasoning: Some("A".repeat(64).parse().unwrap()),
            ..PolicyRoutes::default()
        },
    )
    .unwrap();
    let command = ReplacePolicy::new(before.revision, selection);
    assert_eq!(
        serde_json::to_value(command).unwrap(),
        json!({
            "expected_revision": data["replace"]["expected_revision"],
            "enabled": false,
            "routes": {"reasoning": "A".repeat(64)}
        })
    );
}
