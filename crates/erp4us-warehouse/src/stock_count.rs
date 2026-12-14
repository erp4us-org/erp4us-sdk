use crate::{
    Each, Item, LayoutRevision, LocatedQuantities, MovementQuantity, Page, Stock, StockRevision,
    StockSelection, Unit, ValidationError,
    browse::{Continuation, check_limit},
    check, check_id, id, nullable_id,
    reconciliation::{count_quantity, valid_recorded_at},
    valid_name,
};
use serde::{Deserialize, Deserializer, Serialize};
use uuid::Uuid;

pub use crate::reservation::ReservationOutcome as StockCountOutcome;

/// One direct bin and exact catalog identity. An omitted revision selects the unrevisioned item.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StockCountPosition {
    #[serde(deserialize_with = "id")]
    pub location_id: Uuid,
    #[serde(flatten)]
    pub item: Item,
}

impl StockCountPosition {
    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        check_id(self.location_id)?;
        self.item.validate()
    }
}

/// Read from Inventory before physically counting the selected position.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StockCountSnapshot {
    pub warehouse_revision: LayoutRevision,
    pub stock_revision: StockRevision,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StockWithCountSnapshot {
    #[serde(flatten)]
    pub stock: Stock,
    /// Absent when the owner cannot supply countable evidence, including older owners.
    #[serde(
        default,
        deserialize_with = "present_snapshot",
        skip_serializing_if = "Option::is_none"
    )]
    pub count_snapshot: Option<StockCountSnapshot>,
}

impl StockWithCountSnapshot {
    pub(crate) fn valid_for(&self, warehouse_id: Uuid, position: &StockCountPosition) -> bool {
        let selection = StockSelection {
            item: position.item.clone(),
            location_id: Some(position.location_id),
        };
        self.stock.valid_for(warehouse_id, &selection)
            && (self.count_snapshot.is_none()
                || self
                    .stock
                    .total
                    .is_some_and(|total| total.physical.is_some_and(count_quantity)))
    }
}

