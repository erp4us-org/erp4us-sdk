use crate::{
    Each, Item, LayoutRevision, Page, Unit, ValidationError,
    browse::{Continuation, WirePage, check_limit, valid_stock_cursor},
    check, check_id, id, nullable_id,
    stock_run::valid_stock_run_item,
    valid_name,
};
use serde::{Deserialize, Deserializer, Serialize};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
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
        wire: WirePage<ExtendedMovement>,
        continuation: Continuation,
    ) -> Option<Page<ExtendedMovement, Self>> {
        let limit = usize::from(self.limit.unwrap_or(50));
        let warehouse_id = continuation.warehouse_id?;
        if wire.rows.len() > limit || !wire.rows.iter().all(|row| row.valid(warehouse_id)) {
            return None;
        }
        if let Some(after) = &wire.next_after
            && (wire.rows.len() != limit
                || self.after.as_ref() == Some(after)
                || !valid_stock_cursor(after))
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

/// Journal kind for readers that also support cross-warehouse transfers.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[non_exhaustive]
#[serde(rename_all = "kebab-case")]
pub enum ExtendedMovementKind {
    LocationTransferReceipt,
    /// Kinds shared with the original journal, including outgoing transfers.
    #[serde(untagged)]
    Standard(MovementKind),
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

    fn is_positive_posting(self) -> bool {
        u64::try_from(self.get()).is_ok_and(Each::is_posting_quantity)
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

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ExtendedMovementEndpoint {
    /// `None` is the unlocated pool. An absent endpoint is represented separately.
    #[serde(deserialize_with = "nullable_id")]
    pub location_id: Option<Uuid>,
    /// Present on both endpoints of a cross-warehouse transfer.
    #[serde(
        default,
        deserialize_with = "present_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub warehouse_id: Option<Uuid>,
}

/// Only references present in the owner ledger are returned. A production
/// posting ID may identify several item rows.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct MovementReferences {
    #[serde(
        default,
        deserialize_with = "present_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub movement_id: Option<Uuid>,
    #[serde(
        default,
        deserialize_with = "present_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub receipt_id: Option<Uuid>,
    #[serde(
        default,
        deserialize_with = "present_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub plan_id: Option<Uuid>,
    #[serde(
        default,
        deserialize_with = "present_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub posting_id: Option<Uuid>,
    #[serde(
        default,
        deserialize_with = "present_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub dispatch_id: Option<Uuid>,
    #[serde(
        default,
        deserialize_with = "present_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub reverses: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub business_reference: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

fn present_id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Uuid>, D::Error> {
    id(deserializer).map(Some)
}

/// One committed production debit for a located receipt in the journal's
/// warehouse and scope. Several receipts can share a plan and posting ID.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProductionBinDebit {
    pub source_location_id: Uuid,
    pub receipt_id: Uuid,
    pub posting_id: Uuid,
    pub plan_id: Uuid,
    /// Negative whole-EA delta from the same journal row.
    pub warehouse_delta: MovementQuantity,
}

/// Exact references and stock facts from a Sales dispatch observed as shipped.
/// Compare against a journal read in the same verified tenant and organization.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DispatchPosting<'a> {
    pub dispatch_id: Uuid,
    pub posting_id: Uuid,
    pub sku: &'a str,
    pub product_revision: &'a str,
    pub quantity: Each,
    pub posted_at: &'a str,
}

impl MovementReferences {
    fn production_bin_debit(
        &self,
        source_location_id: Uuid,
        quantity: MovementQuantity,
        warehouse_delta: MovementQuantity,
    ) -> Option<ProductionBinDebit> {
        if quantity.get() >= 0 || warehouse_delta != quantity {
            return None;
        }
        Some(ProductionBinDebit {
            source_location_id,
            receipt_id: self.receipt_id?,
            posting_id: self.posting_id?,
            plan_id: self.plan_id?,
            warehouse_delta,
        })
    }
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
    /// The located receipt debit represented by this row, if present.
    /// A historical pool posting has no bin debit.
    pub fn production_bin_debit(&self) -> Option<ProductionBinDebit> {
        if self.kind != MovementKind::ProductionPosting || self.destination.is_some() {
            return None;
        }
        self.references.production_bin_debit(
            self.source?.location_id?,
            self.quantity,
            self.warehouse_delta,
        )
    }
}

/// A committed journal row, including evidence for transfers between warehouses.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ExtendedMovement {
    pub kind: ExtendedMovementKind,
    /// The owner's recorded RFC 3339 timestamp.
    pub recorded_at: String,
    /// The recorded actor, which may be a historical seed label.
    pub actor: String,
    pub item: MovementItem,
    pub unit: Unit,
    /// Positive moved pieces for internal moves; a signed delta for physical postings.
    pub quantity: MovementQuantity,
    /// Zero for same-warehouse moves, negative for a cross-warehouse issue,
    /// and equal to `quantity` for a cross-warehouse receipt or physical posting.
    pub warehouse_delta: MovementQuantity,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub source: Option<ExtendedMovementEndpoint>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub destination: Option<ExtendedMovementEndpoint>,
    pub references: MovementReferences,
}

