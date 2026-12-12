//! Transport-independent primitives for scoped owner HTTP calls.

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{fmt, marker::PhantomData};
use uuid::Uuid;

/// Scope selectors. Only the owner can verify the caller's identity and grants.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Scope {
    pub tenant_id: Uuid,
    pub organization_id: Uuid,
}

impl Scope {
    pub fn headers(self) -> [(&'static str, String); 2] {
        [
            ("X-Erp4us-Tenant", self.tenant_id.to_string()),
            ("X-Erp4us-Organization", self.organization_id.to_string()),
        ]
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Method {
    Get,
    Post,
    Put,
}

/// Relative owner path and unencoded query or JSON body. The method parameter
/// allows an owner to expose only the methods supported by its legacy adapter.
#[derive(Serialize)]
pub struct Request<M = Method> {
    pub method: M,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<Value>,
}

impl<M: fmt::Debug> fmt::Debug for Request<M> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Request")
            .field("method", &self.method)
            .finish_non_exhaustive()
    }
}

impl Request {
    /// Encode a GET query or a write body. The adapter URL-encodes the query once.
    pub fn encode(
        method: Method,
        path: String,
        payload: Option<&impl Serialize>,
    ) -> Result<Self, PayloadError> {
        let payload = payload
            .map(serde_json::to_value)
            .transpose()
            .map_err(|_| PayloadError)?;
        let (query, body) = if method == Method::Get {
            (payload, None)
        } else {
            (None, payload)
        };
        Ok(Self {
            method,
            path,
            query,
            body,
        })
    }
}

impl<M> Request<M> {
    pub fn with_method<N>(self, method: N) -> Request<N> {
        Request {
            method,
            path: self.path,
            query: self.query,
            body: self.body,
        }
    }
}

pub struct Response {
    pub status: u16,
    pub location: Option<String>,
    pub body: Vec<u8>,
}

impl fmt::Debug for Response {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Response")
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

impl Response {
    pub fn decode<T: DeserializeOwned>(&self) -> Result<T, PayloadError> {
        serde_json::from_slice(&self.body).map_err(|_| PayloadError)
    }

    /// Check the collected body before parsing. The adapter must also cap
    /// bytes during collection (including after any decompression).
    pub fn decode_bounded<T: DeserializeOwned>(&self, max_bytes: usize) -> Result<T, DecodeError> {
        if self.body.len() > max_bytes {
            return Err(DecodeError::TooLarge);
        }
        self.decode().map_err(|_| DecodeError::InvalidPayload)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DecodeError {
    TooLarge,
    InvalidPayload,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::TooLarge => "owner HTTP response exceeds the byte limit",
            Self::InvalidPayload => "invalid owner HTTP payload",
        })
    }
}

impl std::error::Error for DecodeError {}

/// A JSON codec failure with no payload or underlying diagnostic attached.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PayloadError;

impl fmt::Display for PayloadError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("invalid owner HTTP payload")
    }
}

impl std::error::Error for PayloadError {}

pub enum ExchangeError<E> {
    Transport(E),
    Status(u16),
}

impl<E> fmt::Display for ExchangeError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(_) => formatter.write_str("owner transport failed"),
            Self::Status(status) => write!(formatter, "unexpected owner HTTP status {status}"),
        }
    }
}

impl<E> fmt::Debug for ExchangeError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, formatter)
    }
}

impl<E> std::error::Error for ExchangeError<E> {}

/// Invoke the adapter once and check the operation's exact success statuses
/// before decoding. The caller maps other statuses according to the owner.
pub fn exchange<E>(
    send: impl FnOnce() -> Result<Response, E>,
    expected: &[u16],
) -> Result<Response, ExchangeError<E>> {
    exchange_with(send, |response| response.status, expected)
}

/// Like [`exchange`], preserving owner-specific response metadata.
pub fn exchange_with<R, E>(
    send: impl FnOnce() -> Result<R, E>,
    status: impl FnOnce(&R) -> u16,
    expected: &[u16],
) -> Result<R, ExchangeError<E>> {
    let response = send().map_err(ExchangeError::Transport)?;
    let status = status(&response);
    if !expected.contains(&status) {
        return Err(ExchangeError::Status(status));
    }
    Ok(response)
}

/// One caller-supplied adapter bound to one scope, reusable across owner clients.
///
/// The adapter selects trusted owner endpoints, supplies verified identity and
/// sends the scope headers once. It must use bounded deadlines, avoid redirects
/// and caching, and never retry writes automatically. A transport failure does
/// not establish whether the write committed.
pub struct ScopedTransport<T, R = Request> {
    scope: Scope,
    send: T,
    request: PhantomData<fn(R)>,
}

impl<T, E> ScopedTransport<T>
where
    T: FnMut(Scope, Request) -> Result<Response, E>,
{
    pub fn new(scope: Scope, send: T) -> Self {
        Self::with_requests(scope, send)
    }
}

impl<T, R> ScopedTransport<T, R> {
    /// Use an owner-specific request type when the operation needs metadata
    /// beyond the plain HTTP request.
    pub fn with_requests<O, E>(scope: Scope, send: T) -> Self
    where
        T: FnMut(Scope, R) -> Result<O, E>,
    {
        Self {
            scope,
            send,
            request: PhantomData,
        }
    }

    pub fn scope(&self) -> Scope {
        self.scope
    }

    pub fn send<O, E>(&mut self, request: R) -> Result<O, E>
    where
        T: FnMut(Scope, R) -> Result<O, E>,
    {
        (self.send)(self.scope, request)
    }
}
