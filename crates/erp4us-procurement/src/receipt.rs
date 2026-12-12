use crate::{Pieces, PurchaseLineKey, ReadError, Request, Response, Unit, id, pin, sku};
use serde::Deserialize;
use uuid::Uuid;

pub const RECEIPT_SOURCE_MAX_BYTES: usize = 16 * 1024;

/// Non-commercial immutable issuance facts. The body does not carry scope.
/// Only a response from the trusted owner with the same verified caller and
/// scope is usable. This source is never proof a receipt is authorized.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PurchaseReceiptSource {
    pub(crate) plan_id: Uuid,
    lines: Vec<PurchaseReceiptSourceLine>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PurchaseReceiptSourceLine {
    #[serde(deserialize_with = "id")]
    pub purchase_order_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub purchase_line_id: Uuid,
    pub sku: String,
    #[serde(deserialize_with = "Option::deserialize")]
    pub revision: Option<String>,
    pub unit: Unit,
    pub ordered_pieces: Pieces,
}

impl PurchaseReceiptSourceLine {
    pub fn key(&self) -> PurchaseLineKey {
        PurchaseLineKey {
            purchase_order_id: self.purchase_order_id,
            purchase_line_id: self.purchase_line_id,
        }
    }
}

impl PurchaseReceiptSource {
    /// Requires `procurement.purchase-order.receipt-source.read` and the
    /// owner's separation-of-duties check. Adapters cap the body at 16 KiB.
    pub fn request(plan_id: Uuid) -> Result<Request, ReadError> {
        Ok(Request {
            method: crate::Method::Get,
            path: format!("{}/receipt-source", purchase_path(plan_id)?),
            query: None,
            body: None,
        })
    }

    /// Validate the complete source after a single authenticated exchange.
    /// Also usable with an async adapter via [`Self::request`].
    pub fn decode(plan_id: Uuid, response: &Response) -> Result<Self, ReadError> {
        if plan_id.is_nil() {
            return Err(ReadError::InvalidInput);
        }
        let source: Self = crate::client::decode(response, RECEIPT_SOURCE_MAX_BYTES)?;
        if source.plan_id != plan_id
            || !(1..=32).contains(&source.lines.len())
            || source
                .lines
                .windows(2)
                .any(|lines| lines[0].key() >= lines[1].key())
            || source.lines.iter().any(|line| {
                !sku(&line.sku)
                    || line
                        .revision
                        .as_deref()
                        .is_some_and(|revision| !pin(revision))
            })
        {
            return Err(ReadError::InvalidResponse);
        }
        Ok(source)
    }

    pub fn plan_id(&self) -> Uuid {
        self.plan_id
    }

    pub fn lines(&self) -> &[PurchaseReceiptSourceLine] {
        &self.lines
    }

    /// Match both UUIDs; never identify a purchase line by SKU or PO number.
    pub fn line(&self, key: PurchaseLineKey) -> Option<&PurchaseReceiptSourceLine> {
        self.lines.iter().find(|line| line.key() == key)
    }
}

pub(crate) fn purchase_path(plan_id: Uuid) -> Result<String, ReadError> {
    if plan_id.is_nil() {
        return Err(ReadError::InvalidInput);
    }
    Ok(format!(
        "/v1/procurement/proposals/by-plan/{plan_id}/purchase-orders"
    ))
}
