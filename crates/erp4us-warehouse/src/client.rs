use crate::{
    AdmitOrderLine, Allocation, Browse, CreateLocation, CreateWarehouse, CrossWarehouseTransfer,
    ExtendedMovement, InterWarehouseTransfer, JournalBrowse, LayoutRevision, Location,
    LocationDetail, LocationPage, Movement, MovementOutcome, OrderAdmission, OrderLine,
    OrderSettlement, OrderSettlementRequest, OrderSettlementStatus, Page, Placement,
    PlacementOutcome, PurchaseReceiptConflict, ReconcileStockCount, RecordStockCount, Reservation,
    ReservationOutcome, ReserveStock, ReverseTransfer, SettleReservation, Settlement, Stock,
    StockCount, StockCountBrowse, StockCountConflict, StockCountMovement, StockCountOutcome,
    StockCountPosition, StockCountStatus, StockDirectoryBrowse, StockDirectoryRow, StockSelection,
    StockWithCountSnapshot, Transfer, UpdateLocation, UpdateWarehouse, ValidationError, Warehouse,
    browse::{Continuation, WirePage},
    check, check_id, id,
    layout::check_layout_input,
    valid_code, valid_name,
};
use erp4us_owner_http::{self as http, ExchangeError, ScopedTransport};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::fmt;
use uuid::Uuid;

const WAREHOUSES: &str = "/v1/inventory/warehouses";
pub(crate) const EVIDENCE_BYTES: usize = 8 * 1024;
const COUNT_PAGE_BYTES: usize = 128 * 1024;
const SMALL_RESPONSE_BYTES: usize = 1024;

/// Scope selectors. The Inventory owner verifies identity and grants.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Scope {
    #[serde(deserialize_with = "id")]
    pub tenant_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub organization_id: Uuid,
}

impl Scope {
    pub fn headers(self) -> [(&'static str, String); 2] {
        http::Scope {
            tenant_id: self.tenant_id,
            organization_id: self.organization_id,
        }
        .headers()
    }
}

pub use erp4us_owner_http::Method;
pub type Request = http::Request;

pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum OwnerError {
    InvalidRequest,
    Unauthorized,
    Forbidden,
    NotFound,
    /// The owner does not distinguish reasons such as stale layout or insufficient stock.
    Conflict,
    /// A structured conflict from recording or reconciling a stock count.
    StockCountConflict(StockCountConflict),
    PurchaseReceiptConflict(PurchaseReceiptConflict),
    /// Receipt route returned 404: no visible record or the opt-in route is unavailable.
    PurchaseReceiptNotFoundOrUnavailable,
    /// A legacy reservation owns the line. Returned only on settlement readback.
    LegacyReservation,
    PayloadTooLarge,
    UnsupportedMediaType,
    /// Inventory rejected an incomplete stock-run request body before posting.
    RequestTimeout,
    Unavailable,
    UnexpectedStatus(u16),
}

impl From<u16> for OwnerError {
    fn from(status: u16) -> Self {
        match status {
            400 => Self::InvalidRequest,
            401 => Self::Unauthorized,
            403 => Self::Forbidden,
            404 => Self::NotFound,
            409 => Self::Conflict,
            413 => Self::PayloadTooLarge,
            415 => Self::UnsupportedMediaType,
            503 => Self::Unavailable,
            _ => Self::UnexpectedStatus(status),
        }
    }
}

#[non_exhaustive]
pub enum ClientError<E> {
    Input(ValidationError),
    Owner(OwnerError),
    Transport(E),
    Encode,
    InvalidResponse,
    ResponseMetadata(http::MetadataError),
    /// The owner may already have committed the admission or fulfillment write.
    FulfillmentOutcomeUnknown(Box<ClientError<E>>),
    /// The owner may already have committed the Kanban write. Read back before
    /// deciding whether to submit another command.
    KanbanOutcomeUnknown(Box<ClientError<E>>),
    /// Inventory may have committed the standalone run; recover by run ID.
    StockRunOutcomeUnknown(Box<ClientError<E>>),
    ScopeMismatch,
    WarehouseMismatch,
    /// Discard the partial traversal and start again from the first page.
    LayoutChanged,
    /// This journal page contains a cross-warehouse transfer. Use `Client::extended_journal`.
    UnsupportedJournalMovement,
}

impl<E> From<ValidationError> for ClientError<E> {
    fn from(error: ValidationError) -> Self {
        Self::Input(error)
    }
}

impl<E> fmt::Display for ClientError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Input(error) => error.fmt(formatter),
            Self::Owner(error) => write!(formatter, "warehouse owner: {error:?}"),
            Self::Transport(_) => formatter.write_str("warehouse transport failed"),
            Self::Encode => formatter.write_str("could not encode warehouse request"),
            Self::InvalidResponse => formatter.write_str("invalid warehouse owner response"),
            Self::ResponseMetadata(error) => error.fmt(formatter),
            Self::FulfillmentOutcomeUnknown(error) => {
                write!(
                    formatter,
                    "warehouse fulfillment outcome uncertain: {error}"
                )
            }
            Self::KanbanOutcomeUnknown(error) => {
                write!(formatter, "warehouse Kanban outcome uncertain: {error}")
            }
            Self::StockRunOutcomeUnknown(error) => {
                write!(formatter, "warehouse stock-run outcome uncertain: {error}")
            }
            Self::ScopeMismatch => formatter.write_str("warehouse request has a different scope"),
            Self::WarehouseMismatch => {
                formatter.write_str("warehouse cursor has a different resource")
            }
            Self::LayoutChanged => formatter.write_str("layout changed during location browse"),
            Self::UnsupportedJournalMovement => {
                formatter.write_str("warehouse journal contains a cross-warehouse transfer")
            }
        }
    }
}

