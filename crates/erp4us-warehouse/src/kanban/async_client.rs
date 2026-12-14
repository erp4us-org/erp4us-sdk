use super::{
    COMMIT_OR_REPLAY, EVIDENCE_BYTES, FulfillKanbanRequest, KanbanOutcome, KanbanPoint,
    KanbanRequest, KanbanRequestBrowse, PAGE_BYTES, REQUESTS, SetupKanbanPoint, SignalKanbanEmpty,
    point_path, request_path,
};
use crate::{
    AsyncClient, ClientError, LocationDetail, OwnerError, Page, Scope, StockCountPosition,
    StockWithCountSnapshot,
    client::{location_path, stock_path},
};
use erp4us_owner_http::{Method, Request, ResponseWithMetadata};
use std::future::Future;
use uuid::Uuid;

impl<T, F, E> AsyncClient<T>
where
    T: Fn(erp4us_owner_http::Scope, Request, usize) -> F,
    F: Future<Output = Result<ResponseWithMetadata, E>>,
{
    /// Read the current scoped point, including disabled points.
    pub async fn kanban_point(&self, point_id: Uuid) -> Result<KanbanPoint, ClientError<E>> {
        let (_, point): (_, KanbanPoint) = self
            .response_bounded(
                Method::Get,
                point_path(point_id)?,
                None::<&()>,
                &[200],
                EVIDENCE_BYTES,
            )
            .await?;
        checked(point.valid_for(point_id), point)
    }

    /// Send one setup attempt. If uncertain, read the point before another write.
    pub async fn setup_kanban_point(
        &self,
        point_id: Uuid,
        command: &SetupKanbanPoint,
    ) -> Result<KanbanPoint, ClientError<E>> {
        let path = point_path(point_id)?;
        command.validate()?;
        self.response_bounded(
            Method::Put,
            path,
            Some(command),
            &[command.expected_status()],
            EVIDENCE_BYTES,
        )
        .await
        .and_then(|(_, point)| checked(command.matches(point_id, &point), point))
        .map_err(uncertain)
    }

    /// Send one empty-container signal. Read the request on uncertainty; any
    /// deliberate replay uses the original command, actor and scope.
    pub async fn signal_kanban_empty(
        &self,
        command: &SignalKanbanEmpty,
    ) -> Result<KanbanOutcome<KanbanRequest>, ClientError<E>> {
        command.validate()?;
        self.response_bounded(
            Method::Post,
            REQUESTS.into(),
            Some(command),
            COMMIT_OR_REPLAY,
            EVIDENCE_BYTES,
        )
        .await
        .and_then(|(status, row)| {
            checked(
                command.matches(status, &row),
                KanbanOutcome::from_response(status, row),
            )
        })
        .map_err(uncertain)
    }

    /// Read one page. Continue with `Page::next` in the same scope.
    pub async fn kanban_requests(
        &self,
        browse: &KanbanRequestBrowse,
    ) -> Result<Page<KanbanRequest, KanbanRequestBrowse>, ClientError<E>> {
        let scope = self.transport.scope();
        let scope = Scope {
            tenant_id: scope.tenant_id,
            organization_id: scope.organization_id,
        };
        browse.check_scope(scope)?;
        let (_, wire) = self
            .response_bounded(
                Method::Get,
                REQUESTS.into(),
                Some(browse),
                &[200],
                PAGE_BYTES,
            )
            .await?;
        browse.page(wire, scope).ok_or(ClientError::InvalidResponse)
    }

    /// Read one request, including its movement reference after fulfillment.
    pub async fn kanban_request(&self, request_id: Uuid) -> Result<KanbanRequest, ClientError<E>> {
        let (_, row): (_, KanbanRequest) = self
            .response_bounded(
                Method::Get,
                request_path(request_id)?,
                None::<&()>,
                &[200],
                EVIDENCE_BYTES,
            )
            .await?;
        checked(row.valid_for(request_id), row)
    }

    /// Send one fulfillment attempt with the reviewed snapshots. Read the
    /// request on uncertainty; any deliberate replay keeps both snapshots,
    /// the request ID, actor and scope.
    pub async fn fulfill_kanban_request(
        &self,
        request_id: Uuid,
        command: &FulfillKanbanRequest,
    ) -> Result<KanbanOutcome<KanbanRequest>, ClientError<E>> {
        let path = format!("{}/fulfillment", request_path(request_id)?);
        self.response_bounded(
            Method::Put,
            path,
            Some(command),
            COMMIT_OR_REPLAY,
            EVIDENCE_BYTES,
        )
        .await
        .and_then(|(status, row)| {
            checked(
                command.matches(request_id, &row),
                KanbanOutcome::from_response(status, row),
            )
        })
        .map_err(uncertain)
    }

    /// Read one direct bin's stock and available revision evidence under the
    /// warehouse stock read grant. An absent snapshot is not a stock reading.
    pub async fn stock_for_count(
        &self,
        warehouse_id: Uuid,
        position: &StockCountPosition,
    ) -> Result<StockWithCountSnapshot, ClientError<E>> {
        position.validate()?;
        let (_, evidence): (_, StockWithCountSnapshot) = self
            .response_bounded(
                Method::Get,
                stock_path(warehouse_id)?,
                Some(position),
                &[200],
                EVIDENCE_BYTES,
            )
            .await?;
        checked(evidence.valid_for(warehouse_id, position), evidence)
    }

    /// Read the layout revision of a location, including an empty destination.
    /// This uses the separate warehouse layout read grant.
    pub async fn location(
        &self,
        warehouse_id: Uuid,
        location_id: Uuid,
    ) -> Result<LocationDetail, ClientError<E>> {
        let (_, row): (_, LocationDetail) = self
            .response_bounded(
                Method::Get,
                location_path(warehouse_id, location_id)?,
                None::<&()>,
                &[200],
                EVIDENCE_BYTES,
            )
            .await?;
        checked(row.valid_for(location_id), row)
    }
}

fn checked<R, E>(valid: bool, value: R) -> Result<R, ClientError<E>> {
    valid.then_some(value).ok_or(ClientError::InvalidResponse)
}

fn uncertain<E>(error: ClientError<E>) -> ClientError<E> {
    match error {
        ClientError::Transport(_)
        | ClientError::Owner(OwnerError::Unavailable | OwnerError::UnexpectedStatus(_))
        | ClientError::ResponseMetadata(_)
        | ClientError::InvalidResponse => ClientError::KanbanOutcomeUnknown(Box::new(error)),
        _ => error,
    }
}
