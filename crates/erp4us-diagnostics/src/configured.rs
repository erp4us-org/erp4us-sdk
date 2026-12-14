//! Configured runtime inventory and structured events from Diagnostics OpenAPI 2.0.0.
//!
//! Join by catalog ID. Readiness, database ownership, runtime measurements and
//! recorded Platform releases are independent observations.

mod events;
mod runtime;

pub use events::*;
pub use runtime::*;

use serde::Deserialize;

/// Deployment catalog ID, also used by the v1 service and database catalogs.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(try_from = "String")]
pub struct CatalogId(String);

impl CatalogId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for CatalogId {
    type Error = &'static str;

    fn try_from(id: String) -> Result<Self, Self::Error> {
        if crate::catalog::service_id(&id) {
            Ok(Self(id))
        } else {
            Err("invalid Diagnostics catalog ID")
        }
    }
}

fn valid_replica(replica: u32) -> bool {
    (1..=999_999).contains(&replica)
}
