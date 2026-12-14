//! Read-only platform observations from the Diagnostics owner.

mod health;
mod preview;

pub use health::*;
pub use preview::*;

#[cfg(feature = "hyper-transport")]
mod client;
#[cfg(feature = "hyper-transport")]
pub use client::{Client, Error, MAX_RESPONSE_BYTES};
#[cfg(feature = "hyper-transport")]
pub use erp4us_owner_http::hyper_transport::{HeaderValue, Peer};
