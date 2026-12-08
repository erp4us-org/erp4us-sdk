use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Timing {
    pub(crate) checkpoint: Checkpoint,
    pub(crate) source: String,
    pub(crate) corrections: String,
    pub(crate) record_completeness: String,
    pub(crate) effective_time_completeness: String,
    pub(crate) receipts: Vec<Lot>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Checkpoint {
    pub(crate) tenant_id: Uuid,
    pub(crate) organization_id: Uuid,
    pub(crate) order_id: Uuid,
    pub(crate) line_id: Uuid,
    pub(crate) plan_id: Uuid,
    pub(crate) purchase_order_id: Uuid,
    pub(crate) purchase_line_id: Uuid,
    pub(crate) sku: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub(crate) revision: Option<String>,
    pub(crate) unit: String,
    pub(crate) accepted_pieces: String,
    pub(crate) through_receipt_sequence: usize,
    pub(crate) observed_at: String,
    pub(crate) completeness: String,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Lot {
    pub(crate) receipt_id: Uuid,
    pub(crate) sequence: usize,
    pub(crate) pieces: String,
    pub(crate) posted_at: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub(crate) effective_accepted_at: Option<String>,
    pub(crate) effective_time_source: String,
}
