//! Platform observations from Diagnostics, with separately opt-in restart support.

mod catalog;
pub mod configured;
mod health;
mod nats;
mod observation;
mod preview;

pub use catalog::*;
pub use health::*;
pub use nats::*;
pub use observation::ObservationWindow;
pub use preview::*;

#[cfg(feature = "hyper-transport")]
mod client;
#[cfg(feature = "hyper-transport")]
pub use client::{Client, Error, MAX_RESPONSE_BYTES};
#[cfg(feature = "hyper-transport")]
pub use erp4us_owner_http::hyper_transport::{HeaderValue, Peer};

#[cfg(feature = "restart")]
pub mod restart;
