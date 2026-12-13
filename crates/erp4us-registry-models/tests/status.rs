use erp4us_registry_models::{Budget, BudgetState, BudgetUnknownReason, Euro, Status};
use serde_json::json;

#[test]
fn effective_must_be_present_even_when_null() {
    let mut status = json!({
        "configuration_management": "operator_file_restart",
        "configuration_file": "not_configured",
        "effective": null
    });
    assert!(
        serde_json::from_value::<Status>(status.clone())
            .unwrap()
            .effective
            .is_none()
    );
    status.as_object_mut().unwrap().remove("effective");
    assert!(serde_json::from_value::<Status>(status).is_err());
}

#[test]
fn unknown_budget_has_a_reason_and_no_balance_fields() {
    let mut budget = json!({
        "currency": "EUR",
        "limit": null,
        "demo_ceiling": null,
        "state": "unknown",
        "reason": "ledger_unsettled"
    });
    assert_eq!(
        serde_json::from_value::<Budget>(budget.clone())
            .unwrap()
            .state,
        BudgetState::Unknown {
            reason: BudgetUnknownReason::LedgerUnsettled
        }
    );
    budget["available"] = json!(null);
    assert!(serde_json::from_value::<Budget>(budget).is_err());
}

#[test]
fn euro_preserves_six_decimal_places_and_rejects_noncanonical_values() {
    let amount = "18446744073709.551615";
    assert_eq!(
        serde_json::from_value::<Euro>(json!(amount))
            .unwrap()
            .as_str(),
        amount
    );
    for invalid in [
        json!("01.000000"),
        json!("-1.000000"),
        json!("0.0000001"),
        json!(0.0),
    ] {
        assert!(serde_json::from_value::<Euro>(invalid).is_err());
    }
}
