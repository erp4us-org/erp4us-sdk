use crate::{PurchaseReceiptSource, Request, Response, Scope, ScopedTransport};
use erp4us_owner_http::DecodeError;
use serde::de::DeserializeOwned;
use std::fmt;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum OwnerError {
    MalformedRequest,
    Unauthorized,
    Forbidden,
    NotFound,
    Unavailable,
    UnexpectedStatus(u16),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ReadError {
    InvalidInput,
    ScopeMismatch,
    Owner(OwnerError),
    InvalidResponse,
    ResponseTooLarge,
}

impl fmt::Display for ReadError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Procurement read: {self:?}")
    }
}

impl std::error::Error for ReadError {}

#[non_exhaustive]
pub enum Error<E> {
    Read(ReadError),
    Transport(E),
}

impl<E> From<ReadError> for Error<E> {
    fn from(error: ReadError) -> Self {
        Self::Read(error)
    }
}

impl<E> fmt::Display for Error<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(error) => error.fmt(formatter),
            Self::Transport(_) => formatter.write_str("Procurement transport failed"),
        }
    }
}

impl<E> fmt::Debug for Error<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, formatter)
    }
}

impl<E> std::error::Error for Error<E> {}

/// The adapter must use a configured trusted Procurement endpoint, supply
/// the same verified caller and both scope headers, and encode queries once.
/// Set a total exchange deadline and cap bytes during collection. Avoid
/// redirects, caching and automatic retries. Scope selectors grant no access.
pub struct Client<T> {
    transport: ScopedTransport<T>,
}

impl<T, E> Client<T>
where
    T: FnMut(Scope, Request) -> Result<Response, E>,
{
    pub fn new(scope: Scope, send: T) -> Self {
        Self::with_transport(ScopedTransport::new(scope, send))
    }

    pub fn with_transport(transport: ScopedTransport<T>) -> Self {
        Self { transport }
    }

    pub fn receipt_source(&mut self, plan_id: Uuid) -> Result<PurchaseReceiptSource, Error<E>> {
        let response = self.send(PurchaseReceiptSource::request(plan_id)?)?;
        Ok(PurchaseReceiptSource::decode(plan_id, &response)?)
    }

    fn send(&mut self, request: Request) -> Result<Response, Error<E>> {
        let scope = self.transport.scope();
        if scope.tenant_id.is_nil() || scope.organization_id.is_nil() {
            return Err(ReadError::InvalidInput.into());
        }
        self.transport.send(request).map_err(Error::Transport)
    }
}

pub(crate) fn decode<T: DeserializeOwned>(
    response: &Response,
    max_bytes: usize,
) -> Result<T, ReadError> {
    if response.status != 200 {
        return Err(ReadError::Owner(match response.status {
            400 => OwnerError::MalformedRequest,
            401 => OwnerError::Unauthorized,
            403 => OwnerError::Forbidden,
            404 => OwnerError::NotFound,
            503 => OwnerError::Unavailable,
            status => OwnerError::UnexpectedStatus(status),
        }));
    }
    response
        .decode_bounded(max_bytes)
        .map_err(|error| match error {
            DecodeError::TooLarge => ReadError::ResponseTooLarge,
            DecodeError::InvalidPayload => ReadError::InvalidResponse,
        })
}
