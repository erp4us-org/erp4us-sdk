//! Independent reader for the exact Backend #340 test projection.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{env, error::Error, fs::File, io::Read, path::Path};

const MAX_BYTES: usize = 4096;
const EXPECTED: &[u8] = include_bytes!("../../../tests/contracts/fixtures/job-cost-owner.json");

#[derive(Debug, thiserror::Error)]
enum FixtureError {
    #[error("Oversized job cost fixture")]
    Oversized,
    #[error("Invalid job cost fixture JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Unexpected job cost owner evidence")]
    EvidenceMismatch,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    fixture_version: u32,
    backend_revision: String,
    assembly: Assembly,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Assembly {
    cutoff: Cutoff,
    issued_line_status: String,
    issued_line: IssuedLine,
    unresolved: Vec<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Cutoff {
    as_of: String,
    known_at: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct IssuedLine {
    pin: PurchasePin,
    currency: String,
    issued_at: String,
    ordered_pieces: u32,
    gross_cents: u64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PurchasePin {
    tenant_id: String,
    organization_id: String,
    plan_id: String,
    proposal_id: String,
    sales_order_id: String,
    sales_line_id: String,
    batch_id: String,
    purchase_order_id: String,
    purchase_line_id: String,
    terms_revision: u32,
    policy_id: String,
    policy_revision: u32,
    sku: String,
    item_revision: String,
}

fn read_bounded(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut raw = Vec::new();
    File::open(path)?
        .take((MAX_BYTES + 1) as u64)
        .read_to_end(&mut raw)?;
    Ok(raw)
}

fn validate(raw: &[u8], expected: &Value) -> Result<(), FixtureError> {
    if raw.len() > MAX_BYTES {
        return Err(FixtureError::Oversized);
    }

    // The typed pass rejects duplicates and requires integer amounts. The
    // value pass requires the reviewed JSON shape (Serde structs also accept
    // sequences) and every pinned piece of evidence.
    let fixture: Fixture = serde_json::from_slice(raw)?;
    let actual: Value = serde_json::from_slice(raw)?;
    if actual != serde_json::to_value(fixture)? || actual != *expected {
        return Err(FixtureError::EvidenceMismatch);
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut paths = env::args_os().skip(1);
    let replay = paths.next().ok_or("Expected a replay fixture path")?;
    let expected = serde_json::from_slice(EXPECTED)?;
    validate(&read_bounded(Path::new(&replay))?, &expected)?;
    for path in paths {
        if validate(&read_bounded(Path::new(&path))?, &expected).is_ok() {
            return Err(format!("Rust accepted {}", path.to_string_lossy()).into());
        }
    }
    Ok(())
}