impl ExtendedMovement {
    /// Does this row corroborate the committed full-line debit from the
    /// unlocated pool? Historical rows without both IDs or the exact catalog
    /// pin do not match. A missing match is not evidence that dispatch failed.
    pub fn matches_dispatch_posting(&self, posting: &DispatchPosting<'_>) -> bool {
        let pool = ExtendedMovementEndpoint {
            location_id: None,
            warehouse_id: None,
        };
        let MovementItem::Catalog {
            sku,
            revision: Some(revision),
        } = &self.item
        else {
            return false;
        };
        self.kind == ExtendedMovementKind::Standard(MovementKind::DispatchPosting)
            && self.unit == Unit::Each
            && self.source == Some(pool)
            && self.destination.is_none()
            && self.references.dispatch_id == Some(posting.dispatch_id)
            && self.references.posting_id == Some(posting.posting_id)
            && sku == posting.sku
            && revision == posting.product_revision
            && self.quantity.get() < 0
            && self.quantity.get().unsigned_abs() == posting.quantity.get()
            && self.quantity == self.warehouse_delta
            && OffsetDateTime::parse(posting.posted_at, &Rfc3339)
                .is_ok_and(|at| OffsetDateTime::parse(&self.recorded_at, &Rfc3339) == Ok(at))
    }

    /// The located receipt debit represented by this row, if present.
    /// The source bin belongs to the warehouse requested for this page.
    pub fn production_bin_debit(&self) -> Option<ProductionBinDebit> {
        let source = self.source?;
        if self.kind != ExtendedMovementKind::Standard(MovementKind::ProductionPosting)
            || self.destination.is_some()
            || source.warehouse_id.is_some()
        {
            return None;
        }
        self.references.production_bin_debit(
            source.location_id?,
            self.quantity,
            self.warehouse_delta,
        )
    }

    /// Convert a validated row only when no warehouse evidence would be lost.
    pub(crate) fn into_legacy(self) -> Option<Movement> {
        let ExtendedMovementKind::Standard(kind) = self.kind else {
            return None;
        };
        if [self.source, self.destination]
            .into_iter()
            .flatten()
            .any(|endpoint| endpoint.warehouse_id.is_some())
        {
            return None;
        }
        let legacy_endpoint = |endpoint: ExtendedMovementEndpoint| MovementEndpoint {
            location_id: endpoint.location_id,
        };
        Some(Movement {
            kind,
            recorded_at: self.recorded_at,
            actor: self.actor,
            item: self.item,
            unit: self.unit,
            quantity: self.quantity,
            warehouse_delta: self.warehouse_delta,
            source: self.source.map(legacy_endpoint),
            destination: self.destination.map(legacy_endpoint),
            references: self.references,
        })
    }