fn present_snapshot<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<StockCountSnapshot>, D::Error> {
    StockCountSnapshot::deserialize(deserializer).map(Some)
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RecordStockCount {
    #[serde(deserialize_with = "id")]
    pub count_id: Uuid,
    #[serde(flatten)]
    pub position: StockCountPosition,
    pub unit: Unit,
    pub snapshot: StockCountSnapshot,
    /// Canonical whole-EA decimal string between 0 and 2,147,483,647.
    pub observed_physical: Each,
    pub reason: String,
}

impl RecordStockCount {
    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        check_id(self.count_id)?;
        self.position.validate()?;
        check(
            count_quantity(self.observed_physical),
            ValidationError::Quantity,
        )?;
        check(valid_name(&self.reason), ValidationError::Reason)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ReconcileStockCount {
    #[serde(deserialize_with = "id")]
    pub movement_id: Uuid,
    pub reason: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StockCountStatus {
    Matched,
    /// Unposted evidence. The owner checks eligibility again at reconciliation.
    Discrepancy,
    Reconciled,
}

/// Stable problem codes for count writes. Transfer conflicts have no code.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum StockCountConflict {
    StaleSnapshot,
    ReservationConflict,
    ReplayConflict,
    InactivePosition,
    NoDiscrepancy,
}

/// The immutable observation and the current posting status.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StockCount {
    #[serde(deserialize_with = "id")]
    pub count_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub warehouse_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub location_id: Uuid,
    pub sku: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub revision: Option<String>,
    pub unit: Unit,
    pub snapshot: StockCountSnapshot,
    pub expected_physical: Each,
    pub expected_reserved: Each,
    pub observed_physical: Each,
    pub variance: MovementQuantity,
    pub reason: String,
    #[serde(deserialize_with = "id")]
    pub actor: Uuid,
    pub recorded_at: String,
    pub status: StockCountStatus,
    #[serde(deserialize_with = "nullable_id")]
    pub movement_id: Option<Uuid>,
}

impl StockCount {
    pub(crate) fn valid(&self, warehouse_id: Uuid) -> bool {
        let delta = self.variance.get();
        let status_matches = match self.status {
            StockCountStatus::Matched => delta == 0 && self.movement_id.is_none(),
            StockCountStatus::Discrepancy => delta != 0 && self.movement_id.is_none(),
            StockCountStatus::Reconciled => delta != 0 && self.movement_id.is_some(),
        };
        self.warehouse_id == warehouse_id
            && status_matches
            && Item::validate_identity(&self.sku, self.revision.as_deref()).is_ok()
            && count_quantity(self.expected_physical)
            && count_quantity(self.observed_physical)
            && self.expected_reserved.get() <= self.expected_physical.get()
            && self.expected_physical.get().checked_add_signed(delta)
                == Some(self.observed_physical.get())
            && valid_name(&self.reason)
            && valid_recorded_at(&self.recorded_at)
    }

    pub(crate) fn matches_record(&self, command: &RecordStockCount) -> bool {
        self.count_id == command.count_id
            && self.matches_position(&command.position)
            && self.unit == command.unit
            && self.snapshot == command.snapshot
            && self.observed_physical == command.observed_physical
            && self.reason == command.reason
    }

    fn matches_position(&self, position: &StockCountPosition) -> bool {
        self.location_id == position.location_id
            && self.sku == position.item.sku
            && self.revision == position.item.revision
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum StockCountMovementKind {
    #[serde(rename = "stock-count-adjustment")]
    Adjustment,
}

/// Immutable posting, available separately from the ordinary v1 movement journal.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StockCountMovement {
    pub kind: StockCountMovementKind,
    #[serde(deserialize_with = "id")]
    pub movement_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub count_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub warehouse_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub location_id: Uuid,
    pub sku: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub revision: Option<String>,
    pub unit: Unit,
    pub snapshot: StockCountSnapshot,
    pub recorded_at: String,
    #[serde(deserialize_with = "id")]
    pub actor: Uuid,
    pub reason: String,
    pub warehouse_delta: MovementQuantity,
    pub before: LocatedQuantities,
    pub after: LocatedQuantities,
}

impl StockCountMovement {
    pub(crate) fn valid_for(&self, warehouse_id: Uuid, count_id: Uuid) -> bool {
        let delta = self.warehouse_delta.get();
        self.warehouse_id == warehouse_id
            && self.count_id == count_id
            && delta != 0
            && self.before.change(self.after, delta)
            && Item::validate_identity(&self.sku, self.revision.as_deref()).is_ok()
            && valid_name(&self.reason)
            && valid_recorded_at(&self.recorded_at)
    }
}

/// Browse counts by ascending UUID, optionally for one exact bin position.
/// Pass the returned `Page::next` unchanged; pages are independent reads.
#[derive(Clone, Debug, Default, Serialize)]
pub struct StockCountBrowse {
    #[serde(flatten)]
    position: Option<StockCountPosition>,
    #[serde(skip_serializing_if = "Option::is_none")]
    limit: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    after: Option<Uuid>,
    #[serde(skip)]
    pub(crate) continuation: Option<Continuation>,
}

#[derive(Deserialize)]
pub(crate) struct CountWirePage {
    rows: Vec<StockCount>,
    #[serde(deserialize_with = "nullable_id")]
    next_after: Option<Uuid>,
}

impl StockCountBrowse {
    pub fn new(
        position: Option<StockCountPosition>,
        limit: Option<u8>,
    ) -> Result<Self, ValidationError> {
        if let Some(position) = &position {
            position.validate()?;
        }
        check_limit(limit)?;
        Ok(Self {
            position,
            limit,
            ..Self::default()
        })
    }

    pub(crate) fn page(
        &self,
        wire: CountWirePage,
        continuation: Continuation,
    ) -> Option<Page<StockCount, Self>> {
        let warehouse_id = continuation.warehouse_id?;
        let limit = usize::from(self.limit.unwrap_or(50));
        if wire.rows.len() > limit {
            return None;
        }
        let mut previous = self.after;
        for row in &wire.rows {
            if previous.is_some_and(|id| id >= row.count_id)
                || !row.valid(warehouse_id)
                || self
                    .position
                    .as_ref()
                    .is_some_and(|position| !row.matches_position(position))
            {
                return None;
            }
            previous = Some(row.count_id);
        }
        if wire.next_after.is_some() && (wire.rows.len() != limit || wire.next_after != previous) {
            return None;
        }
        Some(Page {
            rows: wire.rows,
            next: wire.next_after.map(|after| Self {
                after: Some(after),
                continuation: Some(continuation),
                ..self.clone()
            }),
        })
    }
}
