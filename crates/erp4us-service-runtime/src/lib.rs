//! Opt-in bootstrap and lifecycle primitives for ERP4US Rust services.

pub mod config;
pub mod lifecycle;

#[cfg(feature = "metadata")]
pub mod metadata;

#[cfg(feature = "mongo")]
pub mod mongo;

#[cfg(feature = "json-tracing")]
pub mod telemetry;

#[cfg(feature = "version")]
pub mod version;