impl<E> fmt::Debug for ClientError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, formatter)
    }
}

impl<E> std::error::Error for ClientError<E> {}

/// One adapter bound to one scope. The adapter sends the scope headers exactly once,
/// supplies the bearer identity, URL-encodes query parameters and sends write bodies
/// as JSON. It must use bounded requests, avoid redirects and caching, and never
/// automatically retry writes. The client calls the adapter once per operation.
pub struct Client<T> {
    pub(crate) scope: Scope,
    send: T,
}

type ClientInit<T> = Result<Client<T>, ValidationError>;

impl Client<()> {
    /// Borrow an existing scoped adapter, with Inventory's scope validation.
    pub fn with_transport<T, E>(
        transport: &mut ScopedTransport<T>,
    ) -> ClientInit<impl FnMut(Scope, Request) -> Result<Response, E>>
    where
        T: FnMut(http::Scope, Request) -> Result<http::Response, E>,
    {
        let scope = transport.scope();
        Client::new(
            Scope {
                tenant_id: scope.tenant_id,
                organization_id: scope.organization_id,
            },
            move |_, request| {
                transport.send(request).map(|response| Response {
                    status: response.status,
                    body: response.body,
                })
            },
        )
    }
}

impl<T, E> Client<T>
where
    T: FnMut(Scope, Request) -> Result<Response, E>,
{
    pub fn new(scope: Scope, send: T) -> Result<Self, ValidationError> {
        check_id(scope.tenant_id)?;
        check_id(scope.organization_id)?;
        Ok(Self { scope, send })
    }

    pub fn warehouses(&mut self, browse: &Browse) -> Result<Page<Warehouse>, ClientError<E>> {
        self.check_continuation(browse.continuation.as_ref(), None)?;
        let (_, wire): (_, WirePage<Warehouse>) =
            self.exchange(Method::Get, WAREHOUSES.into(), Some(browse), &[200])?;
        if !wire.rows.iter().all(valid_warehouse) {
            return Err(ClientError::InvalidResponse);
        }
        browse
            .page(
                wire,
                Continuation {
                    scope: self.scope,
                    warehouse_id: None,
                    warehouse_revision: None,
                },
                |row| &row.code,
            )
            .ok_or(ClientError::InvalidResponse)
    }

    pub fn warehouse(&mut self, warehouse_id: Uuid) -> Result<Warehouse, ClientError<E>> {
        let (_, row): (_, Warehouse) = self.exchange(
            Method::Get,
            warehouse_path(warehouse_id)?,
            None::<&()>,
            &[200],
        )?;
        self.checked(row.id == warehouse_id && valid_warehouse(&row), row)
    }

    pub fn create_warehouse(
        &mut self,
        command: &CreateWarehouse,
    ) -> Result<Warehouse, ClientError<E>> {
        check_layout_input(
            Some(&command.code),
            &command.name,
            command.adopt_warehouse_id,
        )?;
        let (_, row): (_, Warehouse) =
            self.exchange(Method::Post, WAREHOUSES.into(), Some(command), &[201])?;
        self.checked(
            row.code == command.code
                && row.name == command.name
                && row.active
                && row.revision.get() == 1
                && row.linked_existing == command.adopt_warehouse_id.is_some()
                && command.adopt_warehouse_id.is_none_or(|id| id == row.id),
            row,
        )
    }

    pub fn update_warehouse(
        &mut self,
        warehouse_id: Uuid,
        command: &UpdateWarehouse,
    ) -> Result<Warehouse, ClientError<E>> {
        check_layout_input(None, &command.name, None)?;
        let (_, row): (_, Warehouse) = self.exchange(
            Method::Put,
            warehouse_path(warehouse_id)?,
            Some(command),
            &[200],
        )?;
        self.checked(
            valid_warehouse(&row)
                && row.id == warehouse_id
                && row.name == command.name
                && row.active == command.active
                && row.revision.follows(command.expected_revision),
            row,
        )
    }

    pub fn locations(
        &mut self,
        warehouse_id: Uuid,
        browse: &Browse,
    ) -> Result<LocationPage, ClientError<E>> {
        #[derive(Deserialize)]
        struct Wire {
            warehouse_revision: LayoutRevision,
            #[serde(flatten)]
            page: WirePage<Location>,
        }
        self.check_continuation(browse.continuation.as_ref(), Some(warehouse_id))?;
        let (_, wire): (_, Wire) = self.exchange(
            Method::Get,
            format!("{}/locations", warehouse_path(warehouse_id)?),
            Some(browse),
            &[200],
        )?;
        if let Some(position) = &browse.continuation
            && position.warehouse_revision != Some(wire.warehouse_revision)
        {
            return Err(ClientError::LayoutChanged);
        }
        if !wire.page.rows.iter().all(valid_location) {
            return Err(ClientError::InvalidResponse);
        }
        let page = browse
            .page(
                wire.page,
                Continuation {
                    scope: self.scope,
                    warehouse_id: Some(warehouse_id),
                    warehouse_revision: Some(wire.warehouse_revision),
                },
                |row| &row.code,
            )
            .ok_or(ClientError::InvalidResponse)?;
        Ok(LocationPage {
            page,
            warehouse_revision: wire.warehouse_revision,
        })
    }

    pub fn location(
        &mut self,
        warehouse_id: Uuid,
        location_id: Uuid,
    ) -> Result<LocationDetail, ClientError<E>> {
        let (_, row): (_, LocationDetail) = self.exchange(
            Method::Get,
            location_path(warehouse_id, location_id)?,
            None::<&()>,
            &[200],
        )?;
        self.checked(row.valid_for(location_id), row)
    }

    pub fn create_location(
        &mut self,
        warehouse_id: Uuid,
        command: &CreateLocation,
    ) -> Result<LocationDetail, ClientError<E>> {
        check_layout_input(Some(&command.code), &command.name, command.parent_id)?;
        let (_, row): (_, LocationDetail) = self.exchange(
            Method::Post,
            format!("{}/locations", warehouse_path(warehouse_id)?),
            Some(command),
            &[201],
        )?;
        self.checked(
            valid_location(&row.location)
                && row.location.code == command.code
                && row.location.name == command.name
                && row.location.parent_id == command.parent_id
                && row.location.active
                && row.warehouse_revision.follows(command.expected_revision),
            row,
        )
    }

    pub fn update_location(
        &mut self,
        warehouse_id: Uuid,
        location_id: Uuid,
        command: &UpdateLocation,
    ) -> Result<LocationDetail, ClientError<E>> {
        check_layout_input(None, &command.name, command.parent_id)?;
        let (_, row): (_, LocationDetail) = self.exchange(
            Method::Put,
            location_path(warehouse_id, location_id)?,
            Some(command),
            &[200],
        )?;
        self.checked(
            valid_location(&row.location)
                && row.location.id == location_id
                && row.location.name == command.name
                && row.location.parent_id == command.parent_id
                && row.location.active == command.active
                && row.warehouse_revision.follows(command.expected_revision),
            row,
        )
    }

    pub fn stock(
        &mut self,
        warehouse_id: Uuid,
        selection: &StockSelection,
    ) -> Result<Stock, ClientError<E>> {
        selection.item.validate()?;
        if let Some(location_id) = selection.location_id {
            check_id(location_id)?;
        }
        let (_, stock): (_, Stock) = self.exchange(
            Method::Get,
            stock_path(warehouse_id)?,
            Some(selection),
            &[200],
        )?;
        self.checked(stock.valid_for(warehouse_id, selection), stock)
    }

    /// Read one direct bin before counting. Uses the existing warehouse stock
    /// read grant. An absent snapshot does not authorize or enable a count.
    pub fn stock_for_count(
        &mut self,
        warehouse_id: Uuid,
        position: &StockCountPosition,
    ) -> Result<StockWithCountSnapshot, ClientError<E>> {
        position.validate()?;
        let (_, evidence): (_, StockWithCountSnapshot) = self.exchange_bounded(
            Method::Get,
            stock_path(warehouse_id)?,
            Some(position),
            &[200],
            EVIDENCE_BYTES,
        )?;
        self.checked(evidence.valid_for(warehouse_id, position), evidence)
    }

    /// Record an observation without changing stock. Retain the original
    /// snapshot, intent and verified actor for manual replay. A replay
    /// returns the original observation with its current posting status.
    pub fn record_stock_count(
        &mut self,
        warehouse_id: Uuid,
        command: &RecordStockCount,
    ) -> Result<StockCountOutcome<StockCount>, ClientError<E>> {
        command.validate()?;
        let (status, row): (_, StockCount) =
            self.write_count(Method::Post, stock_counts_path(warehouse_id)?, command)?;
        self.checked(
            row.valid(warehouse_id)
                && row.matches_record(command)
                && (status == 200 || row.status != StockCountStatus::Reconciled),
            StockCountOutcome::from_response(status, row),
        )
    }

    /// Read one count directory page with the count-read grant.
    pub fn stock_counts(
        &mut self,
        warehouse_id: Uuid,
        browse: &StockCountBrowse,
    ) -> Result<Page<StockCount, StockCountBrowse>, ClientError<E>> {
        self.check_continuation(browse.continuation.as_ref(), Some(warehouse_id))?;
        let (_, wire) = self.exchange_bounded(
            Method::Get,
            stock_counts_path(warehouse_id)?,
            Some(browse),
            &[200],
            COUNT_PAGE_BYTES,
        )?;
        browse
            .page(
                wire,
                Continuation {
                    scope: self.scope,
                    warehouse_id: Some(warehouse_id),
                    warehouse_revision: None,
                },
            )
            .ok_or(ClientError::InvalidResponse)
    }

    /// Read the observation and its current posting status with the count-read grant.
    pub fn stock_count(
        &mut self,
        warehouse_id: Uuid,
        count_id: Uuid,
    ) -> Result<StockCount, ClientError<E>> {
        let (_, row): (_, StockCount) = self.exchange_bounded(
            Method::Get,
            stock_count_path(warehouse_id, count_id)?,
            None::<&()>,
            &[200],
            EVIDENCE_BYTES,
        )?;
        self.checked(row.count_id == count_id && row.valid(warehouse_id), row)
    }

    /// Post one adjustment with the separate count-reconcile grant.
    /// The owner uses the original snapshot, and may require a new count.
    pub fn reconcile_stock_count(
        &mut self,
        warehouse_id: Uuid,
        count_id: Uuid,
        command: &ReconcileStockCount,
    ) -> Result<StockCountOutcome<StockCountMovement>, ClientError<E>> {
        check_id(command.movement_id)?;
        check(valid_name(&command.reason), ValidationError::Reason)?;
        let (status, movement): (_, StockCountMovement) = self.write_count(
            Method::Put,
            format!(
                "{}/reconciliation",
                stock_count_path(warehouse_id, count_id)?
            ),
            command,
        )?;
        self.checked(
            movement.valid_for(warehouse_id, count_id)
                && movement.movement_id == command.movement_id
                && movement.reason == command.reason,
            StockCountOutcome::from_response(status, movement),
        )
    }

    /// Read the immutable adjustment with the count-read grant. An unposted
    /// observation has no adjustment and this route returns `NotFound`.
    pub fn stock_count_reconciliation(
        &mut self,
        warehouse_id: Uuid,
        count_id: Uuid,
    ) -> Result<StockCountMovement, ClientError<E>> {
        let (_, movement): (_, StockCountMovement) = self.exchange_bounded(
            Method::Get,
            format!(
                "{}/reconciliation",
                stock_count_path(warehouse_id, count_id)?
            ),
            None::<&()>,
            &[200],
            EVIDENCE_BYTES,
        )?;
        self.checked(movement.valid_for(warehouse_id, count_id), movement)
    }

    /// One committed stock directory page. Inventory authorizes the scoped read.
    pub fn stock_directory(
        &mut self,
        browse: &StockDirectoryBrowse,
    ) -> Result<Page<StockDirectoryRow, StockDirectoryBrowse>, ClientError<E>> {
        if browse.scope.is_some_and(|scope| scope != self.scope) {
            return Err(ClientError::ScopeMismatch);
        }
        let (_, wire) = self.exchange(
            Method::Get,
            "/v1/inventory/stock".into(),
            Some(browse),
            &[200],
        )?;
        browse
            .page(wire, self.scope)
            .ok_or(ClientError::InvalidResponse)
    }

    /// Read the immutable admission of an explicitly identified Sales order line.
    pub fn order_admission(&mut self, line: OrderLine) -> Result<OrderAdmission, ClientError<E>> {
        let (_, admission): (_, OrderAdmission) =
            self.exchange(Method::Get, line.path()?, None::<&()>, &[200])?;
        self.checked(admission.valid_for(line), admission)
    }

    /// Read the original admission, current layout revision and terminal decision
    /// from one Inventory snapshot. A legacy claim is a distinct owner error.
    pub fn order_settlement(
        &mut self,
        line: OrderLine,
    ) -> Result<OrderSettlementStatus, ClientError<E>> {
        let (_, status): (_, OrderSettlementStatus) = self
            .exchange(
                Method::Get,
                format!("{}/settlement", line.path()?),
                None::<&()>,
                &[200],
            )
            .map_err(|error| match error {
                ClientError::Owner(OwnerError::Conflict) => {
                    ClientError::Owner(OwnerError::LegacyReservation)
                }
                other => other,
            })?;
        self.checked(status.valid_for(line), status)
    }

    /// Send one explicit terminal decision without retrying. On transport
    /// failure, unavailability or invalid success response, read status or
    /// manually replay the unchanged request with the original verified actor.
    /// A write conflict does not identify which intent or owner precondition failed.
    pub fn settle_order_line(
        &mut self,
        request: &OrderSettlementRequest,
    ) -> Result<ReservationOutcome<OrderSettlement>, ClientError<E>> {
        if request.scope != self.scope {
            return Err(ClientError::ScopeMismatch);
        }
        check_id(request.actor)?;
        request.command.validate()?;
        let (status, result): (_, OrderSettlement) = self.exchange(
            Method::Put,
            format!("{}/settlement", request.line.path()?),
            Some(&request.command),
            &[200, 201],
        )?;
        self.checked(
            result.actor == request.actor && result.intent == request.command && result.valid(),
            ReservationOutcome::from_response(status, result),
        )
    }

    /// Send once. Retain the original line, command, scope and verified actor
    /// for manual replay after an uncertain outcome, including a rejected response.
    pub fn admit_order_line(
        &mut self,
        line: OrderLine,
        command: &AdmitOrderLine,
    ) -> Result<ReservationOutcome<OrderAdmission>, ClientError<E>> {
        check_id(command.warehouse_id)?;
        let (status, admission): (_, OrderAdmission) =
            self.exchange(Method::Put, line.path()?, Some(command), &[200, 201])?;
        self.checked(
            admission.valid_for(line)
                && admission.warehouse_id == command.warehouse_id
                && admission.warehouse_revision == command.expected_warehouse_revision
                && admission.order_revision == command.expected_order_revision,
            ReservationOutcome::from_response(status, admission),
        )
    }

    /// Send once. On an uncertain outcome, retain the original command, warehouse,
    /// scope and verified actor for manual replay. Even zero allocation is recorded.
    pub fn reserve(
        &mut self,
        warehouse_id: Uuid,
        command: &ReserveStock,
    ) -> Result<ReservationOutcome<Allocation>, ClientError<E>> {
        check_id(command.reservation_id)?;
        check_id(command.location_id)?;
        command.item.validate()?;
        command.quantity.validate_posting()?;
        let (status, allocation): (_, Allocation) = self.exchange(
            Method::Post,
            reservations_path(warehouse_id)?,
            Some(command),
            &[200, 201],
        )?;
        self.checked(
            allocation.valid(command.reservation_id)
                && allocation.location_id == command.location_id
                && allocation.sku == command.item.sku
                && allocation.revision == command.item.revision
                && allocation.requested == command.quantity
                && allocation.business_reference == command.business_reference,
            ReservationOutcome::from_response(status, allocation),
        )
    }

    /// Read the original allocation and its optional terminal settlement.
    pub fn reservation(
        &mut self,
        warehouse_id: Uuid,
        reservation_id: Uuid,
    ) -> Result<Reservation, ClientError<E>> {
        let (_, row): (_, Reservation) = self.exchange(
            Method::Get,
            reservation_path(warehouse_id, reservation_id)?,
            None::<&()>,
            &[200],
        )?;
        self.checked(
            row.allocation.valid(reservation_id)
                && row.settlement.as_ref().is_none_or(|settlement| {
                    settlement.valid() && settlement.quantity == row.allocation.allocated
                }),
            row,
        )
    }

    /// Send one terminal decision. Inventory derives the bin, item and quantity.
    /// Retain the original action, reason, warehouse, scope and actor for manual replay.
    pub fn settle(
        &mut self,
        warehouse_id: Uuid,
        reservation_id: Uuid,
        command: &SettleReservation,
    ) -> Result<ReservationOutcome<Settlement>, ClientError<E>> {
        let (status, settlement): (_, Settlement) = self.exchange(
            Method::Put,
            format!(
                "{}/settlement",
                reservation_path(warehouse_id, reservation_id)?
            ),
            Some(command),
            &[200, 201],
        )?;
        self.checked(
            settlement.valid()
                && settlement.action == command.action
                && settlement.reason == command.reason,
            ReservationOutcome::from_response(status, settlement),
        )
    }

    /// Send once, including on an uncertain outcome. A caller choosing to replay must
    /// use the original warehouse, intent, scope and verified actor.
    pub fn place(
        &mut self,
        warehouse_id: Uuid,
        command: &Placement,
    ) -> Result<PlacementOutcome, ClientError<E>> {
        check_id(command.movement_id)?;
        check_id(command.location_id)?;
        command.item.validate()?;
        command.quantity.validate_posting()?;
        self.post_movement(
            format!("{}/stock-placements", warehouse_path(warehouse_id)?),
            command.movement_id,
            command,
        )
    }

    /// Read one page of committed movements using the original journal types.
    /// A page containing a cross-warehouse transfer returns
    /// [`ClientError::UnsupportedJournalMovement`] without returning any rows.
    pub fn journal(
        &mut self,
        warehouse_id: Uuid,
        browse: &JournalBrowse,
    ) -> Result<Page<Movement, JournalBrowse>, ClientError<E>> {
        let page = self.extended_journal(warehouse_id, browse)?;
        let rows = page
            .rows
            .into_iter()
            .map(ExtendedMovement::into_legacy)
            .collect::<Option<_>>()
            .ok_or(ClientError::UnsupportedJournalMovement)?;
        Ok(Page {
            rows,
            next: page.next,
        })
    }

    /// Read one page of committed movements, including cross-warehouse issues
    /// and receipts. Refresh from the start for new postings. Inventory verifies
    /// the scope; rows carry no scope echo.
    pub fn extended_journal(
        &mut self,
        warehouse_id: Uuid,
        browse: &JournalBrowse,
    ) -> Result<Page<ExtendedMovement, JournalBrowse>, ClientError<E>> {
        self.check_continuation(browse.continuation.as_ref(), Some(warehouse_id))?;
        let (_, wire) = self.exchange(
            Method::Get,
            format!("{}/stock-movements", warehouse_path(warehouse_id)?),
            Some(browse),
            &[200],
        )?;
        browse
            .page(
                wire,
                Continuation {
                    scope: self.scope,
                    warehouse_id: Some(warehouse_id),
                    warehouse_revision: None,
                },
            )
            .ok_or(ClientError::InvalidResponse)
    }

    /// Send once using the reviewed layout revision. Retain the original
    /// command, warehouse, scope and verified actor for manual replay.
    pub fn transfer(
        &mut self,
        warehouse_id: Uuid,
        command: &Transfer,
    ) -> Result<MovementOutcome, ClientError<E>> {
        command.validate(warehouse_id, warehouse_id)?;
        self.post_movement(
            format!("{}/stock-transfers", warehouse_path(warehouse_id)?),
            command.movement_id,
            command,
        )
    }

    /// Send one transfer between warehouses, using both reviewed layout
    /// revisions. Retain the source warehouse, complete command, scope and
    /// verified actor for manual replay after an uncertain result.
    pub fn transfer_between_warehouses(
        &mut self,
        source_warehouse_id: Uuid,
        command: &CrossWarehouseTransfer,
    ) -> Result<MovementOutcome, ClientError<E>> {
        Self::validate_cross_warehouse_transfer(source_warehouse_id, command)?;
        self.post_movement(
            format!("{}/stock-transfers", warehouse_path(source_warehouse_id)?),
            command.transfer.movement_id,
            command,
        )
    }

    /// Post between warehouses with an explicit whole-EA unit and, optionally,
    /// a posting reason. The owner returns a generic conflict for this operation.
    /// Keep the same payload, scope and verified actor for manual replay.
    pub fn post_inter_warehouse_transfer(
        &mut self,
        source_warehouse_id: Uuid,
        command: &CrossWarehouseTransfer,
        reason: Option<&str>,
    ) -> Result<MovementOutcome, ClientError<E>> {
        #[derive(Serialize)]
        struct Posting<'a> {
            #[serde(flatten)]
            command: &'a CrossWarehouseTransfer,
            unit: crate::Unit,
            #[serde(skip_serializing_if = "Option::is_none")]
            reason: Option<&'a str>,
        }

        Self::validate_cross_warehouse_transfer(source_warehouse_id, command)?;
        check(reason.is_none_or(valid_name), ValidationError::Reason)?;
        let (status, ack) = self.exchange_bounded(
            Method::Post,
            format!("{}/stock-transfers", warehouse_path(source_warehouse_id)?),
            Some(&Posting {
                command,
                unit: crate::Unit::Each,
                reason,
            }),
            &[200, 201],
            SMALL_RESPONSE_BYTES,
        )?;
        self.movement_outcome(status, ack, command.transfer.movement_id)
    }

    /// Read immutable posting evidence from either participant using the
    /// separate journal-read grant. It is not a read of current stock.
    pub fn inter_warehouse_transfer(
        &mut self,
        warehouse_id: Uuid,
        transfer_id: Uuid,
    ) -> Result<InterWarehouseTransfer, ClientError<E>> {
        check_id(transfer_id)?;
        let (_, detail): (_, InterWarehouseTransfer) = self.exchange_bounded(
            Method::Get,
            format!(
                "{}/stock-transfers/{transfer_id}",
                warehouse_path(warehouse_id)?
            ),
            None::<&()>,
            &[200],
            EVIDENCE_BYTES,
        )?;
        self.checked(detail.valid_for(warehouse_id, transfer_id), detail)
    }

    fn validate_cross_warehouse_transfer(
        source_warehouse_id: Uuid,
        command: &CrossWarehouseTransfer,
    ) -> Result<(), ValidationError> {
        command
            .transfer
            .validate(source_warehouse_id, command.destination_warehouse_id)?;
        check_id(command.destination_warehouse_id)?;
        check(
            source_warehouse_id != command.destination_warehouse_id,
            ValidationError::SameWarehouse,
        )
    }

    /// Send one linked compensation using the reviewed layout revision.
    /// Inventory checks the original transfer and the current free stock.
    pub fn reverse_transfer(
        &mut self,
        warehouse_id: Uuid,
        transfer_id: Uuid,
        command: &ReverseTransfer,
    ) -> Result<MovementOutcome, ClientError<E>> {
        check_id(command.movement_id)?;
        check_id(transfer_id)?;
        check(valid_name(&command.reason), ValidationError::Reason)?;
        self.post_movement(
            format!(
                "{}/stock-transfers/{transfer_id}/reversals",
                warehouse_path(warehouse_id)?
            ),
            command.movement_id,
            command,
        )
    }

    fn post_movement(
        &mut self,
        path: String,
        expected_id: Uuid,
        command: &impl Serialize,
    ) -> Result<MovementOutcome, ClientError<E>> {
        let (status, ack): (_, Acknowledgment) =
            self.exchange(Method::Post, path, Some(command), &[200, 201])?;
        self.movement_outcome(status, ack, expected_id)
    }

    fn movement_outcome(
        &self,
        status: u16,
        ack: Acknowledgment,
        expected_id: Uuid,
    ) -> Result<MovementOutcome, ClientError<E>> {
        let movement_id = ack.movement_id;
        let outcome = if status == 201 {
            MovementOutcome::Committed { movement_id }
        } else {
            MovementOutcome::Replayed { movement_id }
        };
        self.checked(movement_id == expected_id, outcome)
    }

    fn exchange<R: DeserializeOwned>(
        &mut self,
        method: Method,
        path: String,
        payload: Option<&impl Serialize>,
        expected: &[u16],
    ) -> Result<(u16, R), ClientError<E>> {
        let response = self.request(method, path, payload, expected)?;
        let value = response
            .decode()
            .map_err(|_| ClientError::InvalidResponse)?;
        Ok((response.status, value))
    }

    pub(crate) fn exchange_bounded<R: DeserializeOwned>(
        &mut self,
        method: Method,
        path: String,
        payload: Option<&impl Serialize>,
        expected: &[u16],
        max_bytes: usize,
    ) -> Result<(u16, R), ClientError<E>> {
        let response = self.request(method, path, payload, expected)?;
        let value = response
            .decode_bounded(max_bytes)
            .map_err(|_| ClientError::InvalidResponse)?;
        Ok((response.status, value))
    }

    fn write_count<R: DeserializeOwned>(
        &mut self,
        method: Method,
        path: String,
        command: &impl Serialize,
    ) -> Result<(u16, R), ClientError<E>> {
        #[derive(Deserialize)]
        struct Problem {
            code: StockCountConflict,
        }

        let response = self.request(method, path, Some(command), &[200, 201, 409])?;
        if response.status == 409 {
            let problem: Problem = response
                .decode_bounded(SMALL_RESPONSE_BYTES)
                .map_err(|_| ClientError::InvalidResponse)?;
            return Err(ClientError::Owner(OwnerError::StockCountConflict(
                problem.code,
            )));
        }
        let result = response
            .decode_bounded(EVIDENCE_BYTES)
            .map_err(|_| ClientError::InvalidResponse)?;
        Ok((response.status, result))
    }

    pub(crate) fn request(
        &mut self,
        method: Method,
        path: String,
        payload: Option<&impl Serialize>,
        expected: &[u16],
    ) -> Result<http::Response, ClientError<E>> {
        let request = Request::encode(method, path, payload).map_err(|_| ClientError::Encode)?;
        http::exchange(
            || {
                (self.send)(self.scope, request).map(|response| http::Response {
                    status: response.status,
                    location: None,
                    body: response.body,
                })
            },
            expected,
        )
        .map_err(|error| match error {
            ExchangeError::Transport(error) => ClientError::Transport(error),
            ExchangeError::Status(status) => ClientError::Owner(status.into()),
        })
    }

    pub(crate) fn checked<R>(&self, valid: bool, value: R) -> Result<R, ClientError<E>> {
        valid.then_some(value).ok_or(ClientError::InvalidResponse)
    }

    fn check_continuation(
        &self,
        continuation: Option<&Continuation>,
        warehouse_id: Option<Uuid>,
    ) -> Result<(), ClientError<E>> {
        if let Some(position) = continuation {
            if position.scope != self.scope {
                return Err(ClientError::ScopeMismatch);
            }
            if position.warehouse_id != warehouse_id {
                return Err(ClientError::WarehouseMismatch);
            }
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct Acknowledgment {
    #[serde(deserialize_with = "id")]
    movement_id: Uuid,
}

fn warehouse_path(warehouse: Uuid) -> Result<String, ValidationError> {
    check_id(warehouse)?;
    Ok(format!("{WAREHOUSES}/{warehouse}"))
}

pub(crate) fn stock_path(warehouse: Uuid) -> Result<String, ValidationError> {
    Ok(format!("{}/stock", warehouse_path(warehouse)?))
}

fn stock_counts_path(warehouse: Uuid) -> Result<String, ValidationError> {
    Ok(format!("{}/stock-counts", warehouse_path(warehouse)?))
}

fn stock_count_path(warehouse: Uuid, count: Uuid) -> Result<String, ValidationError> {
    check_id(count)?;
    Ok(format!("{}/{count}", stock_counts_path(warehouse)?))
}

pub(crate) fn location_path(warehouse: Uuid, location: Uuid) -> Result<String, ValidationError> {
    check_id(location)?;
    Ok(format!(
        "{}/locations/{location}",
        warehouse_path(warehouse)?
    ))
}

fn reservations_path(warehouse: Uuid) -> Result<String, ValidationError> {
    Ok(format!("{}/stock-reservations", warehouse_path(warehouse)?))
}

fn reservation_path(warehouse: Uuid, reservation: Uuid) -> Result<String, ValidationError> {
    check_id(reservation)?;
    Ok(format!("{}/{reservation}", reservations_path(warehouse)?))
}

fn valid_warehouse(row: &Warehouse) -> bool {
    valid_code(&row.code) && valid_name(&row.name)
}

fn valid_location(row: &Location) -> bool {
    valid_code(&row.code) && valid_name(&row.name) && row.parent_id != Some(row.id)
}

impl LocationDetail {
    pub(crate) fn valid_for(&self, location_id: Uuid) -> bool {
        self.location.id == location_id && valid_location(&self.location)
    }
}
