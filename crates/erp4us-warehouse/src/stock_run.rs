use crate::{
    AsyncClient, ClientError, Each, Item, MovementQuantity, OwnerError, ReservationOutcome, Unit,
    ValidationError, check_id, client::EVIDENCE_BYTES, id,
};
use erp4us_owner_http::{Method, Request, ResponseWithMetadata, Scope};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, future::Future};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

/// Inventory's immutable posting, separate from Manufacturing completion and
/// from current balances. The owner route binds it to the verified scope;
/// the wire response does not echo the scope IDs.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StockRunPosting {
    #[serde(deserialize_with = "id")]
    pub run_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub posting_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub warehouse_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub location_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub posted_by: Uuid,
    pub posted_at: String,
    pub unit: Unit,
    pub movements: Vec<StockRunMovement>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StockRunMovement {
    #[serde(deserialize_with = "id")]
    pub movement_id: Uuid,
    pub sku: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub revision: Option<String>,
    /// Negative for an input debit, positive for the sole good-output credit.
    pub quantity: MovementQuantity,
}

impl StockRunPosting {
    fn valid_for(&self, run: Uuid) -> bool {
        if self.run_id != run
            || !(2..=33).contains(&self.movements.len())
            || OffsetDateTime::parse(&self.posted_at, &Rfc3339).is_err()
        {
            return false;
        }
        let mut skus = HashSet::new();
        let mut ids = HashSet::new();
        let mut credits = 0;
        self.movements.iter().all(|movement| {
            let quantity = movement.quantity.get();
            if quantity > 0 {
                credits += 1;
            }
            valid_stock_run_item(&movement.sku, movement.revision.as_deref())
                && Each::is_posting_quantity(quantity.unsigned_abs())
                && (quantity < 0 || movement.revision.is_some())
                && ids.insert(movement.movement_id)
                && skus.insert(&movement.sku)
        }) && credits == 1
    }
}

impl<T, F, E> AsyncClient<T>
where
    T: Fn(Scope, Request, usize) -> F,
    F: Future<Output = Result<ResponseWithMetadata, E>>,
{
    /// Recover committed posting evidence using `inventory.stock-run.read`,
    /// even when the Manufacturing peer is unavailable.
    pub async fn stock_run_posting(&self, run: Uuid) -> Result<StockRunPosting, ClientError<E>> {
        let (_, posting) = self.stock_run_exchange(Method::Get, run, &[200]).await?;
        Ok(posting)
    }

    /// Send one explicit posting attempt with an empty body. Inventory requires
    /// stock-run read and post grants and independently reads Manufacturing
    /// evidence on first posting. Read back after an uncertain result, and
    /// retain the original run ID, scope and verified actor for deliberate replay.
    /// The transport must support a bodyless POST (Hyper `Peer::send_scoped`).
    pub async fn post_stock_run(
        &self,
        run: Uuid,
    ) -> Result<ReservationOutcome<StockRunPosting>, ClientError<E>> {
        self.stock_run_exchange(Method::Post, run, &[200, 201])
            .await
            .map(|(status, posting)| ReservationOutcome::from_response(status, posting))
            .map_err(|error| match error {
                ClientError::Owner(OwnerError::UnexpectedStatus(408)) => {
                    ClientError::Owner(OwnerError::RequestTimeout)
                }
                ClientError::Transport(_)
                | ClientError::Owner(OwnerError::Unavailable | OwnerError::UnexpectedStatus(_))
                | ClientError::ResponseMetadata(_)
                | ClientError::InvalidResponse => {
                    ClientError::StockRunOutcomeUnknown(Box::new(error))
                }
                _ => error,
            })
    }

    async fn stock_run_exchange(
        &self,
        method: Method,
        run: Uuid,
        expected: &[u16],
    ) -> Result<(u16, StockRunPosting), ClientError<E>> {
        let (status, posting): (_, StockRunPosting) = self
            .response_bounded(
                method,
                posting_path(run)?,
                None::<&()>,
                expected,
                EVIDENCE_BYTES,
            )
            .await?;
        posting
            .valid_for(run)
            .then_some((status, posting))
            .ok_or(ClientError::InvalidResponse)
    }
}

pub(crate) fn valid_stock_run_item(sku: &str, revision: Option<&str>) -> bool {
    sku.len() <= 32
        && !matches!(revision, Some("." | ".."))
        && Item::validate_identity(sku, revision).is_ok()
}

fn posting_path(run: Uuid) -> Result<String, ValidationError> {
    check_id(run)?;
    Ok(format!("/v1/inventory/stock-runs/{run}/posting"))
}
