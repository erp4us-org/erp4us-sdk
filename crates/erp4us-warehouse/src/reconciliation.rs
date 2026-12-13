use crate::{Each, Item, LayoutRevision, Unit, ValidationError, check, id, valid_name};
use serde::{Deserialize, Serialize};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

/// Revision of an exact located balance; zero is the historical baseline.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(try_from = "i32", into = "i32")]
pub struct StockRevision(i32);

impl StockRevision {
    pub fn new(value: i32) -> Result<Self, ValidationError> {
        Self::try_from(value)
    }

    pub fn get(self) -> i32 {
        self.0
    }

    pub(crate) fn follows(self, previous: Self) -> bool {
        previous.0.checked_add(1) == Some(self.0)
    }
}

impl TryFrom<i32> for StockRevision {
    type Error = ValidationError;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        check(value >= 0, ValidationError::Revision)?;
        Ok(Self(value))
    }
}

impl From<StockRevision> for i32 {
    fn from(revision: StockRevision) -> Self {
        revision.get()
    }
}

/// A located balance with known physical, held and free quantities.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct LocatedQuantities {
    pub physical: Each,
    pub reserved: Each,
    pub available: Each,
}

impl LocatedQuantities {
    pub(crate) fn valid(self) -> bool {
        count_quantity(self.physical)
            && self.physical.get() == self.reserved.get() + self.available.get()
    }

    pub(crate) fn change(self, after: Self, delta: i64) -> bool {
        self.valid()
            && after.valid()
            && self.reserved == after.reserved
            && self.physical.get().checked_add_signed(delta) == Some(after.physical.get())
    }
}

pub(crate) fn count_quantity(quantity: Each) -> bool {
    i32::try_from(quantity.get()).is_ok()
}

pub(crate) fn valid_recorded_at(value: &str) -> bool {
    OffsetDateTime::parse(value, &Rfc3339).is_ok()
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TransferEndpoint {
    #[serde(deserialize_with = "id")]
    pub warehouse_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub location_id: Uuid,
    pub warehouse_revision: LayoutRevision,
}

/// Exact balance and stock revision of one direct bin.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct LocatedBalance {
    pub stock_revision: StockRevision,
    #[serde(flatten)]
    pub quantities: LocatedQuantities,
}

pub use LocatedBalance as TransferBalance;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TransferPositionChange {
    /// Null only for a destination without a previously observed balance.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub before: Option<TransferBalance>,
    pub after: TransferBalance,
}

impl TransferPositionChange {
    fn valid(self, delta: i64) -> bool {
        if let Some(before) = self.before {
            return self.after.stock_revision.follows(before.stock_revision)
                && before.quantities.change(self.after.quantities, delta);
        }
        let after = self.after.quantities;
        self.after.stock_revision.get() == 1
            && after.valid()
            && after.reserved.get() == 0
            && u64::try_from(delta) == Ok(after.physical.get())
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TransferReconciliation {
    pub source: TransferPositionChange,
    pub destination: TransferPositionChange,
}

/// The immutable posting shared by both warehouse journals.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct InterWarehouseTransfer {
    #[serde(deserialize_with = "id")]
    pub movement_id: Uuid,
    pub source: TransferEndpoint,
    pub destination: TransferEndpoint,
    pub sku: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub revision: Option<String>,
    pub unit: Unit,
    pub quantity: Each,
    pub business_reference: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub reason: Option<String>,
    #[serde(deserialize_with = "id")]
    pub actor: Uuid,
    pub recorded_at: String,
    /// Historical postings can lack before/after evidence.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub reconciliation: Option<TransferReconciliation>,
}

impl InterWarehouseTransfer {
    pub(crate) fn valid_for(&self, warehouse_id: Uuid, transfer_id: Uuid) -> bool {
        let from = self.source.warehouse_id;
        let to = self.destination.warehouse_id;
        self.movement_id == transfer_id
            && from != to
            && (warehouse_id == from || warehouse_id == to)
            && Item::validate_identity(&self.sku, self.revision.as_deref()).is_ok()
            && self.quantity.validate_posting().is_ok()
            && valid_name(&self.business_reference)
            && self.reason.as_deref().is_none_or(valid_name)
            && valid_recorded_at(&self.recorded_at)
            && self.reconciliation.is_none_or(|evidence| {
                i64::try_from(self.quantity.get()).is_ok_and(|delta| {
                    evidence.source.before.is_some()
                        && evidence.source.valid(-delta)
                        && evidence.destination.valid(delta)
                })
            })
    }
}
