//! Independent test reader of raw responses captured from the pinned Inventory HTTP proof.

use serde::{Deserialize, de::DeserializeOwned};
use std::{fs, path::Path};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

const FRIDAY: &str = "2026-11-27T15:00:00Z";
const MONDAY: &str = "2026-11-30T09:00:00Z";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Timing {
    checkpoint: Checkpoint,
    source: String,
    corrections: String,
    record_completeness: String,
    effective_time_completeness: String,
    receipts: Vec<Lot>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Checkpoint {
    tenant_id: Uuid,
    organization_id: Uuid,
    order_id: Uuid,
    line_id: Uuid,
    plan_id: Uuid,
    purchase_order_id: Uuid,
    purchase_line_id: Uuid,
    sku: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    revision: Option<String>,
    unit: String,
    accepted_pieces: String,
    through_receipt_sequence: usize,
    observed_at: String,
    completeness: String,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Lot {
    receipt_id: Uuid,
    sequence: usize,
    pieces: String,
    posted_at: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    effective_accepted_at: Option<String>,
    effective_time_source: String,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Posting {
    receipt_id: Uuid,
    pieces: String,
    posted_at: String,
    allocation_after: serde_json::Value,
}

#[derive(Deserialize)]
struct ConfirmedIntent {
    state: String,
    receipt: Posting,
}

fn response(dir: &Path, name: &str, status: &str) -> Vec<u8> {
    assert_eq!(
        fs::read_to_string(dir.join(format!("{name}.status"))).unwrap(),
        status,
        "{name}"
    );
    fs::read(dir.join(format!("{name}.body"))).unwrap()
}

fn read<T: DeserializeOwned>(dir: &Path, name: &str, status: &str) -> T {
    serde_json::from_slice(&response(dir, name, status))
        .unwrap_or_else(|error| panic!("{name}: {error}"))
}

fn instant(value: &str) -> OffsetDateTime {
    OffsetDateTime::parse(value, &Rfc3339).unwrap()
}

fn snapshot(
    dir: &Path,
    name: &str,
    accepted: &str,
    sequence: usize,
    effective: &str,
    expected: &[(&str, Option<&str>)],
) -> Vec<Lot> {
    let timing: Timing = read(dir, name, "200");
    let head = timing.checkpoint;
    assert_eq!(
        [
            head.tenant_id,
            head.organization_id,
            head.order_id,
            head.line_id,
            head.plan_id,
            head.purchase_order_id,
            head.purchase_line_id,
        ],
        [1, 2, 4, 5, 6, 9, 10].map(Uuid::from_u128),
        "{name}"
    );
    assert_eq!(head.sku, "NM-ENDPLATE");
    assert_eq!(head.revision, None);
    assert_eq!(head.unit, "EA");
    assert_eq!(head.completeness, "complete");
    assert_eq!(head.accepted_pieces, accepted, "{name}");
    assert_eq!(head.through_receipt_sequence, sequence, "{name}");
    assert_eq!(timing.source, "inventory_confirmed_purchase_receipts");
    assert_eq!(timing.corrections, "unsupported");
    let record = if sequence > 50 {
        "limit_exceeded"
    } else {
        "complete"
    };
    assert_eq!(timing.record_completeness, record, "{name}");
    assert_eq!(timing.effective_time_completeness, effective, "{name}");
    assert_eq!(timing.receipts.len(), expected.len(), "{name}");
    let mut ids = std::collections::HashSet::new();
    for (index, (lot, &(pieces, acceptance))) in timing.receipts.iter().zip(expected).enumerate() {
        assert_eq!(lot.sequence, index + 1, "{name}");
        assert!(
            !lot.receipt_id.is_nil() && ids.insert(lot.receipt_id),
            "{name}"
        );
        assert_eq!(lot.pieces, pieces, "{name}");
        assert_eq!(lot.effective_accepted_at.as_deref(), acceptance, "{name}");
        let posted = instant(&lot.posted_at);
        assert!(posted <= instant(&head.observed_at), "{name}");
        match lot.effective_accepted_at.as_deref() {
            Some(attested) => {
                assert_eq!(lot.effective_time_source, "receiver_attested", "{name}");
                assert!(instant(attested) < posted, "{name}");
            }
            None => assert_eq!(lot.effective_time_source, "unknown", "{name}"),
        }
    }
    timing.receipts
}

fn main() {
    let directory = std::env::args_os().nth(1).expect("capture directory");
    let dir = Path::new(&directory);
    snapshot(dir, "empty", "0", 0, "no_receipts", &[]);
    snapshot(dir, "uncommitted", "0", 0, "no_receipts", &[]);
    let friday = snapshot(dir, "friday", "6", 1, "complete", &[("6", Some(FRIDAY))]);
    let both = snapshot(
        dir,
        "friday_monday",
        "10",
        2,
        "complete",
        &[("6", Some(FRIDAY)), ("4", Some(MONDAY))],
    );
    assert_eq!(friday, both[..1]);
    let legacy = snapshot(dir, "legacy", "8", 1, "incomplete", &[("8", None)]);
    let omitted = snapshot(
        dir,
        "omitted",
        "12",
        2,
        "incomplete",
        &[("8", None), ("4", None)],
    );
    assert_eq!(legacy, omitted[..1]);
    snapshot(dir, "at_limit", "50", 50, "incomplete", &[("1", None); 50]);
    snapshot(dir, "over_limit", "51", 51, "unavailable", &[]);

    let original: ConfirmedIntent = read(dir, "original", "200");
    assert_eq!(original.state, "confirmed");
    for (name, status, lot) in [
        ("normalized_retry", "200", &both[0]),
        ("monday_post", "201", &both[1]),
        ("omitted_post", "201", &omitted[1]),
    ] {
        let posted: Posting = read(dir, name, status);
        assert_eq!(posted.receipt_id, lot.receipt_id, "{name}");
        assert_eq!(posted.pieces, lot.pieces, "{name}");
        assert_eq!(posted.posted_at, lot.posted_at, "{name}");
        if name == "normalized_retry" {
            assert_eq!(posted, original.receipt);
        }
    }
    for (name, status) in [
        ("wrong_tenant", "403"),
        ("wrong_organization", "403"),
        ("wrong_line", "404"),
        ("cutoff", "400"),
        ("incomplete_restore", "503"),
    ] {
        assert!(response(dir, name, status).is_empty(), "{name}");
    }
}
