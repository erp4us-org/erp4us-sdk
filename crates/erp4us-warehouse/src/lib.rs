//! Scoped client for the Inventory owner's [warehouse layout and stock HTTP API].
//!
//! [warehouse layout and stock HTTP API]: https://github.com/erp4us-org/erp4us/blob/b648e4ecede8bdf3362ca305d1a6e6dc0e1759da/services/inventory/warehouses-v1.md

mod browse;
mod client;
mod layout;
mod stock;

pub use browse::{Browse, LocationPage, Page};
pub use client::{Client, ClientError, Method, OwnerError, Request, Response, Scope};
pub use layout::{
    CreateLocation, CreateWarehouse, LayoutRevision, Location, LocationDetail, UpdateLocation,
    UpdateWarehouse, Warehouse,
};
pub use stock::{
    Bucket, Direction, Each, Item, Placement, PlacementOutcome, Quantities, Stock, StockSelection,
    Unit,
};

use serde::{Deserialize, Deserializer, de::Error};
use std::fmt;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ValidationError {
    Id,
    Code,
    Name,
    Limit,
    Revision,
    Item,
    Quantity,
}

impl fmt::Display for ValidationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "invalid warehouse input: {self:?}")
    }
}

impl std::error::Error for ValidationError {}

fn check(condition: bool, error: ValidationError) -> Result<(), ValidationError> {
    condition.then_some(()).ok_or(error)
}

fn check_id(id: Uuid) -> Result<(), ValidationError> {
    check(!id.is_nil(), ValidationError::Id)
}

fn parse_id(text: &str) -> Result<Uuid, ValidationError> {
    let id = Uuid::parse_str(text).map_err(|_| ValidationError::Id)?;
    check_id(id)?;
    check(
        id.hyphenated().encode_lower(&mut Uuid::encode_buffer()) == text,
        ValidationError::Id,
    )?;
    Ok(id)
}

fn id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Uuid, D::Error> {
    parse_id(&String::deserialize(deserializer)?).map_err(D::Error::custom)
}

fn nullable_id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Uuid>, D::Error> {
    Option::<String>::deserialize(deserializer)?
        .as_deref()
        .map(parse_id)
        .transpose()
        .map_err(D::Error::custom)
}

fn valid_code(value: &str) -> bool {
    let alphanumeric = |byte: u8| byte.is_ascii_uppercase() || byte.is_ascii_digit();
    let mut bytes = value.bytes();
    value.len() <= 32
        && bytes.next().is_some_and(alphanumeric)
        && bytes.all(|byte| alphanumeric(byte) || matches!(byte, b'-' | b'_'))
}

fn valid_name(value: &str) -> bool {
    !value.is_empty()
        && value.trim() == value
        && value.chars().count() <= 120
        && !value.chars().any(char::is_control)
}
