use crate::{HeaderValue, Peer, TransportError, VerifiedSession};
use erp4us_owner_http::DecodeError;
use std::fmt;

/// Maximum collected JSON response size for a successful session read.
pub const MAX_RESPONSE_BYTES: usize = 1024 * 1024;

/// Session reader for a trusted, operator-configured Master Data peer.
///
/// The client stores neither credentials nor session data. Use the current
/// caller's Authorization header for each read and discard previous session
/// data when changing accounts or when a read fails.
pub struct Client<'a> {
    peer: &'a Peer,
}

impl<'a> Client<'a> {
    pub fn new(peer: &'a Peer) -> Self {
        Self { peer }
    }

    /// Let Master Data verify this bearer and return its associated session.
    pub async fn read(&self, bearer: &HeaderValue) -> Result<VerifiedSession, Error> {
        let reply = self
            .peer
            .get_authenticated(bearer, "/v1/session", MAX_RESPONSE_BYTES, &[200])
            .await
            .map_err(|error| match error {
                TransportError::ResponseTooLarge => Error::ResponseTooLarge,
                error => Error::Transport(error),
            })?;
        match reply.response.status {
            200 => {}
            401 => return Err(Error::Unauthenticated),
            403 => return Err(Error::Forbidden),
            500..=599 => return Err(Error::Unavailable),
            status => return Err(Error::UnexpectedStatus(status)),
        }
        reply
            .metadata
            .require_json()
            .and_then(|()| reply.metadata.require_no_store())
            .map_err(|_| Error::InvalidResponse)?;
        reply
            .response
            .decode_bounded(MAX_RESPONSE_BYTES)
            .map_err(|error| match error {
                DecodeError::TooLarge => Error::ResponseTooLarge,
                DecodeError::InvalidPayload => Error::InvalidResponse,
            })
    }
}

/// Redacted errors without the bearer, peer, response headers, body or labels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    Transport(TransportError),
    Unauthenticated,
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
            Self::Unauthenticated => "Master Data requires valid session authentication",
            Self::Forbidden => "Master Data denied the session read",
            Self::Unavailable => "Master Data session is unavailable",
            Self::UnexpectedStatus(status) => {
                return write!(
                    formatter,
                    "unexpected Master Data session HTTP status {status}"
                );
            }
            Self::ResponseTooLarge => "Master Data session exceeds the response byte limit",
            Self::InvalidResponse => "invalid Master Data session response",
        })
    }
}

impl std::error::Error for Error {}
