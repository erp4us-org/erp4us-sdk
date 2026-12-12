use crate::{
    Each, Item, LayoutRevision, MovementQuantity, Unit, ValidationError, check, id, valid_name,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Audit text, not an authorization grant or a validated order link.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(try_from = "String")]
pub struct BusinessReference(String);

impl BusinessReference {
    pub fn new(value: impl Into<String>) -> Result<Self, ValidationError> {
        Self::try_from(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for BusinessReference {
    type Error = ValidationError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        check(valid_name(&value), ValidationError::BusinessReference)?;
        Ok(Self(value))
    }
}

/// Audit reason for the terminal decision.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(try_from = "String")]
pub struct SettlementReason(String);

impl SettlementReason {
    pub fn new(value: impl Into<String>) -> Result<Self, ValidationError> {
        Self::try_from(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for SettlementReason {
    type Error = ValidationError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        check(valid_name(&value), ValidationError::Reason)?;
        Ok(Self(value))
    }
}

/// Request up to the free whole-EA stock of one exact item in one active bin.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ReserveStock {
    #[serde(deserialize_with = "id")]
    pub reservation_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub location_id: Uuid,
    pub expected_revision: LayoutRevision,
    #[serde(flatten)]
    pub item: Item,
    /// The owner accepts 1–1,000,000 EA.
    pub quantity: Each,
    pub business_reference: BusinessReference,
}

/// The immutable original result, including after settlement.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Allocation {
    #[serde(deserialize_with = "id")]
    pub reservation_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub location_id: Uuid,
    pub sku: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub revision: Option<String>,
    pub unit: Unit,
    pub requested: Each,
    pub allocated: Each,
    pub shortage: Each,
    pub business_reference: BusinessReference,
    #[serde(deserialize_with = "id")]
    pub actor: Uuid,
    /// The owner's recorded RFC 3339 timestamp.
    pub recorded_at: String,
}

impl Allocation {
    pub(crate) fn valid(&self, reservation_id: Uuid) -> bool {
        self.reservation_id == reservation_id
            && self.requested.validate_posting().is_ok()
            && self.allocated.get() + self.shortage.get() == self.requested.get()
            && Item::validate_identity(&self.sku, self.revision.as_deref()).is_ok()
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SettlementAction {
    /// Restore the whole allocation to free stock; also valid for zero allocations.
    Release,
    /// Remove the whole allocated quantity from physical stock, with no free-stock change.
    Consume,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SettleReservation {
    pub action: SettlementAction,
    pub reason: SettlementReason,
}

/// One terminal decision, for exactly the original allocation.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Settlement {
    pub action: SettlementAction,
    pub reason: SettlementReason,
    pub quantity: Each,
    pub physical_delta: MovementQuantity,
    #[serde(deserialize_with = "id")]
    pub actor: Uuid,
    /// The owner's recorded RFC 3339 timestamp.
    pub recorded_at: String,
}

impl Settlement {
    pub(crate) fn valid(&self) -> bool {
        match self.action {
            SettlementAction::Release => {
                self.quantity.get() <= 1_000_000 && self.physical_delta.get() == 0
            }
            SettlementAction::Consume => {
                self.quantity.validate_posting().is_ok()
                    && self.physical_delta.get().unsigned_abs() == self.quantity.get()
                    && self.physical_delta.get() < 0
            }
        }
    }
}

/// A point-in-time owner read. Only an allocation without a settlement is still held.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Reservation {
    pub allocation: Allocation,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub settlement: Option<Settlement>,
}

/// HTTP 201 records a new fact; HTTP 200 returns the original fact on replay.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "outcome", content = "result", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ReservationOutcome<T> {
    Committed(T),
    Replayed(T),
}

impl<T> ReservationOutcome<T> {
    pub(crate) fn from_response(status: u16, result: T) -> Self {
        if status == 201 {
            Self::Committed(result)
        } else {
            Self::Replayed(result)
        }
    }
}
