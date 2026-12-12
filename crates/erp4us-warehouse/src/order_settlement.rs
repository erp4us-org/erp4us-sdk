use crate::{
    BinCommitment, Each, LayoutRevision, MovementQuantity, OrderAdmission, OrderLine, Scope,
    SettlementAction, SettlementReason, ValidationError, check, check_id, id,
};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, num::NonZeroU32};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

/// Exact Inventory command. Use the reviewed current layout revision and copy
/// the confirmed Sales revision, event and ordered bins from the original admission.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SettleOrderLine {
    pub action: SettlementAction,
    pub reason: SettlementReason,
    #[serde(deserialize_with = "id")]
    pub warehouse_id: Uuid,
    pub expected_warehouse_revision: LayoutRevision,
    pub expected_order_revision: NonZeroU32,
    #[serde(deserialize_with = "id")]
    pub confirmation_event_id: Uuid,
    pub commitments: Vec<BinCommitment>,
}

impl SettleOrderLine {
    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        check_id(self.warehouse_id)?;
        check_id(self.confirmation_event_id)?;
        check(self.commitments.len() <= 256, ValidationError::Limit)?;
        for bin in &self.commitments {
            check_id(bin.location_id)?;
            check(
                (1..=1000).contains(&bin.quantity.get()),
                ValidationError::Quantity,
            )?;
        }
        Ok(())
    }

    fn matches(&self, admission: &OrderAdmission) -> bool {
        self.warehouse_id == admission.warehouse_id
            && self.expected_order_revision == admission.order_revision
            && self.confirmation_event_id == admission.confirmation_event_id
            && self.commitments == admission.commitments
    }
}

/// Save this whole request for manual replay after an uncertain write. The
/// actor must be the verified actor represented by the adapter's credentials.
/// Only `command` goes in the HTTP body; Inventory derives the actor itself.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct OrderSettlementRequest {
    pub scope: Scope,
    pub line: OrderLine,
    #[serde(deserialize_with = "id")]
    pub actor: Uuid,
    pub command: SettleOrderLine,
}

/// Terminal Inventory deltas in one of the original bins, not current balances.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BinSettlementEffect {
    #[serde(deserialize_with = "id")]
    pub location_id: Uuid,
    pub physical_delta: MovementQuantity,
    pub held_delta: MovementQuantity,
    pub free_delta: MovementQuantity,
}

/// The immutable terminal Inventory result, also returned on exact replay.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct OrderSettlement {
    pub intent: SettleOrderLine,
    #[serde(deserialize_with = "id")]
    pub actor: Uuid,
    pub recorded_at: String,
    /// The original allocated quantity being released or consumed, never the shortage.
    pub quantity: Each,
    pub physical_delta: MovementQuantity,
    pub effects: Vec<BinSettlementEffect>,
}

impl OrderSettlement {
    pub(crate) fn valid(&self) -> bool {
        let intent = &self.intent;
        if intent.validate().is_err()
            || self.effects.len() != intent.commitments.len()
            || OffsetDateTime::parse(&self.recorded_at, &Rfc3339).is_err()
        {
            return false;
        }
        let total: u64 = intent
            .commitments
            .iter()
            .map(|bin| bin.quantity.get())
            .sum();
        let consume = intent.action == SettlementAction::Consume;
        // Validation above bounds the count and each quantity before summing.
        let physical_delta = if consume { -(total as i64) } else { 0 };
        if total > 1000
            || (consume && total == 0)
            || self.quantity.get() != total
            || self.physical_delta.get() != physical_delta
        {
            return false;
        }

        let mut locations = HashSet::with_capacity(self.effects.len());
        intent
            .commitments
            .iter()
            .zip(&self.effects)
            .all(|(bin, effect)| {
                let quantity = bin.quantity.get() as i64;
                let (physical_delta, free_delta) = if consume {
                    (-quantity, 0)
                } else {
                    (0, quantity)
                };
                effect.location_id == bin.location_id
                    && locations.insert(bin.location_id)
                    && effect.held_delta.get() == -quantity
                    && effect.physical_delta.get() == physical_delta
                    && effect.free_delta.get() == free_delta
            })
    }
}

/// A point-in-time owner snapshot. The admission always describes the original
/// quantities; only an open line still holds its allocation.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct OrderSettlementStatus {
    pub admission: OrderAdmission,
    pub current_warehouse_revision: LayoutRevision,
    /// `None` means open, including an original allocation of zero.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub settlement: Option<OrderSettlement>,
}

impl OrderSettlementStatus {
    pub(crate) fn valid_for(&self, line: OrderLine) -> bool {
        let original_revision = self.admission.warehouse_revision.get();
        let current_revision = self.current_warehouse_revision.get();
        self.admission.valid_for(line)
            && original_revision <= current_revision
            && self.settlement.as_ref().is_none_or(|settlement| {
                settlement.valid()
                    && settlement.intent.matches(&self.admission)
                    && (original_revision..=current_revision)
                        .contains(&settlement.intent.expected_warehouse_revision.get())
            })
    }
}
