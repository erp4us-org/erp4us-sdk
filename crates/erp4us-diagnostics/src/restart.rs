//! Restricted Diagnostics restart preview (OpenAPI 0.1.0).

use crate::{HeaderValue, MAX_RESPONSE_BYTES, Peer};
use erp4us_owner_http::hyper_transport::{
    Error as TransportError, JsonResponseError, check_no_store_json_response,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    fmt,
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const BODY_STATUSES: &[u16] = &[200, 400, 401, 403, 409, 410, 503];

/// One configured private Diagnostics peer and the current verified platform
/// caller's Authorization header. The owner checks `platform.service.restart`
/// on both calls. No tenant or organization context is sent.
#[derive(Clone, Copy)]
pub struct RestartClient<'a> {
    peer: &'a Peer,
    bearer: &'a HeaderValue,
}

impl<'a> RestartClient<'a> {
    pub fn new(peer: &'a Peer, bearer: &'a HeaderValue) -> Self {
        Self { peer, bearer }
    }

    /// Read the exact current snapshot for `manufacturing` in the configured
    /// deployment. The owner allocates a preview but does not change host state.
    pub async fn preview(&self, deployment_id: Uuid) -> Result<RestartPreview<'a>, RestartError> {
        if deployment_id.is_nil() {
            return Err(RestartError::InvalidRequest);
        }
        let target = Target {
            deployment_id,
            service_id: RestartService::Manufacturing,
        };
        let plan: Plan = self.post(Operation::Preview, json!(target)).await?;
        if plan.target != target || plan.preview_id.is_nil() || plan.snapshot.revision.is_nil() {
            return Err(RestartError::Response(JsonResponseError::InvalidResponse));
        }
        Ok(RestartPreview {
            client: *self,
            plan,
        })
    }

    async fn post<T: DeserializeOwned>(
        &self,
        operation: Operation,
        body: Value,
    ) -> Result<T, RestartError> {
        let reply = self
            .peer
            .post_authenticated(
                self.bearer,
                operation.path(),
                body,
                MAX_RESPONSE_BYTES,
                BODY_STATUSES,
            )
            .await
            .map_err(|error| {
                let error = match error {
                    TransportError::InvalidRequest => return RestartError::InvalidRequest,
                    TransportError::ResponseTooLarge => JsonResponseError::ResponseTooLarge,
                    error => JsonResponseError::Transport(error),
                };
                operation.response_error(error)
            })?;
        let status = reply.response.status;
        if status == 200 {
            return check_no_store_json_response(Ok(reply), MAX_RESPONSE_BYTES, &[200])
                .map_err(|error| operation.response_error(error));
        }
        if matches!(status, 401 | 403) && reply.response.body.is_empty() {
            reply
                .metadata
                .require_no_store()
                .map_err(|_| operation.response_error(JsonResponseError::InvalidResponse))?;
            return Err(if status == 401 {
                RestartError::Unauthenticated
            } else {
                RestartError::Forbidden
            });
        }
        let progress = check_no_store_json_response::<Progress>(
            Ok(reply),
            MAX_RESPONSE_BYTES,
            &[400, 403, 409, 410, 503],
        )
        .map_err(|error| operation.response_error(error))?;
        Err(operation.rejection(status, progress))
    }
}

/// The owner-issued plan to show the operator. Keep it with the original
/// peer and verified caller; discard it after sign-out or a change of caller.
/// A read-only runtime observation cannot be converted into a restart preview.
#[must_use]
pub struct RestartPreview<'a> {
    client: RestartClient<'a>,
    plan: Plan,
}

impl<'a> RestartPreview<'a> {
    /// Opaque reconciliation handle. Keep it in the trusted operator flow;
    /// don't put it in application logs.
    pub fn preview_id(&self) -> Uuid {
        self.plan.preview_id
    }

    pub fn deployment_id(&self) -> Uuid {
        self.plan.target.deployment_id
    }

    /// The only service supported by the owner contract is `manufacturing`.
    pub fn service_id(&self) -> RestartService {
        self.plan.target.service_id
    }

    pub fn snapshot(&self) -> RestartSnapshot {
        self.plan.snapshot
    }

    pub fn expires_at_unix_ms(&self) -> u64 {
        self.plan.expires_at_unix_ms
    }

