use crate::{
    Each, Item, LayoutRevision, Page, Unit, ValidationError,
    browse::{Continuation, WirePage, check_limit},
    check, id, nullable_id, valid_name,
};
use serde::{Deserialize, Deserializer, Serialize};
use uuid::Uuid;

/// Start at the newest postings with `new`, then pass `Page::next` unchanged.
/// Each page observes committed evidence; the traversal is not a single snapshot.
#[derive(Clone, Debug, Default, Serialize)]
pub struct JournalBrowse {
    #[serde(skip_serializing_if = "Option::is_none")]
    limit: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    after: Option<String>,
    #[serde(skip)]
    pub(crate) continuation: Option<Continuation>,
}

impl JournalBrowse {
    pub fn new(limit: Option<u8>) -> Result<Self, ValidationError> {
        check_limit(limit)?;
        Ok(Self {
            limit,
            ..Self::default()
        })
    }

    pub(crate) fn page(
        &self,
        wire: WirePage<Movement>,
        continuation: Continuation,
    ) -> Option<Page<Movement, Self>> {
        let limit = usize::from(self.limit.unwrap_or(50));
        if wire.rows.len() > limit || !wire.rows.iter().all(Movement::valid) {
            return None;
        }
        if let Some(after) = &wire.next_after
            && (wire.rows.len() != limit
                || self.after.as_ref() == Some(after)
                || !(10..=1024).contains(&after.len())
                || !after.len().is_multiple_of(2)
                || !after
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        {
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

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum MovementKind {
    PreviewOpening,
    PurchaseReceipt,
    ProductionPosting,
    DispatchPosting,
    LocationPlacement,
    LocationTransfer,
    LocationTransferReversal,
}

/// A catalog identity or the article UUID recorded by legacy producers.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum MovementItem {
    Catalog {
        sku: String,
        #[serde(deserialize_with = "Deserialize::deserialize")]
        revision: Option<String>,
    },
    Article {
        #[serde(deserialize_with = "id")]
        article_id: Uuid,
    },
}

/// An exact signed whole-EA figure encoded as a canonical decimal string.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct MovementQuantity(i64);

impl MovementQuantity {
    pub fn get(self) -> i64 {
        self.0
    }
}

impl TryFrom<String> for MovementQuantity {
    type Error = ValidationError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        let value: i64 = text.parse().map_err(|_| ValidationError::Quantity)?;
        check(
            value.unsigned_abs() <= 9_999_999_999 && text == value.to_string(),
            ValidationError::Quantity,
        )?;
        Ok(Self(value))
    }
}

impl From<MovementQuantity> for String {
    fn from(quantity: MovementQuantity) -> Self {
        quantity.get().to_string()
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct MovementEndpoint {
    /// `None` is the unlocated pool. An absent endpoint is represented separately.
    #[serde(deserialize_with = "nullable_id")]
    pub location_id: Option<Uuid>,
}

/// Only references present in the owner ledger are returned. A production
/// posting ID may identify several item rows.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct MovementReferences {
    #[serde(
        default,
        deserialize_with = "reference_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub movement_id: Option<Uuid>,
    #[serde(
        default,
        deserialize_with = "reference_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub receipt_id: Option<Uuid>,
    #[serde(
        default,
        deserialize_with = "reference_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub plan_id: Option<Uuid>,
    #[serde(
        default,
        deserialize_with = "reference_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub posting_id: Option<Uuid>,
    #[serde(
        default,
        deserialize_with = "reference_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub dispatch_id: Option<Uuid>,
    #[serde(
        default,
        deserialize_with = "reference_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub reverses: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub business_reference: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

fn reference_id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Uuid>, D::Error> {
    id(deserializer).map(Some)
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Movement {
    pub kind: MovementKind,
    /// The owner's recorded RFC 3339 timestamp.
    pub recorded_at: String,
    /// The recorded actor, which may be a historical seed label.
    pub actor: String,
    pub item: MovementItem,
    pub unit: Unit,
    /// Positive moved pieces for internal moves; a signed delta for physical postings.
    pub quantity: MovementQuantity,
    /// Zero for internal moves; equals `quantity` for physical postings.
    pub warehouse_delta: MovementQuantity,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub source: Option<MovementEndpoint>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub destination: Option<MovementEndpoint>,
    pub references: MovementReferences,
}

impl Movement {
    fn valid(&self) -> bool {
        let (source, destination) = (self.source, self.destination);
        let references = &self.references;
        match self.kind {
            MovementKind::PreviewOpening
            | MovementKind::PurchaseReceipt
            | MovementKind::ProductionPosting
            | MovementKind::DispatchPosting => {
                let pool = MovementEndpoint { location_id: None };
                self.warehouse_delta == self.quantity
                    && source == (self.quantity.get() < 0).then_some(pool)
                    && destination == (self.quantity.get() > 0).then_some(pool)
            }
            kind => {
                let (Some(source), Some(destination)) = (source, destination) else {
                    return false;
                };
                if !(1..=1_000_000).contains(&self.quantity.get())
                    || self.warehouse_delta.get() != 0
                    || references.movement_id.is_none()
                    || source == destination
                {
                    return false;
                }
                if kind == MovementKind::LocationPlacement {
                    return source.location_id.is_none() || destination.location_id.is_none();
                }
                source.location_id.is_some()
                    && destination.location_id.is_some()
                    && references
                        .business_reference
                        .as_deref()
                        .is_some_and(valid_name)
                    && (kind != MovementKind::LocationTransferReversal
                        || (references.reverses.is_some()
                            && references.reason.as_deref().is_some_and(valid_name)))
            }
        }
    }
}

/// Move free whole-EA stock between two locations in the path's warehouse.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Transfer {
    #[serde(deserialize_with = "id")]
    pub movement_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub source_location_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub destination_location_id: Uuid,
    pub expected_revision: LayoutRevision,
    #[serde(flatten)]
    pub item: Item,
    pub quantity: Each,
    pub business_reference: String,
}

/// Post a full compensation. Inventory derives the item, quantity and
/// swapped endpoints from the original transfer identified in the path.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ReverseTransfer {
    #[serde(deserialize_with = "id")]
    pub movement_id: Uuid,
    pub expected_revision: LayoutRevision,
    pub reason: String,
}
