//! Test-only readers for the pinned Registry health response.

use serde::{Deserialize, Serialize};
use std::{env, error::Error, io};

#[derive(Deserialize, Serialize)]
struct LegacyHealth {
    fast: String,
    embedding: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    last_observation: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    configuration_error: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct CapabilityStatus {
    configured: bool,
    usable: bool,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    reason: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct Capabilities {
    chat: CapabilityStatus,
    embedding: CapabilityStatus,
}

#[derive(Deserialize, Serialize)]
struct Health {
    #[serde(flatten)]
    legacy: LegacyHealth,
    capabilities: Capabilities,
}

fn main() -> Result<(), Box<dyn Error>> {
    let bytes = io::read_to_string(io::stdin().lock())?;
    let output = io::stdout().lock();
    let mut args = env::args().skip(1);
    match (args.next().as_deref(), args.next().as_deref()) {
        // The legacy reader must accept the response even with the new member.
        (Some("legacy"), Some("200")) => {
            serde_json::to_writer(output, &serde_json::from_str::<LegacyHealth>(&bytes)?)?;
        }
        (Some("current"), Some("200")) => {
            serde_json::to_writer(output, &serde_json::from_str::<Health>(&bytes)?)?;
        }
        (Some("denied"), Some("403")) if bytes.is_empty() => {}
        _ => {
            return Err(
                io::Error::other("unexpected health response status or denial body").into(),
            );
        }
    }
    Ok(())
}
