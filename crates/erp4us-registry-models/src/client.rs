use crate::{HeaderValue, Peer, Scope, Status, TransportError};
use erp4us_owner_http::{DecodeError, Method, Request};
use std::fmt;

// Registry may repeat strings from its 16 KiB workspace file in four profiles.
const STATUS_MAX_BYTES: usize = 128 * 1024;

/// A scoped status reader for an operator-configured, private Registry peer.
///
/// Supply the original verified caller's Authorization header and selected
/// scope. Registry independently verifies the identity and the scoped
/// `registry.workspace-model.admin` grant on each read.
pub struct Client<'a> {
    peer: &'a Peer,
    bearer: &'a HeaderValue,
    scope: Scope,
}

impl<'a> Client<'a> {
    pub fn new(peer: &'a Peer, bearer: &'a HeaderValue, scope: Scope) -> Self {
        Self {
            peer,
            bearer,
            scope,
        }
    }

    /// Read effective model configuration and the owner's budget snapshot.
    pub async fn status(&self) -> Result<Status, Error> {
        let request = Request {
            method: Method::Get,
            path: "/v1/admin/workspace-models".into(),
            query: None,
            body: None,
        };
        let reply = self
            .peer
            .send(self.bearer, self.scope, request, STATUS_MAX_BYTES, &[200])
            .await
            .map_err(|error| match error {
                TransportError::ResponseTooLarge => Error::ResponseTooLarge,
                error => Error::Transport(error),
            })?;
        match reply.response.status {
            200 => {}
            400 => return Err(Error::InvalidScope),
            401 => return Err(Error::Unauthorized),
            403 => return Err(Error::Forbidden),
            503 => return Err(Error::Unavailable),
            status => return Err(Error::UnexpectedStatus(status)),
        }
        reply
            .metadata
            .require_json()
            .and_then(|()| reply.metadata.require_no_store())
            .map_err(|_| Error::InvalidResponse)?;
        reply
            .response
            .decode_bounded(STATUS_MAX_BYTES)
            .map_err(|error| match error {
                DecodeError::TooLarge => Error::ResponseTooLarge,
                DecodeError::InvalidPayload => Error::InvalidResponse,
            })
    }
}

/// A redacted error; never includes peer, bearer, headers or response data.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    Transport(TransportError),
    InvalidScope,
    Unauthorized,
    Forbidden,
    Unavailable,
    UnexpectedStatus(u16),
    ResponseTooLarge,
    InvalidResponse,
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Transport(error) => return error.fmt(formatter),
            Self::InvalidScope => "Registry rejected the selected scope",
            Self::Unauthorized => "Registry requires valid authentication",
            Self::Forbidden => "Registry denied the workspace model status read",
            Self::Unavailable => "Registry workspace model status is unavailable",
            Self::UnexpectedStatus(status) => {
                return write!(formatter, "unexpected Registry HTTP status {status}");
            }
            Self::ResponseTooLarge => "Registry status exceeds the response byte limit",
            Self::InvalidResponse => "invalid Registry workspace model status response",
        })
    }
}

impl std::error::Error for Error {}
