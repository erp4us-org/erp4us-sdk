//! Strict reader for the SDK's synthetic Backend #342 projection.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{env, error::Error, fs::File, io::Read, path::Path};

const MAX_BYTES: usize = 64 * 1024;
const EXPECTED: &[u8] =
    include_bytes!("../../../tests/contracts/fixtures/delivery-assessment.json");

// The typed pass rejects duplicate members at every object, including cases.
// The value comparison then requires the exact reviewed evidence and shape.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    fixture_version: u32,
    backend_revision: String,
    cases: Cases,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Cases {
    full: Assessment,
    exclusive_boundary: Assessment,
    partial_not_due: Assessment,
    partial_at_deadline: Assessment,
    past_cutoff: Assessment,
    legacy_lot: Assessment,
    empty: Assessment,
    denied: Assessment,
    joined_null: Assessment,
    unsupported_closure: Assessment,
    skipped_midnight: Assessment,
    unrecorded_promise: Assessment,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Assessment {
    definition: String,
    operation: String,
    scope: Scope,
    line: IssuedLine,
    commitments: Option<Commitments>,
    cutoff: Option<String>,
    zone: String,
    deadline: Option<String>,
    observed_at: Option<String>,
    observation_date: Option<String>,
    promise_window: String,
    posting_fulfillment: String,
    posted: Option<Ratio>,
    on_time: Option<Ratio>,
    late: Option<u32>,
    timing: String,
    receipt: Option<ReceiptEvidence>,
    closure: String,
    overdue_open: String,
    historical_otif: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Scope {
    tenant_id: String,
    organization_id: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct IssuedLine {
    plan_id: String,
    purchase_order_id: String,
    purchase_line_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    batch_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ordered_ea: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sku: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    revision: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Commitments {
    basis: String,
    original: Option<Commitment>,
    latest: Option<Commitment>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Commitment {
    confirmed_delivery_date: String,
    revision: u32,
    command_id: String,
    recorded_at: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Ratio {
    numerator_ea: u32,
    denominator_ea: u32,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ReceiptEvidence {
    scope: Scope,
    line: LineKey,
    source: String,
    observed_at: String,
    through_sequence: u32,
    lots: Vec<Lot>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct LineKey {
    plan_id: String,
    purchase_order_id: String,
    purchase_line_id: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Lot {
    receipt_id: String,
    sequence: u32,
    pieces: String,
    posted_at: String,
    effective_accepted_at: Option<String>,
    effective_time_source: String,
}

fn validate(raw: &[u8], expected: &Value) -> Result<(), Box<dyn Error>> {
    if raw.len() > MAX_BYTES {
        return Err("Oversized assessment fixture".into());
    }
    let fixture: Fixture = serde_json::from_slice(raw)?;
    let actual: Value = serde_json::from_slice(raw)?;
    if actual != serde_json::to_value(fixture)? {
        return Err("Unexpected assessment fixture shape".into());
    }
    if actual != *expected {
        return Err("Unexpected assessment fixture evidence".into());
    }
    Ok(())
}

fn read_bounded(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut raw = Vec::new();
    File::open(path)?
        .take((MAX_BYTES + 1) as u64)
        .read_to_end(&mut raw)?;
    Ok(raw)
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut paths = env::args_os().skip(1);
    let valid = paths.next().ok_or("Expected a valid fixture path")?;
    let expected = serde_json::from_slice(EXPECTED)?;
    validate(&read_bounded(Path::new(&valid))?, &expected)?;
    for path in paths {
        if validate(&read_bounded(Path::new(&path))?, &expected).is_ok() {
            return Err(format!("Rust accepted {}", path.to_string_lossy()).into());
        }
    }
    Ok(())
}
