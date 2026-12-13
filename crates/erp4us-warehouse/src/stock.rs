use crate::{LayoutRevision, ValidationError, check, id, nullable_id};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// One exact catalog identity. `None` selects the unrevisioned item.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Item {
    pub sku: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
}

impl Item {
    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        Self::validate_identity(&self.sku, self.revision.as_deref())
    }

    pub(crate) fn validate_identity(
        sku: &str,
        revision: Option<&str>,
    ) -> Result<(), ValidationError> {
        check(
            (1..=64).contains(&sku.len())
                && sku
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
                && revision.is_none_or(|revision| {
                    (1..=32).contains(&revision.len())
                        && revision
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
                }),
            ValidationError::Item,
        )
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct StockSelection {
    #[serde(flatten)]
    pub item: Item,
    /// `None` selects the whole warehouse. A location selects only itself.
    #[serde(
        default,
        deserialize_with = "nullable_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub location_id: Option<Uuid>,
}

/// An exact whole-EA count, encoded by the owner as a canonical decimal string.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct Each(u64);

impl Each {
    pub fn new(value: u64) -> Result<Self, ValidationError> {
        check(value <= 999_999_999_999, ValidationError::Quantity)?;
        Ok(Self(value))
    }

    pub fn get(self) -> u64 {
        self.0
    }

    pub(crate) fn validate_posting(self) -> Result<(), ValidationError> {
        check(
            Self::is_posting_quantity(self.get()),
            ValidationError::Quantity,
        )
    }

    pub(crate) fn is_posting_quantity(pieces: u64) -> bool {
        (1..=1_000_000).contains(&pieces)
    }
}

impl TryFrom<String> for Each {
    type Error = ValidationError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        check(
            (1..=12).contains(&text.len())
                && (text == "0" || !text.starts_with('0'))
                && text.bytes().all(|b| b.is_ascii_digit()),
            ValidationError::Quantity,
        )?;
        Ok(Self(text.parse().map_err(|_| ValidationError::Quantity)?))
    }
}

impl From<Each> for String {
    fn from(quantity: Each) -> Self {
        quantity.get().to_string()
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Unit {
    #[serde(rename = "EA")]
    Each,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Quantities {
    /// Unknown when the legacy pool does not record physical stock.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub physical: Option<Each>,
    /// Existing holds; unknown whenever physical is unknown.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub reserved: Option<Each>,
    /// Free stock. Located free stock is outside the legacy allocation pool.
    pub available: Each,
}

impl Quantities {
    pub(crate) fn valid(self) -> bool {
        match (self.physical, self.reserved) {
            (Some(physical), Some(reserved)) => {
                physical.get() == self.available.get() + reserved.get()
            }
            (None, None) => true,
            _ => false,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Bucket {
    /// `None` denotes observed evidence in the unlocated pool.
    #[serde(deserialize_with = "nullable_id")]
    pub location_id: Option<Uuid>,
    #[serde(flatten)]
    pub quantities: Quantities,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Stock {
    #[serde(deserialize_with = "id")]
    pub warehouse_id: Uuid,
    #[serde(deserialize_with = "nullable_id")]
    pub location_id: Option<Uuid>,
    pub sku: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub revision: Option<String>,
    pub unit: Unit,
    /// `None` means no balance evidence; an observed zero has a total.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub total: Option<Quantities>,
    pub buckets: Vec<Bucket>,
}

impl Stock {
    pub(crate) fn valid_for(&self, warehouse_id: Uuid, selection: &StockSelection) -> bool {
        if self.warehouse_id != warehouse_id
            || self.location_id != selection.location_id
            || self.sku != selection.item.sku
            || self.revision != selection.item.revision
            || self.buckets.len() > 257
            || self
                .buckets
                .windows(2)
                .any(|pair| pair[0].location_id >= pair[1].location_id)
            || !self.buckets.iter().all(|bucket| {
                bucket.quantities.valid()
                    && (bucket.location_id.is_none() || bucket.quantities.physical.is_some())
                    && self
                        .location_id
                        .is_none_or(|id| bucket.location_id == Some(id))
            })
        {
            return false;
        }
        match self.total {
            None => self.buckets.is_empty(),
            Some(total) => {
                !self.buckets.is_empty()
                    && total.valid()
                    && total.physical.is_some()
                        == self
                            .buckets
                            .iter()
                            .all(|bucket| bucket.quantities.physical.is_some())
                    && (self.buckets.len() != 1 || self.buckets[0].quantities == total)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    PutAway,
    ReturnToPool,
}

/// Persist the original intent and warehouse, scope and verified actor for manual replay.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Placement {
    #[serde(deserialize_with = "id")]
    pub movement_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub location_id: Uuid,
    pub expected_revision: LayoutRevision,
    #[serde(flatten)]
    pub item: Item,
    pub direction: Direction,
    /// The placement endpoint accepts 1–1,000,000 EA.
    pub quantity: Each,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum PlacementOutcome {
    Committed { movement_id: Uuid },
    Replayed { movement_id: Uuid },
}

pub use PlacementOutcome as MovementOutcome;
