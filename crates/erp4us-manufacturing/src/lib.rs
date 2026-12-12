//! Scoped Rust client for the Manufacturing HTTP v1.1 BOM structure operations.

mod authoring;
mod client;
mod error;
mod read;
mod values;

pub use authoring::*;
pub use client::{Client, MAX_RESPONSE_BYTES, Method, Request};
pub use erp4us_owner_http::{Response, Scope, ScopedTransport};
pub use error::{Error, InputError, Issue, Problem, ProblemCode, Severity};
pub use read::*;
pub use values::{Unit, WholeEa};
