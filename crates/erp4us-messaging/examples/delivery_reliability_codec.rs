//! Independent, fixture-only reader for Procurement delivery reliability assessment v1.

use serde::{Deserialize, Serialize};
use std::io;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct DeliveryReliability {
    plan_id: String,
    batch_id: String,
    line: IssuedLine,
    requested_delivery: Option<BuyerRequest>,
    original_confirmation: Option<Commitment>,
    latest_confirmation: Option<Commitment>,
    assessment_version: u32,
    status: Status,
    unavailable_sources: [UnavailableSource; 2],
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct IssuedLine {
    purchase_order_id: String,
    purchase_line_id: String,
    sku: String,
    revision: Option<String>,
    unit: String,
    ordered_pieces: String,
    supplier: Supplier,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Supplier {
    id: String,
    code: String,
    name: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct BuyerRequest {
    date: String,
    actor_id: String,
    terms_revision: u32,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Commitment {
    revision: u32,
    confirmed_delivery_date: String,
    recorded_at: String,
    actor_id: String,
    command_id: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Unknown,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum UnavailableSource {
    AcceptedReceiptTimelineAtCutoff,
    BusinessDateCutoff,
}

fn main() -> serde_json::Result<()> {
    let response: DeliveryReliability = serde_json::from_reader(io::stdin().lock())?;
    serde_json::to_writer(io::stdout().lock(), &response)
}
