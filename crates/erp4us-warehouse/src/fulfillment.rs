use crate::{
    AdmitOrderLine, AsyncScopedTransport, BinCommitment, ClientError, Each, LayoutRevision,
    MovementQuantity, OrderAdmission, OrderLine, OwnerError, ReservationOutcome, ValidationError,
    check, check_id, id,
};
use erp4us_owner_http::{
    ExchangeError, Method, NoStoreJsonError, Request, ResponseWithMetadata, Scope, check_exchange,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{collections::HashSet, future::Future};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

// At most 256 commitments and 256 effects in one journal entry.
const MAX_REPLY_BYTES: usize = 96 * 1024;
const MAX_PIECES: u64 = 1000;
const MAX_BINS: usize = 256;

/// A line position's revision, independent of the warehouse layout revision.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct FulfillmentRevision(LayoutRevision);

impl FulfillmentRevision {
    pub fn new(value: i32) -> Result<Self, ValidationError> {
        LayoutRevision::new(value).map(Self)
    }

    pub fn get(self) -> i32 {
        self.0.get()
    }
}

/// Positive whole EA in the range accepted by the partial dispatch operation.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(try_from = "Each", into = "Each")]
pub struct DispatchPieces(Each);

impl DispatchPieces {
    pub fn new(value: u64) -> Result<Self, ValidationError> {
        Each::new(value)?.try_into()
    }

    pub fn get(self) -> u64 {
        self.0.get()
    }
}

impl TryFrom<Each> for DispatchPieces {
    type Error = ValidationError;

    fn try_from(value: Each) -> Result<Self, Self::Error> {
        check(
            (1..=MAX_PIECES).contains(&value.get()),
            ValidationError::Quantity,
        )?;
        Ok(Self(value))
    }
}

impl From<DispatchPieces> for Each {
    fn from(value: DispatchPieces) -> Self {
        value.0
    }
}

/// The exact reviewed action and both revisions. Allocation has no quantity
/// argument: Inventory decides how much eligible free stock can be held.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum FulfillmentCommand {
    Allocate {
        expected_revision: FulfillmentRevision,
        expected_warehouse_revision: LayoutRevision,
    },
    Dispatch {
        expected_revision: FulfillmentRevision,
        expected_warehouse_revision: LayoutRevision,
        pieces: DispatchPieces,
    },
}

impl FulfillmentCommand {
    fn revision(self) -> FulfillmentRevision {
        match self {
            Self::Allocate {
                expected_revision, ..
            }
            | Self::Dispatch {
                expected_revision, ..
            } => expected_revision,
        }
    }
}

/// Persist for deliberate replay with the same verified actor and scope.
/// Only `command` is sent in the body. `actor` is checked against the saved
/// result; the owner authenticates the bearer independently.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FulfillmentRequest {
    pub scope: Scope,
    pub line: OrderLine,
    #[serde(deserialize_with = "id")]
    pub command_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub actor: Uuid,
    pub command: FulfillmentCommand,
}

/// A whole-EA line position at one Inventory revision.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FulfillmentPosition {
    pub revision: FulfillmentRevision,
    pub shipped: Each,
    pub held: Each,
    pub backordered: Each,
    pub commitments: Vec<BinCommitment>,
}

impl FulfillmentPosition {
    fn ordered(&self) -> u64 {
        self.shipped.get() + self.held.get() + self.backordered.get()
    }

    fn valid(&self) -> bool {
        if !(1..=MAX_PIECES).contains(&self.ordered()) || self.commitments.len() > MAX_BINS {
            return false;
        }
        let mut bins = HashSet::new();
        self.commitments
            .iter()
            .all(|bin| bin.quantity.get() > 0 && bins.insert(bin.location_id))
            && self
                .commitments
                .iter()
                .map(|bin| bin.quantity.get())
                .sum::<u64>()
                == self.held.get()
    }
}

/// The current scoped Inventory snapshot, with historical admission attached.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FulfillmentStatus {
    pub admission: OrderAdmission,
    pub current_warehouse_revision: LayoutRevision,
    pub position: FulfillmentPosition,
}

