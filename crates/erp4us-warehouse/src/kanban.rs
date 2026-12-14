use crate::{
    Client, ClientError, Each, Item, LayoutRevision, Method, Page, Request, Response, Scope,
    StockCountSnapshot, Unit, ValidationError, browse::check_limit, check, check_id,
    client::EVIDENCE_BYTES, id, nullable_id, reconciliation::valid_recorded_at,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

mod async_client;

pub use crate::reservation::ReservationOutcome as KanbanOutcome;

const POINTS: &str = "/v1/inventory/kanban/replenishment-points";
const REQUESTS: &str = "/v1/inventory/kanban/requests";
const PAGE_BYTES: usize = 128 * 1024;
const COMMIT_OR_REPLAY: &[u16] = &[200, 201];

fn point_path(point_id: Uuid) -> Result<String, ValidationError> {
    check_id(point_id)?;
    Ok(format!("{POINTS}/{point_id}"))
}

fn request_path(request_id: Uuid) -> Result<String, ValidationError> {
    check_id(request_id)?;
    Ok(format!("{REQUESTS}/{request_id}"))
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct KanbanBin {
    #[serde(deserialize_with = "id")]
    pub warehouse_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub location_id: Uuid,
}

/// Exact configured stock identity and container size. Both positions are
/// direct bins; the destination may belong to another warehouse in scope.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct KanbanTerms {
    pub source: KanbanBin,
    pub destination: KanbanBin,
    pub sku: String,
    pub revision: String,
    pub unit: Unit,
    /// Canonical whole-EA decimal string between 1 and 1,000,000.
    pub container_quantity: Each,
}

impl KanbanTerms {
    fn validate(&self) -> Result<(), ValidationError> {
        for bin in [self.source, self.destination] {
            check_id(bin.warehouse_id)?;
            check_id(bin.location_id)?;
        }
        check(self.source != self.destination, ValidationError::Locations)?;
        Item::validate_identity(&self.sku, Some(&self.revision))?;
        self.container_quantity.validate_posting()
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SetupKanbanPoint {
    /// Zero creates a point; otherwise use the current point revision.
    pub expected_revision: i32,
    /// When disabling a point, send its unchanged terms.
    pub active: bool,
    pub terms: KanbanTerms,
}

impl SetupKanbanPoint {
    fn validate(&self) -> Result<(), ValidationError> {
        check(self.expected_revision >= 0, ValidationError::Revision)?;
        check(
            self.expected_revision != 0 || self.active,
            ValidationError::Revision,
        )?;
        self.terms.validate()
    }

    fn expected_status(&self) -> u16 {
        if self.expected_revision == 0 {
            201
        } else {
            200
        }
    }

    fn matches(&self, point_id: Uuid, point: &KanbanPoint) -> bool {
        point.valid_for(point_id)
            && self.expected_revision.checked_add(1) == Some(point.revision.get())
            && point.active == self.active
            && point.terms == self.terms
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct KanbanPoint {
    #[serde(deserialize_with = "id")]
    pub point_id: Uuid,
    pub revision: LayoutRevision,
    pub active: bool,
    pub terms: KanbanTerms,
    #[serde(deserialize_with = "id")]
    pub configured_by: Uuid,
    pub configured_at: String,
}

impl KanbanPoint {
    fn valid_for(&self, point_id: Uuid) -> bool {
        self.point_id == point_id
            && self.terms.validate().is_ok()
            && valid_recorded_at(&self.configured_at)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SignalKanbanEmpty {
    /// Keep this identifier stable for one occurrence, including after a lost response.
    #[serde(deserialize_with = "id")]
    pub request_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub point_id: Uuid,
    pub expected_point_revision: LayoutRevision,
}

impl SignalKanbanEmpty {
    fn validate(&self) -> Result<(), ValidationError> {
        check_id(self.request_id)?;
        check_id(self.point_id)
    }

    fn matches(&self, status: u16, row: &KanbanRequest) -> bool {
        row.valid_for(self.request_id)
            && row.point_id == self.point_id
            && row.point_revision == self.expected_point_revision
            && (status == 200 || row.status == KanbanStatus::Outstanding)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum KanbanStatus {
    Outstanding,
    Completed,
}

/// Reviewed snapshots for the frozen bins. These are revision tokens, not
/// quantities. Stock revision zero represents an absent destination row or a
/// historical unversioned position.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FulfillKanbanRequest {
    pub source_snapshot: StockCountSnapshot,
    pub destination_snapshot: StockCountSnapshot,
}

impl FulfillKanbanRequest {
    fn matches(&self, request_id: Uuid, row: &KanbanRequest) -> bool {
        row.valid_for(request_id)
            && row.completion.as_ref().is_some_and(|completion| {
                completion.source_snapshot == self.source_snapshot
                    && completion.destination_snapshot == self.destination_snapshot
            })
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct KanbanCompletion {
    #[serde(deserialize_with = "id")]
    pub movement_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub fulfilled_by: Uuid,
    pub fulfilled_at: String,
    pub source_snapshot: StockCountSnapshot,
    pub destination_snapshot: StockCountSnapshot,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct KanbanRequest {
    #[serde(deserialize_with = "id")]
    pub request_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub point_id: Uuid,
    pub point_revision: LayoutRevision,
    pub terms: KanbanTerms,
    pub status: KanbanStatus,
    #[serde(deserialize_with = "id")]
    pub signaled_by: Uuid,
    pub signaled_at: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub completion: Option<KanbanCompletion>,
}

impl KanbanRequest {
    fn valid_for(&self, request_id: Uuid) -> bool {
        self.request_id == request_id && self.valid()
    }

    fn valid(&self) -> bool {
        self.terms.validate().is_ok()
            && valid_recorded_at(&self.signaled_at)
            && match (&self.status, &self.completion) {
                (KanbanStatus::Outstanding, None) => true,
                (KanbanStatus::Completed, Some(completion)) => {
                    valid_recorded_at(&completion.fulfilled_at)
                        && (self.terms.source.warehouse_id != self.terms.destination.warehouse_id
                            || completion.source_snapshot.warehouse_revision
                                == completion.destination_snapshot.warehouse_revision)
                }
                _ => false,
            }
    }
}

/// One page in ascending request UUID order. Pass `Page::next` unchanged to
/// continue with the same scope and filters. Each page observes current state.
#[derive(Clone, Debug, Default, Serialize)]
pub struct KanbanRequestBrowse {
    #[serde(skip_serializing_if = "Option::is_none")]
    point_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<KanbanStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    limit: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    after: Option<Uuid>,
    #[serde(skip)]
    scope: Option<Scope>,
}

impl KanbanRequestBrowse {
    pub fn new(
        point_id: Option<Uuid>,
        status: Option<KanbanStatus>,
        limit: Option<u8>,
    ) -> Result<Self, ValidationError> {
        if let Some(point_id) = point_id {
            check_id(point_id)?;
        }
        check_limit(limit)?;
        Ok(Self {
            point_id,
            status,
            limit,
            ..Self::default()
        })
    }

    fn check_scope<E>(&self, scope: Scope) -> Result<(), ClientError<E>> {
        if self.scope.is_some_and(|original| original != scope) {
            return Err(ClientError::ScopeMismatch);
        }
        Ok(())
    }

    fn page(&self, wire: WirePage, scope: Scope) -> Option<Page<KanbanRequest, Self>> {
        let limit = usize::from(self.limit.unwrap_or(50));
        if wire.rows.len() > limit {
            return None;
        }
        let mut previous = self.after;
        for row in &wire.rows {
            if previous.is_some_and(|id| row.request_id <= id)
                || self.point_id.is_some_and(|id| id != row.point_id)
                || self.status.is_some_and(|status| status != row.status)
                || !row.valid()
            {
                return None;
            }
            previous = Some(row.request_id);
        }
        if wire.next_after.is_some() && (wire.rows.len() != limit || wire.next_after != previous) {
            return None;
        }
        Some(Page {
            rows: wire.rows,
            next: wire.next_after.map(|after| Self {
                after: Some(after),
                scope: Some(scope),
                ..self.clone()
            }),
        })
    }
}

#[derive(Deserialize)]
struct WirePage {
    rows: Vec<KanbanRequest>,
    #[serde(deserialize_with = "nullable_id")]
    next_after: Option<Uuid>,
}

impl<T, E> Client<T>
where
    T: FnMut(Scope, Request) -> Result<Response, E>,
{
    /// Read the current scoped point, including disabled points.
    pub fn kanban_point(&mut self, point_id: Uuid) -> Result<KanbanPoint, ClientError<E>> {
        let (_, point): (_, KanbanPoint) = self.exchange_bounded(
            Method::Get,
            point_path(point_id)?,
            None::<&()>,
            &[200],
            EVIDENCE_BYTES,
        )?;
        self.checked(point.valid_for(point_id), point)
    }

    /// Create or edit one point with optimistic concurrency. If the result is
    /// uncertain, read the point before deciding whether to submit another write.
    pub fn setup_kanban_point(
        &mut self,
        point_id: Uuid,
        command: &SetupKanbanPoint,
    ) -> Result<KanbanPoint, ClientError<E>> {
        let path = point_path(point_id)?;
        command.validate()?;
        let (_, point): (_, KanbanPoint) = self.exchange_bounded(
            Method::Put,
            path,
            Some(command),
            &[command.expected_status()],
            EVIDENCE_BYTES,
        )?;
        self.checked(command.matches(point_id, &point), point)
    }

    /// Record one empty-container occurrence without moving stock. Manual
    /// replay uses the same command, verified actor and scope. A replay may
    /// return a request that has since been completed.
    pub fn signal_kanban_empty(
        &mut self,
        command: &SignalKanbanEmpty,
    ) -> Result<KanbanOutcome<KanbanRequest>, ClientError<E>> {
        command.validate()?;
        let (status, row): (_, KanbanRequest) = self.exchange_bounded(
            Method::Post,
            REQUESTS.into(),
            Some(command),
            COMMIT_OR_REPLAY,
            EVIDENCE_BYTES,
        )?;
        self.checked(
            command.matches(status, &row),
            KanbanOutcome::from_response(status, row),
        )
    }

    pub fn kanban_requests(
        &mut self,
        browse: &KanbanRequestBrowse,
    ) -> Result<Page<KanbanRequest, KanbanRequestBrowse>, ClientError<E>> {
        browse.check_scope(self.scope)?;
        let (_, wire) = self.exchange_bounded(
            Method::Get,
            REQUESTS.into(),
            Some(browse),
            &[200],
            PAGE_BYTES,
        )?;
        browse
            .page(wire, self.scope)
            .ok_or(ClientError::InvalidResponse)
    }

    pub fn kanban_request(&mut self, request_id: Uuid) -> Result<KanbanRequest, ClientError<E>> {
        let (_, row): (_, KanbanRequest) = self.exchange_bounded(
            Method::Get,
            request_path(request_id)?,
            None::<&()>,
            &[200],
            EVIDENCE_BYTES,
        )?;
        self.checked(row.valid_for(request_id), row)
    }

    /// Move one full container between the frozen positions. Only Inventory
    /// selects the item, bins, amount and movement ID. On an uncertain result,
    /// read the request or replay the exact snapshots with the original actor
    /// and scope.
    pub fn fulfill_kanban_request(
        &mut self,
        request_id: Uuid,
        command: &FulfillKanbanRequest,
    ) -> Result<KanbanOutcome<KanbanRequest>, ClientError<E>> {
        let (status, row): (_, KanbanRequest) = self.exchange_bounded(
            Method::Put,
            format!("{}/fulfillment", request_path(request_id)?),
            Some(command),
            COMMIT_OR_REPLAY,
            EVIDENCE_BYTES,
        )?;
        self.checked(
            command.matches(request_id, &row),
            KanbanOutcome::from_response(status, row),
        )
    }
}