    /// Call only after the operator explicitly confirms this exact displayed
    /// preview. This consumes the preview and sends no request.
    pub fn confirm(self) -> ConfirmedRestart<'a> {
        ConfirmedRestart(self)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RestartSnapshot {
    pub revision: Uuid,
    pub state: RestartState,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum RestartState {
    Running,
    Exited,
}

/// One explicit confirmation, bound to the exact preview and caller.
#[must_use]
pub struct ConfirmedRestart<'a>(RestartPreview<'a>);

impl ConfirmedRestart<'_> {
    /// Send one confirmation; success means the owner verified recovery.
    /// Use a clock synchronized with the owner for the local expiry check.
    /// After cancellation, `Uncertain`, or `RecoveryRequired`, reconcile
    /// using the original preview ID before considering any new preview.
    pub async fn execute(self) -> Result<(), RestartError> {
        let RestartPreview { client, plan } = self.0;
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| RestartError::InvalidClock)?
            .as_millis();
        if now_ms >= u128::from(plan.expires_at_unix_ms) {
            return Err(RestartError::Expired);
        }
        let progress: Progress = client
            .post(
                Operation::Execute,
                json!({
                    "preview_id": plan.preview_id,
                    "target": plan.target,
                    "confirm_restart": true,
                }),
            )
            .await?;
        match (progress.state, progress.reason) {
            (ProgressState::Restarted, Reason::RestartVerified) => Ok(()),
            _ => Err(RestartError::Uncertain(JsonResponseError::InvalidResponse)),
        }
    }
}

/// Redacted errors. `Response` means no execution was sent; `Uncertain`
/// means execution may have reached the owner. `RecoveryRequired` is a
/// verified owner outcome that calls for host reconciliation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum RestartError {
    InvalidRequest,
    InvalidClock,
    Unauthenticated,
    Forbidden,
    ConfirmationRequired,
    TargetDenied,
    /// Local expiry; no confirmation was sent.
    Expired,
    /// The owner reports the preview unknown or no longer usable (410).
    PreviewGone,
    StateChanged,
    HostUnavailable,
    OwnerUnavailable,
    RecoveryRequired,
    Response(JsonResponseError),
    Uncertain(JsonResponseError),
}

impl fmt::Display for RestartError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::InvalidRequest => "invalid Diagnostics restart request",
            Self::InvalidClock => "system clock precedes the Unix epoch",
            Self::Unauthenticated => "Diagnostics requires a verified caller",
            Self::Forbidden => "Diagnostics denied the platform restart grant",
            Self::ConfirmationRequired => "Diagnostics requires explicit confirmation",
            Self::TargetDenied => "Diagnostics denied the restart target",
            Self::Expired => "the restart preview expired before confirmation was sent",
            Self::PreviewGone => "Diagnostics no longer accepts the restart preview",
            Self::StateChanged => "the host state changed before execution",
            Self::HostUnavailable => "the host adapter could not offer a restart",
            Self::OwnerUnavailable => "Diagnostics could not offer a restart",
            Self::RecoveryRequired => "Diagnostics reports that restart recovery is required",
            Self::Response(error) => return write!(formatter, "Diagnostics restart: {error}"),
            Self::Uncertain(error) => {
                return write!(formatter, "restart outcome uncertain: {error}");
            }
        })
    }
}

impl std::error::Error for RestartError {}

#[derive(Clone, Copy)]
enum Operation {
    Preview,
    Execute,
}

impl Operation {
    fn path(self) -> &'static str {
        match self {
            Self::Preview => "/v1/admin/service-restarts:preview",
            Self::Execute => "/v1/admin/service-restarts:execute",
        }
    }

    fn response_error(self, error: JsonResponseError) -> RestartError {
        match (self, error) {
            (Self::Preview, _) | (_, JsonResponseError::Transport(TransportError::Connect)) => {
                RestartError::Response(error)
            }
            (Self::Execute, _) => RestartError::Uncertain(error),
        }
    }

    fn rejection(self, status: u16, progress: Progress) -> RestartError {
        use ProgressState::{NotStarted, RecoveryRequired};
        match (self, status, progress.state, progress.reason) {
            (_, 400, NotStarted, Reason::InvalidRequest) => RestartError::InvalidRequest,
            (Self::Execute, 400, NotStarted, Reason::ConfirmationRequired) => {
                RestartError::ConfirmationRequired
            }
            (_, 403, NotStarted, Reason::TargetDenied) => RestartError::TargetDenied,
            (Self::Execute, 409, NotStarted, Reason::StateChanged) => RestartError::StateChanged,
            (Self::Execute, 410, NotStarted, Reason::PreviewGone) => RestartError::PreviewGone,
            (_, 503, NotStarted, Reason::HostUnavailable) => RestartError::HostUnavailable,
            (_, 503, NotStarted, Reason::OwnerUnavailable) => RestartError::OwnerUnavailable,
            (_, 503, RecoveryRequired, Reason::RecoveryRequired) => RestartError::RecoveryRequired,
            _ => self.response_error(JsonResponseError::InvalidResponse),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    preview_id: Uuid,
    target: Target,
    snapshot: RestartSnapshot,
    expires_at_unix_ms: u64,
}

#[derive(Clone, Copy, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct Target {
    deployment_id: Uuid,
    service_id: RestartService,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum RestartService {
    Manufacturing,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Progress {
    state: ProgressState,
    reason: Reason,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ProgressState {
    NotStarted,
    Restarted,
    RecoveryRequired,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Reason {
    RestartVerified,
    RecoveryRequired,
    InvalidRequest,
    ConfirmationRequired,
    TargetDenied,
    PreviewGone,
    StateChanged,
    HostUnavailable,
    OwnerUnavailable,
}