impl FulfillmentStatus {
    fn valid_for(&self, line: OrderLine) -> bool {
        self.admission.valid_for(line)
            && self.current_warehouse_revision.get() >= self.admission.warehouse_revision.get()
            && self.position.valid()
            && self.position.ordered() == self.admission.requested.get()
            && (self.position.revision.get() != 1
                || (self.position.shipped.get() == 0
                    && self.position.commitments == self.admission.commitments))
    }
}

/// Immutable per-bin deltas for one allocation or dispatch.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FulfillmentEffect {
    #[serde(deserialize_with = "id")]
    pub location_id: Uuid,
    pub physical_delta: MovementQuantity,
    pub held_delta: MovementQuantity,
    pub free_delta: MovementQuantity,
}

/// The journal outcome at commit. Its position can be older than a status read.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FulfillmentEntry {
    #[serde(deserialize_with = "id")]
    pub command_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub actor: Uuid,
    pub recorded_at: String,
    pub intent: FulfillmentCommand,
    pub position: FulfillmentPosition,
    pub effects: Vec<FulfillmentEffect>,
}

impl FulfillmentEntry {
    fn valid_for(&self, command_id: Uuid) -> bool {
        if self.command_id != command_id
            || !self.position.revision.0.follows(self.intent.revision().0)
            || OffsetDateTime::parse(&self.recorded_at, &Rfc3339).is_err()
            || !self.position.valid()
            || !(1..=MAX_BINS).contains(&self.effects.len())
        {
            return false;
        }

        let mut bins = HashSet::new();
        if !self.effects.iter().all(|effect| {
            let physical = effect.physical_delta.get();
            let held = effect.held_delta.get();
            let free = effect.free_delta.get();
            bins.insert(effect.location_id)
                && match self.intent {
                    FulfillmentCommand::Allocate { .. } => {
                        physical == 0 && held > 0 && free == -held
                    }
                    FulfillmentCommand::Dispatch { .. } => {
                        physical == held && held < 0 && free == 0
                    }
                }
        }) {
            return false;
        }
        let held_delta = self
            .effects
            .iter()
            .map(|effect| effect.held_delta.get())
            .sum::<i64>();
        match self.intent {
            FulfillmentCommand::Allocate { .. } => {
                held_delta.unsigned_abs() <= self.position.held.get()
            }
            FulfillmentCommand::Dispatch { pieces, .. } => {
                held_delta.unsigned_abs() == pieces.get()
                    && pieces.get() <= self.position.shipped.get()
            }
        }
    }
}

/// Awaitable partial fulfillment and managed Kanban operations on the trusted
/// Inventory owner. The caller supplies the bounded scoped transport.
pub struct AsyncClient<T> {
    pub(crate) transport: AsyncScopedTransport<T>,
}

