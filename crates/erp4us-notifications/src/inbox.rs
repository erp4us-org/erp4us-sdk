//! Registry Workspace Notifications HTTP v1, using a private owner HTTP peer.

mod types;

pub use erp4us_owner_http::{
    Scope,
    hyper_transport::{Error as TransportError, HeaderValue, Peer},
};
pub use types::{Code, Count, Cursor, Evidence, Notification, Page, Parameters, PersonalState};

use erp4us_owner_http::{DecodeError, Method, Request, Response};
use serde::Serialize;
use serde_json::json;
use thiserror::Error;
use uuid::Uuid;

const INBOX: &str = "/v1/workspace/notifications";
const PAGE_MAX_BYTES: usize = 64 * 1024;
const COUNT_MAX_BYTES: usize = 1024;
const MAX_PAGE_SIZE: u8 = 50;

/// Registry verifies the original caller's bearer and both grants on every call.
/// The selected tenant and organization are selectors, and no actor is sent in
/// the payload. Create a new client and discard old cursors when switching scope.
pub struct Client<'a> {
    registry: &'a Peer,
    bearer: &'a HeaderValue,
    scope: Scope,
}

impl<'a> Client<'a> {
    pub fn new(registry: &'a Peer, verified_bearer: &'a HeaderValue, scope: Scope) -> Self {
        Self {
            registry,
            bearer: verified_bearer,
            scope,
        }
    }

    /// Read one live page of retained alerts. Registry's default limit is 25.
    /// Continue with the returned cursor using the same scope and caller.
    pub async fn list(&self, limit: u8, cursor: Option<&Cursor>) -> Result<Page, Error> {
        if !(1..=MAX_PAGE_SIZE).contains(&limit) {
            return Err(Error::InvalidLimit);
        }
        let query = match cursor {
            Some(cursor) => json!({ "limit": limit, "cursor": cursor.as_str() }),
            None => json!({ "limit": limit }),
        };
        let request = Request {
            method: Method::Get,
            path: INBOX.into(),
            query: Some(query),
            body: None,
        };
        let response = self.send(request, 200, PAGE_MAX_BYTES).await?;
        let page: Page = response.decode_bounded(PAGE_MAX_BYTES)?;
        if page.items.len() > usize::from(limit) {
            return Err(Error::InvalidResponse);
        }
        Ok(page)
    }

    /// Read counts for the newest retained alerts, preserving truncation.
    pub async fn count(&self) -> Result<Count, Error> {
        let request = Request {
            method: Method::Get,
            path: format!("{INBOX}/count"),
            query: None,
            body: None,
        };
        let response = self.send(request, 200, COUNT_MAX_BYTES).await?;
        Ok(response.decode_bounded(COUNT_MAX_BYTES)?)
    }

    /// Mark a retained notification read for the verified caller. An existing
    /// acknowledgment remains in place.
    pub async fn mark_read(&self, id: Uuid) -> Result<(), Error> {
        self.advance(id, Advance::Read).await
    }

    /// Acknowledge a retained notification for the verified caller. This implies
    /// read and leaves the Inventory shortage and its evidence unchanged.
    pub async fn acknowledge(&self, id: Uuid) -> Result<(), Error> {
        self.advance(id, Advance::Acknowledged).await
    }

    async fn advance(&self, id: Uuid, state: Advance) -> Result<(), Error> {
        if id.is_nil() {
            return Err(Error::InvalidId);
        }
        let request = Request {
            method: Method::Put,
            path: format!("{INBOX}/{id}/state"),
            query: None,
            body: Some(json!({ "state": state })),
        };
        self.send(request, 204, 0).await?;
        Ok(())
    }

    async fn send(&self, request: Request, expected: u16, max: usize) -> Result<Response, Error> {
        let body_statuses: &[u16] = if expected == 200 { &[200] } else { &[] };
        let reply = self
            .registry
            .send(self.bearer, self.scope, request, max, body_statuses)
            .await
            .map_err(|error| match error {
                TransportError::ResponseTooLarge => Error::ResponseTooLarge,
                error => Error::Transport(error),
            })?;
        match reply.response.status {
            200 if expected == 200 => {
                reply
                    .metadata
                    .require_json()
                    .and_then(|()| reply.metadata.require_no_store())
                    .map_err(|_| Error::InvalidResponse)?;
            }
            204 if expected == 204 => {}
            400 => return Err(Error::InvalidRequest),
            401 => return Err(Error::Unauthorized),
            403 => return Err(Error::Forbidden),
            404 if expected == 204 => return Err(Error::NotFound),
            408 if expected == 204 => return Err(Error::RequestTimeout),
            413 if expected == 204 => return Err(Error::RequestTooLarge),
            415 if expected == 204 => return Err(Error::UnsupportedMediaType),
            422 if expected == 204 => return Err(Error::RejectedState),
            429 => return Err(Error::Busy),
            503 => return Err(Error::Unavailable),
            status => return Err(Error::UnexpectedStatus(status)),
        }
        Ok(reply.response)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Advance {
    Read,
    Acknowledged,
}

/// Redacted errors. No request values, credentials or response data are exposed.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[non_exhaustive]
pub enum Error {
    #[error("inbox page limit must be between 1 and 50")]
    InvalidLimit,
    #[error("invalid notification ID")]
    InvalidId,
    #[error("inbox cursor must contain 1 to 64 bytes")]
    InvalidCursor,
    #[error(transparent)]
    Transport(TransportError),
    #[error("Registry rejected the inbox request")]
    InvalidRequest,
    #[error("Registry requires valid authentication")]
    Unauthorized,
    #[error("Registry denied access to the inbox in the selected scope")]
    Forbidden,
    #[error("notification is not retained in the verified scope")]
    NotFound,
    #[error("Registry timed out reading the state request")]
    RequestTimeout,
    #[error("Registry rejected the size of the state request")]
    RequestTooLarge,
    #[error("Registry rejected the state request media type")]
    UnsupportedMediaType,
    #[error("Registry rejected the state request body")]
    RejectedState,
    #[error("Registry inbox is busy")]
    Busy,
    /// Registry's 503 also covers a disabled or catching-up inbox. The wire
    /// response cannot distinguish these causes.
    #[error("Registry inbox is unavailable")]
    Unavailable,
    #[error("unexpected Registry inbox HTTP status {0}")]
    UnexpectedStatus(u16),
    #[error("Registry inbox response exceeds its byte limit")]
    ResponseTooLarge,
    #[error("invalid Registry inbox response")]
    InvalidResponse,
}

impl From<DecodeError> for Error {
    fn from(error: DecodeError) -> Self {
        match error {
            DecodeError::TooLarge => Self::ResponseTooLarge,
            DecodeError::InvalidPayload => Self::InvalidResponse,
        }
    }
}
