use crate::{Each, Item, LayoutRevision, Unit, ValidationError, check_id, id};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, num::NonZeroU32};
use uuid::Uuid;

/// The scoped Sales line key. A line ID is always used with its order ID.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct OrderLine {
    #[serde(deserialize_with = "id")]
    pub order_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub line_id: Uuid,
}

impl OrderLine {
    pub(crate) fn path(self) -> Result<String, ValidationError> {
        check_id(self.order_id)?;
        check_id(self.line_id)?;
        Ok(format!(
            "/v1/inventory/order-admissions/{}/{}",
            self.order_id, self.line_id
        ))
    }
}

/// The original assignment intent, using the revisions explicitly reviewed by the caller.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AdmitOrderLine {
    #[serde(deserialize_with = "id")]
    pub warehouse_id: Uuid,
    pub expected_warehouse_revision: LayoutRevision,
    pub expected_order_revision: NonZeroU32,
}

/// A bin's original whole-EA commitment, as part of one admission.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BinCommitment {
    #[serde(deserialize_with = "id")]
    pub location_id: Uuid,
    pub quantity: Each,
}

/// Immutable owner evidence. Quantities describe the original admission, not current stock.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct OrderAdmission {
    #[serde(deserialize_with = "id")]
    pub order_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub line_id: Uuid,
    pub order_revision: NonZeroU32,
    #[serde(deserialize_with = "id")]
    pub confirmation_event_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub warehouse_id: Uuid,
    pub warehouse_revision: LayoutRevision,
    pub sku: String,
    pub product_revision: String,
    pub unit: Unit,
    pub requested: Each,
    pub allocated: Each,
    pub shortage: Each,
    /// Ordered by location code at admission; IDs alone do not convey that order.
    pub commitments: Vec<BinCommitment>,
}

impl OrderAdmission {
    pub(crate) fn valid_for(&self, line: OrderLine) -> bool {
        if self.order_id != line.order_id
            || self.line_id != line.line_id
            || self.order_revision.get() != 2
            || Item::validate_identity(&self.sku, Some(&self.product_revision)).is_err()
            || !(1..=1000).contains(&self.requested.get())
            || self.allocated.get() + self.shortage.get() != self.requested.get()
            || self.commitments.len() > 256
        {
            return false;
        }

        // The size and Each bounds make the sum safe. The aggregate check also
        // bounds each positive commitment by the allocated quantity.
        let mut locations = HashSet::with_capacity(self.commitments.len());
        self.commitments
            .iter()
            .all(|bin| bin.quantity.get() > 0 && locations.insert(bin.location_id))
            && self
                .commitments
                .iter()
                .map(|bin| bin.quantity.get())
                .sum::<u64>()
                == self.allocated.get()
    }
}
