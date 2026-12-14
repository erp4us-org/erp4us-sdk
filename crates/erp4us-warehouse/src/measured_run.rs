use crate::{
    AsyncClient, ClientError, ReservationOutcome, ValidationError, check_id,
    client::EVIDENCE_BYTES, id, stock_run::posting_error,
};
use erp4us_manufacturing::{
    KgQuantity, MeasuredItem, MeasuredMaterialActual, MeasuredRunCompletion,
};
use erp4us_owner_http::{Method, Request, ResponseWithMetadata, Scope};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, future::Future};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

const MAX_POSTING_BYTES: usize = 32 * 1024;

/// One committed warehouse pool observation. The response has no identity
/// echo; the owner scopes it by the requested warehouse and exact item key.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExactPoolBalance {
    pub on_hand: KgQuantity,
    pub available: KgQuantity,
    pub increment: KgQuantity,
}

/// Immutable Inventory evidence; an unexplained variance has no movement.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MeasuredRunPosting {
    #[serde(deserialize_with = "id")]
    pub run_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub posting_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub warehouse_id: Uuid,
    pub posted_at: String,
    #[serde(deserialize_with = "id")]
    pub posted_by: Uuid,
    pub definition_sku: String,
    pub definition_revision: String,
    pub movements: Vec<MeasuredRunMovement>,
    pub unexplained_variance: KgQuantity,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MeasuredRunMovement {
    #[serde(deserialize_with = "id")]
    pub movement_id: Uuid,
    /// Positive magnitude. The material role determines debit or credit.
    pub material: MeasuredMaterialActual,
}

impl MeasuredRunPosting {
    fn valid_for(&self, run: Uuid) -> bool {
        let mut ids = HashSet::new();
        self.run_id == run
            && OffsetDateTime::parse(&self.posted_at, &Rfc3339).is_ok()
            && MeasuredMaterialActual::reconciles(
                &self.definition_sku,
                &self.definition_revision,
                self.movements.iter().map(|movement| &movement.material),
                self.unexplained_variance,
            )
            && self
                .movements
                .iter()
                .all(|movement| ids.insert(movement.movement_id))
    }

    /// Compare the posting with a completion fetched under the same verified
    /// scope. Inventory's response does not echo the scope IDs.
    pub fn matches_completion(&self, completion: &MeasuredRunCompletion) -> bool {
        self.valid_for(completion.run_id)
            && self.warehouse_id == completion.warehouse_id
            && self.definition_sku == completion.definition_sku
            && self.definition_revision == completion.definition_revision
            && self.unexplained_variance == completion.unexplained_variance
            && self.movements.len() == completion.materials.len()
            && self
                .movements
                .iter()
                .all(|movement| completion.materials.contains(&movement.material))
    }
}

#[derive(Serialize)]
struct ExactStockQuery<'a> {
    sku: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    revision: Option<&'a str>,
}

impl<T, F, E> AsyncClient<T>
where
    T: Fn(Scope, Request, usize) -> F,
    F: Future<Output = Result<ResponseWithMetadata, E>>,
{
    /// Observe one exact KG pool using `inventory.measured-run.read`.
    /// An absent position returns `OwnerError::NotFound`, not a zero balance.
    pub async fn exact_pool_balance(
        &self,
        warehouse: Uuid,
        item: &MeasuredItem,
    ) -> Result<ExactPoolBalance, ClientError<E>> {
        check_id(warehouse)?;
        item.validate().map_err(|_| ValidationError::Item)?;
        let query = ExactStockQuery {
            sku: &item.sku,
            revision: item.revision.as_deref(),
        };
        let (_, balance): (_, ExactPoolBalance) = self
            .response_bounded(
                Method::Get,
                format!("/v2/inventory/warehouses/{warehouse}/exact-stock"),
                Some(&query),
                &[200],
                EVIDENCE_BYTES,
            )
            .await?;
        (balance.available <= balance.on_hand
            && balance.on_hand.is_on_increment(balance.increment)
            && balance.available.is_on_increment(balance.increment))
        .then_some(balance)
        .ok_or(ClientError::InvalidResponse)
    }

    /// Read committed posting evidence with `inventory.measured-run.read`.
    /// No Manufacturing peer call is needed for recovery.
    pub async fn measured_run_posting(
        &self,
        run: Uuid,
    ) -> Result<MeasuredRunPosting, ClientError<E>> {
        let (_, posting) = self
            .measured_posting_exchange(Method::Get, run, &[200])
            .await?;
        Ok(posting)
    }

    /// Send one explicit bodyless posting request. Inventory requires the
    /// measured-run read and post grants, and reads Manufacturing under the
    /// caller's identity on first posting. Read back an uncertain outcome;
    /// retain the run ID, actor and scope for a deliberate replay.
    pub async fn post_measured_run(
        &self,
        run: Uuid,
    ) -> Result<ReservationOutcome<MeasuredRunPosting>, ClientError<E>> {
        self.measured_posting_exchange(Method::Post, run, &[200, 201])
            .await
            .map(|(status, posting)| ReservationOutcome::from_response(status, posting))
            .map_err(posting_error)
    }

    async fn measured_posting_exchange(
        &self,
        method: Method,
        run: Uuid,
        expected: &[u16],
    ) -> Result<(u16, MeasuredRunPosting), ClientError<E>> {
        check_id(run)?;
        let (status, posting): (_, MeasuredRunPosting) = self
            .response_bounded(
                method,
                format!("/v2/inventory/measured-runs/{run}/posting"),
                None::<&()>,
                expected,
                MAX_POSTING_BYTES,
            )
            .await?;
        posting
            .valid_for(run)
            .then_some((status, posting))
            .ok_or(ClientError::InvalidResponse)
    }
}
