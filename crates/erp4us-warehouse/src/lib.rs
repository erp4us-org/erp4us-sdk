//! Scoped client for the Inventory owner's [warehouse HTTP API] and opt-in
//! [verified purchase receiving contract].
//!
//! [warehouse HTTP API]: https://github.com/erp4us-org/erp4us/blob/08811e72c56f73c3037f2bd8bd8cb2f7cf596532/services/inventory/warehouses-v1.md
//! [verified purchase receiving contract]: https://github.com/erp4us-org/erp4us/blob/f704c2b1662f0747117ef987bcd5338aa795ab86/contracts/openapi/inventory-v1.yaml

mod admission;
mod browse;
mod client;
mod directory;
mod fulfillment;
mod journal;
mod kanban;
mod layout;
#[cfg(feature = "measured-runs")]
mod measured_run;
mod order_settlement;
mod purchase_receipt;
mod reconciliation;
mod reservation;
mod stock;
mod stock_count;
mod stock_run;

pub use admission::{AdmitOrderLine, BinCommitment, OrderAdmission, OrderLine};
pub use browse::{Browse, LocationPage, Page};
pub use client::{Client, ClientError, Method, OwnerError, Request, Response, Scope};
pub use directory::{
    StockDirectoryBrowse, StockDirectoryQuery, StockDirectoryRow, StockOrder, StockPlacement,
    StockSort,
};
pub use erp4us_owner_http::AsyncScopedTransport;
pub use fulfillment::{
    AsyncClient, DispatchPieces, FulfillmentCommand, FulfillmentEffect, FulfillmentEntry,
    FulfillmentPosition, FulfillmentRequest, FulfillmentRevision, FulfillmentStatus,
};
pub use journal::{
    CrossWarehouseTransfer, DispatchPosting, ExtendedMovement, ExtendedMovementEndpoint,
    ExtendedMovementKind, JournalBrowse, Movement, MovementEndpoint, MovementItem, MovementKind,
    MovementQuantity, MovementReferences, ProductionBinDebit, ReverseTransfer, Transfer,
};
pub use kanban::{
    FulfillKanbanRequest, KanbanBin, KanbanCompletion, KanbanOutcome, KanbanPoint, KanbanRequest,
    KanbanRequestBrowse, KanbanStatus, KanbanTerms, SetupKanbanPoint, SignalKanbanEmpty,
};
pub use layout::{
    CreateLocation, CreateWarehouse, LayoutRevision, Location, LocationDetail, UpdateLocation,
    UpdateWarehouse, Warehouse,
};
#[cfg(feature = "measured-runs")]
pub use measured_run::{ExactPoolBalance, MeasuredRunMovement, MeasuredRunPosting};
pub use order_settlement::{
    BinSettlementEffect, OrderSettlement, OrderSettlementRequest, OrderSettlementStatus,
    SettleOrderLine,
};
pub use purchase_receipt::{
    ConfirmPurchaseReceipt, PreparePurchaseReceipt, PurchaseReceipt, PurchaseReceiptAllocation,
    PurchaseReceiptBinStock, PurchaseReceiptConflict, PurchaseReceiptDestination,
    PurchaseReceiptIntent, PurchaseReceiptLine, PurchaseReceiptOutcome, ReceiptAcceptanceTime,
};
pub use reconciliation::{
    InterWarehouseTransfer, LocatedBalance, LocatedQuantities, StockRevision, TransferBalance,
    TransferEndpoint, TransferPositionChange, TransferReconciliation,
};
pub use reservation::{
    Allocation, BusinessReference, Reservation, ReservationOutcome, ReserveStock,
    SettleReservation, Settlement, SettlementAction, SettlementReason,
};
pub use stock::{
    Bucket, Direction, Each, Item, MovementOutcome, Placement, PlacementOutcome, Quantities, Stock,
    StockSelection, Unit,
};
pub use stock_count::{
    ReconcileStockCount, RecordStockCount, StockCount, StockCountBrowse, StockCountConflict,
    StockCountMovement, StockCountMovementKind, StockCountOutcome, StockCountPosition,
    StockCountSnapshot, StockCountStatus, StockWithCountSnapshot,
};
pub use stock_run::{StockRunMovement, StockRunPosting};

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
    Locations,
    BusinessReference,
    Reason,
    StockDirectoryFilters,
    SameWarehouse,
    ReceiptAcceptanceTime,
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
