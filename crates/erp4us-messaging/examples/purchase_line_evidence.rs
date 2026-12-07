//! Independent, test-only reader for the pinned purchase-line evidence captures.

use serde::Deserialize;
use std::{io, process::ExitCode};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

#[derive(Deserialize, PartialEq)]
struct Line {
    tenant_id: Uuid,
    organization_id: Uuid,
    order_id: Uuid,
    line_id: Uuid,
    plan_id: Uuid,
    purchase_order_id: Uuid,
    purchase_line_id: Uuid,
    sku: String,
    #[serde(deserialize_with = "Option::deserialize")]
    revision: Option<String>,
    unit: Each,
}

#[derive(Deserialize, PartialEq)]
enum Each {
    EA,
}

#[derive(Deserialize, PartialEq)]
struct Issued {
    #[serde(flatten)]
    line: Line,
    batch_id: Uuid,
    issued_at: String,
    ordered_pieces: String,
}

#[derive(Deserialize)]
struct Lifecycle {
    #[serde(flatten)]
    issued: Issued,
    issuance_observed_at: String,
    lifecycle_status: Unavailable,
    balance_status: Unavailable,
    outstanding_pieces: (),
    lifecycle_attestation: Option<Attestation>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Unavailable {
    Unavailable,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Attestation {
    state: SyntheticState,
    source: Source,
    source_id: Uuid,
    revision: u32,
    recorded_at: String,
    valid_until: String,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Source {
    SyntheticProcurementFixture,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum SyntheticState {
    Closed,
    Cancelled,
}

#[derive(Deserialize)]
struct Checkpoint {
    #[serde(flatten)]
    line: Line,
    accepted_pieces: String,
    through_receipt_sequence: u32,
    completeness: String,
    observed_at: String,
}

#[derive(Deserialize)]
struct Input {
    // Fixture metadata from the verified request contexts, not response fields.
    inventory_actor: Uuid,
    procurement_actor: Uuid,
    expected_issuance: Issued,
    issuance: Option<Lifecycle>,
    checkpoint: Option<Checkpoint>,
    minimum_sequence: u32,
}

#[derive(Debug, Deserialize, PartialEq)]
struct Evidence {
    accepted_pieces: Option<String>,
    synthetic_attestation: Option<Attestation>,
    outstanding_pieces: (),
}

#[derive(Deserialize)]
struct Case {
    name: String,
    input: serde_json::Value,
    expected: Option<Evidence>,
}

#[derive(Debug)]
enum Rejection {
    Shape(serde_json::Error),
    Binding,
    Quantity,
    Attestation,
    Time(time::error::Parse),
}

impl std::fmt::Display for Rejection {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Shape(error) => write!(formatter, "{error}"),
            Self::Time(error) => write!(formatter, "{error}"),
            other => write!(formatter, "{other:?}"),
        }
    }
}

fn timestamp(value: &str) -> Result<OffsetDateTime, Rejection> {
    OffsetDateTime::parse(value, &Rfc3339).map_err(Rejection::Time)
}

fn pieces(text: &str) -> Result<u32, Rejection> {
    text.parse::<u32>()
        .ok()
        .filter(|value| *value <= 1_000_000 && value.to_string() == text)
        .ok_or(Rejection::Quantity)
}

fn read(input: serde_json::Value) -> Result<Evidence, Rejection> {
    let input: Input = serde_json::from_value(input).map_err(Rejection::Shape)?;
    let lifecycle = input.issuance.ok_or(Rejection::Binding)?;
    if input.inventory_actor.is_nil()
        || input.inventory_actor != input.procurement_actor
        || lifecycle.issued != input.expected_issuance
    {
        return Err(Rejection::Binding);
    }
    let (Unavailable::Unavailable, Unavailable::Unavailable, ()) = (
        lifecycle.lifecycle_status,
        lifecycle.balance_status,
        lifecycle.outstanding_pieces,
    );
    let mut accepted_pieces = None;
    if let Some(checkpoint) = input.checkpoint {
        if checkpoint.line != lifecycle.issued.line {
            return Err(Rejection::Binding);
        }
        timestamp(&checkpoint.observed_at)?;
        let sequence = checkpoint.through_receipt_sequence;
        if checkpoint.completeness == "complete" && sequence >= input.minimum_sequence {
            let accepted = pieces(&checkpoint.accepted_pieces)?;
            if sequence > 1_000_000
                || (sequence == 0) != (accepted == 0)
                || accepted > pieces(&lifecycle.issued.ordered_pieces)?
            {
                return Err(Rejection::Quantity);
            }
            accepted_pieces = Some(checkpoint.accepted_pieces);
        }
    }

    let mut synthetic_attestation = None;
    if let Some(fact) = lifecycle.lifecycle_attestation {
        if fact.revision != 1 || fact.source_id.is_nil() {
            return Err(Rejection::Attestation);
        }
        let issued = timestamp(&lifecycle.issued.issued_at)?;
        let recorded = timestamp(&fact.recorded_at)?;
        let observed = timestamp(&lifecycle.issuance_observed_at)?;
        let expires = timestamp(&fact.valid_until)?;
        if recorded < issued || expires <= recorded {
            return Err(Rejection::Attestation);
        }
        if recorded <= observed && observed < expires {
            synthetic_attestation = Some(fact);
        }
    }
    Ok(Evidence {
        accepted_pieces,
        synthetic_attestation,
        outstanding_pieces: (),
    })
}

fn main() -> Result<ExitCode, serde_json::Error> {
    let cases: Vec<Case> = serde_json::from_reader(io::stdin().lock())?;
    for case in cases {
        match (read(case.input), case.expected) {
            (Ok(actual), Some(expected)) if actual == expected => {}
            (Err(_), None) => {}
            (Err(error), Some(_)) => {
                eprintln!("{}: {error}", case.name);
                return Ok(ExitCode::FAILURE);
            }
            (Ok(actual), expected) => {
                eprintln!("{}: expected {expected:?}; got {actual:?}", case.name);
                return Ok(ExitCode::FAILURE);
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}
