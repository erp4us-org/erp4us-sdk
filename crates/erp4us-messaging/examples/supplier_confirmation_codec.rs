//! Fixture-only codec for Procurement's v1 HTTP command. No SDK domain API.

use serde::{Deserialize, Serialize};
use std::{env, error::Error, io};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Command {
    command_id: String,
    expected_revision: i32,
    supplier_id: String,
    supplier_code: String,
    confirmed_pieces: String,
    confirmed_delivery_date: String,
    source_excerpt: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Recorded {
    command_id: String,
    revision: i32,
    previous_confirmed_delivery_date: Option<String>,
    confirmed_delivery_date: String,
    recorded_at: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct State {
    revision: i32,
    requested_delivery_date: (),
    confirmed_delivery_date: Option<String>,
}

fn round_trip<T: serde::de::DeserializeOwned + Serialize>() -> serde_json::Result<()> {
    let value: T = serde_json::from_reader(io::stdin().lock())?;
    serde_json::to_writer(io::stdout().lock(), &value)
}

fn main() -> Result<(), Box<dyn Error>> {
    match env::args().nth(1).as_deref() {
        Some("request") => round_trip::<Command>()?,
        Some("response") => round_trip::<Recorded>()?,
        Some("state") => round_trip::<State>()?,
        _ => return Err(io::Error::other("expected request, response or state").into()),
    }
    Ok(())
}
