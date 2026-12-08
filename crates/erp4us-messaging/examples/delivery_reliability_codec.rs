//! Independent, fixture-only reader for Procurement delivery reliability assessment v1.

use serde::{Deserialize, Serialize};
use std::io;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

#[path = "support/receipt_timing.rs"]
mod receipt_timing;
use receipt_timing::Timing;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Joined {
    commitment_evidence: DeliveryReliability,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    receipt_timing: Option<Timing>,
}

impl Joined {
    fn check_fixture(&self) {
        assert_eq!(self.commitment_evidence.assessment_version, 1);
        let Some(timing) = &self.receipt_timing else {
            return;
        };
        let head = &timing.checkpoint;
        let line = &self.commitment_evidence.line;
        assert_eq!(head.plan_id.to_string(), self.commitment_evidence.plan_id);
        assert_eq!(head.purchase_order_id.to_string(), line.purchase_order_id);
        assert_eq!(head.purchase_line_id.to_string(), line.purchase_line_id);
        assert_eq!(head.sku, line.sku);
        assert_eq!(head.revision, line.revision);
        assert_eq!(head.unit, line.unit);
        assert_eq!(timing.record_completeness, "complete");
        assert_eq!(head.through_receipt_sequence, timing.receipts.len());
        assert!(timing.receipts.len() <= 50);

        let observed = instant(&head.observed_at);
        let mut accepted = 0u64;
        for (index, lot) in timing.receipts.iter().enumerate() {
            assert_eq!(lot.sequence, index + 1);
            accepted += u64::from(lot.pieces.parse::<u32>().unwrap());
            let posted = instant(&lot.posted_at);
            assert!(posted <= observed);
            match lot.effective_accepted_at.as_deref() {
                Some(effective) => {
                    assert_eq!(lot.effective_time_source, "receiver_attested");
                    assert!(instant(effective) <= posted);
                }
                None => assert_eq!(lot.effective_time_source, "unknown"),
            }
        }
        assert_eq!(accepted.to_string(), head.accepted_pieces);
    }
}

fn instant(value: &str) -> OffsetDateTime {
    OffsetDateTime::parse(value, &Rfc3339).unwrap()
}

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
    let input = io::stdin().lock();
    let output = io::stdout().lock();
    match std::env::args().nth(1).as_deref() {
        Some("joined") => {
            let response: Joined = serde_json::from_reader(input)?;
            response.check_fixture();
            serde_json::to_writer(output, &response)
        }
        Some("inventory") => {
            let response: Timing = serde_json::from_reader(input)?;
            serde_json::to_writer(output, &response)
        }
        None => {
            let response: DeliveryReliability = serde_json::from_reader(input)?;
            serde_json::to_writer(output, &response)
        }
        Some(mode) => panic!("Unknown fixture codec mode: {mode}"),
    }
}
