//! A fixture-only reader; owner schemas define the full HTTP compatibility surface.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

const FIXTURE: &str = include_str!("../../../contracts/examples/novamotion-readback-v1.json");

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Readback {
    scenario_version: u32,
    headers: ScopeHeaders,
    sales_order: SalesOrder,
    expected_supply: ExpectedSupply,
    run_release: RunRelease,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ScopeHeaders {
    #[serde(rename = "X-Erp4us-Tenant")]
    tenant: Uuid,
    #[serde(rename = "X-Erp4us-Organization")]
    organization: Uuid,
}

#[derive(Deserialize, Serialize, Debug, PartialEq, Eq)]
enum Unit {
    #[serde(rename = "EA")]
    Each,
}

#[derive(Deserialize, Serialize, Debug, PartialEq, Eq)]
enum Currency {
    #[serde(rename = "EUR")]
    Euro,
}

#[derive(Deserialize, Serialize)]
struct SalesOrder {
    id: Uuid,
    status: String,
    revision: u32,
    created_at: String,
    confirmed_at: String,
    confirmation_event_id: Uuid,
    customer: Value,
    line: SalesLine,
    currency: Currency,
    total: String,
}

#[derive(Deserialize, Serialize)]
struct SalesLine {
    id: Uuid,
    sku: String,
    product_revision: String,
    name: String,
    unit: Unit,
    pieces: String,
    unit_price: String,
}

#[derive(Deserialize, Serialize)]
struct ExpectedSupply {
    plan_id: Uuid,
    batch_id: Uuid,
    sku: String,
    issued_at: String,
    observed_at: String,
    balance_status: BalanceStatus,
    outstanding_pieces: (),
    lines: Vec<SupplyLine>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum BalanceStatus {
    Unavailable,
}

#[derive(Deserialize, Serialize)]
struct SupplyLine {
    purchase_order_id: Uuid,
    purchase_line_id: Uuid,
    sku: String,
    #[serde(deserialize_with = "present_nullable_revision")]
    revision: Option<String>,
    unit: Unit,
    ordered_pieces: String,
    delivery: Delivery,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
enum Delivery {
    Unknown,
    Confirmed {
        confirmed_delivery_date: String,
        confirmation_revision: u32,
        recorded_at: String,
    },
}

#[derive(Deserialize, Serialize)]
struct RunRelease {
    state: String,
    run_id: Uuid,
    order_id: Uuid,
    line_id: Uuid,
    plan_id: Uuid,
    sku: String,
    revision: String,
    output_pieces: String,
    unit: Unit,
    inputs: Vec<RunInput>,
    released_at: String,
}

#[derive(Deserialize, Serialize)]
struct RunInput {
    sku: String,
    #[serde(deserialize_with = "present_nullable_revision")]
    revision: Option<String>,
    pieces: String,
}

// The owner requires the member even for an item without a revision.
fn present_nullable_revision<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    Option::deserialize(deserializer)
}

#[test]
fn scoped_readbacks_round_trip_with_exact_owner_references() {
    let readback: Readback = serde_json::from_str(FIXTURE).unwrap();
    let original: Value = serde_json::from_str(FIXTURE).unwrap();
    let encoded = serde_json::to_vec(&readback).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&encoded).unwrap(), original);

    let Readback {
        scenario_version,
        headers,
        sales_order,
        expected_supply,
        run_release,
    } = readback;
    assert_eq!(scenario_version, 1);
    assert_eq!(
        headers.tenant,
        Uuid::parse_str("ddcae139-c1e8-47d2-8b48-349cb6f30ce5").unwrap()
    );
    assert_eq!(
        headers.organization,
        Uuid::parse_str("3e793fb5-75a7-45f6-8f66-45a58fcec674").unwrap()
    );
    assert_eq!(run_release.order_id, sales_order.id);
    assert_eq!(run_release.line_id, sales_order.line.id);
    assert_eq!(run_release.plan_id, expected_supply.plan_id);
    assert_eq!(sales_order.currency, Currency::Euro);
    assert_eq!(sales_order.total, "24900.00");
    assert_eq!(sales_order.line.unit_price, "2490.00");
    assert_eq!(sales_order.line.pieces, "10");
    assert_eq!(run_release.output_pieces, "10");

    let [issued_line] = expected_supply.lines.as_slice() else {
        panic!("expected exactly one issued end-plate line");
    };
    let end_plate_input = run_release
        .inputs
        .iter()
        .find(|input| input.sku == expected_supply.sku)
        .unwrap();
    assert_eq!(issued_line.sku, end_plate_input.sku);
    assert_eq!(issued_line.revision, end_plate_input.revision);
    assert_eq!(end_plate_input.revision, None);
    assert_eq!(issued_line.ordered_pieces, "12");
    assert_eq!(end_plate_input.pieces, "20");
}

#[test]
fn reader_requires_scope_and_preserves_explicit_unknowns() {
    let original: Value = serde_json::from_str(FIXTURE).unwrap();
    let mut before_confirmation = original.clone();
    before_confirmation["expected_supply"]["lines"][0]["delivery"] = json!({"status": "unknown"});
    let readback: Readback = serde_json::from_value(before_confirmation.clone()).unwrap();
    assert_eq!(serde_json::to_value(readback).unwrap(), before_confirmation);

    let mut missing_balance = original.clone();
    missing_balance["expected_supply"]
        .as_object_mut()
        .unwrap()
        .remove("outstanding_pieces");
    assert!(serde_json::from_value::<Readback>(missing_balance).is_err());

    let mut zero_balance = original.clone();
    zero_balance["expected_supply"]["outstanding_pieces"] = json!("0");
    assert!(serde_json::from_value::<Readback>(zero_balance).is_err());

    let mut missing_revision = original.clone();
    missing_revision["expected_supply"]["lines"][0]
        .as_object_mut()
        .unwrap()
        .remove("revision");
    assert!(serde_json::from_value::<Readback>(missing_revision).is_err());

    let mut missing_organization = original;
    missing_organization["headers"]
        .as_object_mut()
        .unwrap()
        .remove("X-Erp4us-Organization");
    assert!(serde_json::from_value::<Readback>(missing_organization).is_err());
}
