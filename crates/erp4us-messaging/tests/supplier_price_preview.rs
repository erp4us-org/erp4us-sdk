//! Test-only reader for synthetic HTTP responses; no owner schema or live service.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

const FIXTURE: &str = include_str!("../../../contracts/examples/supplier-price-preview.json");

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Preview {
    supplier_id: Uuid,
    rows: Vec<Row>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Row {
    source_line: u8,
    source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    proposed: Option<Proposal>,
    outcome: Outcome,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Proposal {
    supplier_item_id: String,
    price: String,
    currency: String,
    unit: String,
    effective_date: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(
    tag = "status",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Outcome {
    CurrentPriceUnknown {
        article_id: Uuid,
        mapping_source: String,
    },
    DuplicateRow,
    ConflictingRows,
    InvalidRow {
        reason: String,
    },
    MappingNotFound,
    MappingUnavailable,
}

#[test]
fn typed_preview_preserves_the_synthetic_responses() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let cases = fixture["cases"].as_object().unwrap();
    for (name, case) in cases {
        let response = &case["response"];
        let preview: Preview = serde_json::from_value(response.clone()).unwrap();

        assert_eq!(
            serde_json::to_value(&preview).unwrap(),
            *response,
            "{name}: decoding and encoding must retain decimal strings and source evidence"
        );
    }
}

#[test]
fn typed_preview_rejects_numeric_prices_guessed_current_prices_and_unknown_statuses() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let response = &fixture["cases"]["catalogueAvailable"]["response"];

    let mut numeric_price = response.clone();
    numeric_price["rows"][0]["proposed"]["price"] = serde_json::json!(12.50);
    assert!(serde_json::from_value::<Preview>(numeric_price).is_err());

    let mut guessed_price = response.clone();
    guessed_price["rows"][0]["outcome"]["currentPrice"] = serde_json::json!("10.00");
    assert!(serde_json::from_value::<Preview>(guessed_price).is_err());

    let mut unknown_status = response.clone();
    unknown_status["rows"][1]["outcome"]["status"] = serde_json::json!("applied");
    assert!(serde_json::from_value::<Preview>(unknown_status).is_err());
}