impl<T, F, E> AsyncClient<T>
where
    T: Fn(Scope, Request, usize) -> F,
    F: Future<Output = Result<ResponseWithMetadata, E>>,
{
    pub fn with_transport(transport: AsyncScopedTransport<T>) -> Result<Self, ValidationError> {
        check_id(transport.scope().tenant_id)?;
        check_id(transport.scope().organization_id)?;
        Ok(Self { transport })
    }

    /// Performs one partial admission attempt. An exact authorized replay
    /// returns the original admission, even after the position has advanced.
    pub async fn admit_partial_order_line(
        &self,
        line: OrderLine,
        command: &AdmitOrderLine,
    ) -> Result<ReservationOutcome<OrderAdmission>, ClientError<E>> {
        check_id(command.warehouse_id)?;
        let path = fulfillment_path(line)?;
        self.response(Method::Put, path, Some(command), &[200, 201])
            .await
            .and_then(|(status, admission): (_, OrderAdmission)| {
                if !admission.valid_for(line)
                    || admission.warehouse_id != command.warehouse_id
                    || admission.warehouse_revision != command.expected_warehouse_revision
                    || admission.order_revision != command.expected_order_revision
                {
                    return Err(ClientError::InvalidResponse);
                }
                Ok(ReservationOutcome::from_response(status, admission))
            })
            .map_err(uncertain)
    }

    /// Reads the current line, including after an uncertain admission.
    pub async fn fulfillment_status(
        &self,
        line: OrderLine,
    ) -> Result<FulfillmentStatus, ClientError<E>> {
        let (_, status): (_, FulfillmentStatus) = self
            .response(Method::Get, fulfillment_path(line)?, None::<&()>, &[200])
            .await?;
        status
            .valid_for(line)
            .then_some(status)
            .ok_or(ClientError::InvalidResponse)
    }

    /// Sends one attempt. On uncertainty, read the journal by the original
    /// command ID; any replay is an explicit choice with the exact request.
    pub async fn apply_fulfillment(
        &self,
        request: &FulfillmentRequest,
    ) -> Result<ReservationOutcome<FulfillmentEntry>, ClientError<E>> {
        if request.scope != self.transport.scope() {
            return Err(ClientError::ScopeMismatch);
        }
        check_id(request.actor)?;
        let path = entry_path(request.line, request.command_id)?;
        self.response(Method::Put, path, Some(&request.command), &[200, 201])
            .await
            .and_then(|(status, entry): (_, FulfillmentEntry)| {
                if !entry.valid_for(request.command_id)
                    || entry.actor != request.actor
                    || entry.intent != request.command
                {
                    return Err(ClientError::InvalidResponse);
                }
                Ok(ReservationOutcome::from_response(status, entry))
            })
            .map_err(uncertain)
    }

    /// Recovers immutable evidence, including after the replay window. The
    /// owner binds the entry to the scoped line in the URL; only the command
    /// ID is echoed in the response.
    pub async fn fulfillment_entry(
        &self,
        line: OrderLine,
        command_id: Uuid,
    ) -> Result<FulfillmentEntry, ClientError<E>> {
        let (_, entry): (_, FulfillmentEntry) = self
            .response(
                Method::Get,
                entry_path(line, command_id)?,
                None::<&()>,
                &[200],
            )
            .await?;
        entry
            .valid_for(command_id)
            .then_some(entry)
            .ok_or(ClientError::InvalidResponse)
    }

    async fn response<R: DeserializeOwned>(
        &self,
        method: Method,
        path: String,
        payload: Option<&impl Serialize>,
        expected: &[u16],
    ) -> Result<(u16, R), ClientError<E>> {
        self.response_bounded(method, path, payload, expected, MAX_REPLY_BYTES)
            .await
    }

    pub(crate) async fn response_bounded<R: DeserializeOwned>(
        &self,
        method: Method,
        path: String,
        payload: Option<&impl Serialize>,
        expected: &[u16],
        max_bytes: usize,
    ) -> Result<(u16, R), ClientError<E>> {
        let request = Request::encode(method, path, payload).map_err(|_| ClientError::Encode)?;
        let reply = check_exchange(
            self.transport.send(request, max_bytes).await,
            |reply| reply.response.status,
            expected,
        )
        .map_err(|error| match error {
            ExchangeError::Transport(error) => ClientError::Transport(error),
            ExchangeError::Status(status) => ClientError::Owner(status.into()),
        })?;
        let body = reply
            .decode_no_store_json(max_bytes)
            .map_err(|error| match error {
                NoStoreJsonError::Metadata(error) => ClientError::ResponseMetadata(error),
                NoStoreJsonError::Body(_) => ClientError::InvalidResponse,
            })?;
        Ok((reply.response.status, body))
    }
}

fn fulfillment_path(line: OrderLine) -> Result<String, ValidationError> {
    Ok(format!("{}/fulfillment", line.path()?))
}

fn entry_path(line: OrderLine, command_id: Uuid) -> Result<String, ValidationError> {
    check_id(command_id)?;
    Ok(format!("{}/{command_id}", fulfillment_path(line)?))
}

fn uncertain<E>(error: ClientError<E>) -> ClientError<E> {
    match error {
        ClientError::Transport(_)
        | ClientError::Owner(OwnerError::Unavailable | OwnerError::UnexpectedStatus(_))
        | ClientError::ResponseMetadata(_)
        | ClientError::InvalidResponse => ClientError::FulfillmentOutcomeUnknown(Box::new(error)),
        _ => error,
    }
}