    fn valid(&self, warehouse_id: Uuid) -> bool {
        use ExtendedMovementKind::{LocationTransferReceipt, Standard};
        use MovementKind::{
            DispatchPosting, LocationPlacement, LocationTransfer, LocationTransferReversal,
            PreviewOpening, ProductionPosting, PurchaseReceipt,
        };

        let (source, destination) = (self.source, self.destination);
        let references = &self.references;
        match self.kind {
            Standard(PurchaseReceipt)
                if destination.is_some_and(|bin| bin.location_id.is_some()) =>
            {
                self.quantity.is_positive_posting()
                    && source.is_none()
                    && destination.is_some_and(|bin| bin.warehouse_id.is_none())
                    && self.warehouse_delta == self.quantity
                    && references.receipt_id.is_some()
                    && references.plan_id.is_some()
            }
            Standard(ProductionPosting)
                if [source, destination]
                    .into_iter()
                    .flatten()
                    .any(|bin| bin.location_id.is_some())
                    && references.movement_id.is_some()
                    && references.posting_id.is_some()
                    && references.plan_id.is_none()
                    && references.receipt_id.is_none() =>
            {
                let bin = |endpoint: Option<ExtendedMovementEndpoint>| {
                    endpoint
                        .is_some_and(|bin| bin.location_id.is_some() && bin.warehouse_id.is_none())
                };
                let direction = if self.quantity.get() < 0 {
                    bin(source) && destination.is_none()
                } else {
                    source.is_none() && bin(destination)
                };
                direction
                    && Each::is_posting_quantity(self.quantity.get().unsigned_abs())
                    && self.warehouse_delta == self.quantity
                    && matches!(&self.item, MovementItem::Catalog { sku, revision }
                        if valid_stock_run_item(sku, revision.as_deref())
                            && (self.quantity.get() < 0 || revision.is_some()))
            }
            Standard(ProductionPosting) if source.is_some_and(|bin| bin.location_id.is_some()) => {
                self.production_bin_debit().is_some()
            }
            Standard(PreviewOpening | PurchaseReceipt | ProductionPosting | DispatchPosting) => {
                let pool = ExtendedMovementEndpoint {
                    location_id: None,
                    warehouse_id: None,
                };
                self.warehouse_delta == self.quantity
                    && source == (self.quantity.get() < 0).then_some(pool)
                    && destination == (self.quantity.get() > 0).then_some(pool)
            }
            kind => {
                let (Some(source), Some(destination)) = (source, destination) else {
                    return false;
                };
                if !self.quantity.is_positive_posting()
                    || references.movement_id.is_none()
                    || source == destination
                {
                    return false;
                }
                let expected_delta = match (source.warehouse_id, destination.warehouse_id, kind) {
                    (None, None, Standard(_)) => 0,
                    (Some(from), Some(to), Standard(LocationTransfer))
                        if from != to && from == warehouse_id =>
                    {
                        -self.quantity.get()
                    }
                    (Some(from), Some(to), LocationTransferReceipt)
                        if from != to && to == warehouse_id =>
                    {
                        self.quantity.get()
                    }
                    _ => return false,
                };
                if self.warehouse_delta.get() != expected_delta {
                    return false;
                }
                if kind == Standard(LocationPlacement) {
                    return source.location_id.is_none() || destination.location_id.is_none();
                }
                source.location_id.is_some()
                    && destination.location_id.is_some()
                    && references
                        .business_reference
                        .as_deref()
                        .is_some_and(valid_name)
                    && (kind != Standard(LocationTransferReversal)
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

impl Transfer {
    pub(crate) fn validate(
        &self,
        source_warehouse: Uuid,
        destination_warehouse: Uuid,
    ) -> Result<(), ValidationError> {
        check_id(self.movement_id)?;
        check_id(self.source_location_id)?;
        check_id(self.destination_location_id)?;
        check(
            (source_warehouse, self.source_location_id)
                != (destination_warehouse, self.destination_location_id),
            ValidationError::Locations,
        )?;
        check(
            valid_name(&self.business_reference),
            ValidationError::BusinessReference,
        )?;
        self.item.validate()?;
        self.quantity.validate_posting()
    }
}

/// Move free whole-EA stock to a location in another warehouse of the same
/// scope. Both revisions and the movement ID must be retained for replay.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CrossWarehouseTransfer {
    #[serde(flatten)]
    pub transfer: Transfer,
    #[serde(deserialize_with = "id")]
    pub destination_warehouse_id: Uuid,
    pub destination_expected_revision: LayoutRevision,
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
