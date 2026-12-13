//! Master Data's bearer-bound Workspace session (HTTP v1).

use serde::{Deserialize, Deserializer, de};
use uuid::Uuid;

pub use erp4us_owner_http::Scope;

#[cfg(feature = "hyper-transport")]
mod client;
#[cfg(feature = "hyper-transport")]
pub use client::{Client, Error, MAX_RESPONSE_BYTES};
#[cfg(feature = "hyper-transport")]
pub use erp4us_owner_http::hyper_transport::{Error as TransportError, HeaderValue, Peer};

/// A point-in-time owner response for the caller. The owning service still
/// verifies the bearer and permissions on every protected operation.
#[derive(Deserialize)]
pub struct VerifiedSession {
    #[serde(flatten)]
    pub actor: Actor,
    pub grants: Vec<Grant>,
    #[serde(default)]
    pub platform_permissions: Vec<String>,
}

#[derive(Deserialize)]
pub struct Actor {
    pub actor_id: Uuid,
    #[serde(default, deserialize_with = "display_label")]
    pub display_name: Option<String>,
}

/// One grant in the order returned by the owner. Repeated grants are preserved.
#[derive(Deserialize)]
pub struct Grant {
    #[serde(flatten)]
    pub scope: Scope,
    pub permissions: Vec<String>,
    #[serde(flatten)]
    pub labels: ScopeLabels,
}

/// Plain-text labels attached to this exact tenant and organization pair.
/// Missing labels have no fallback value. Neither field conveys authority.
#[derive(Deserialize)]
pub struct ScopeLabels {
    #[serde(default, deserialize_with = "display_label")]
    pub tenant_name: Option<String>,
    #[serde(default, deserialize_with = "display_label")]
    pub organization_name: Option<String>,
}

fn display_label<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    let value = String::deserialize(deserializer)?;
    if value.trim().is_empty()
        || value.chars().count() > 120
        || value.chars().any(|ch| {
            ch.is_control() || matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
    {
        return Err(de::Error::custom("invalid session display label"));
    }
    Ok(Some(value))
}
