//! A single HTTP/1 exchange on a trusted internal plaintext connection.

use crate::{Method, Request, Response, ResponseMetadata, ResponseWithMetadata, Scope};
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::{
    Method as HttpMethod, Request as HttpRequest, Uri,
    body::Bytes,
    client::conn::http1,
    header::{self, HeaderValue},
    http::uri::Authority,
};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use std::{fmt, time::Duration};
use tokio::{net::TcpStream, task::JoinSet, time::timeout};

/// One operator-configured owner, with a fixed TCP destination and Host header.
///
/// Only construct this from trusted configuration, on a private transport
/// boundary where plaintext HTTP is appropriate. There is no TLS, proxy
/// selection, redirect following, caching, connection pooling or retry.
pub struct Peer {
    address: (String, u16),
    host: HeaderValue,
    deadline: Duration,
}

impl Peer {
    /// `address` is a host with an explicit nonzero port; `host` is the HTTP
    /// authority to send, with an optional port. Neither accepts a URL.
    pub fn new(address: &str, host: &str, deadline: Duration) -> Result<Self, Error> {
        let address = authority(address)?;
        let port = address.port_u16().ok_or(Error::InvalidPeer)?;
        authority(host)?;
        if deadline.is_zero() {
            return Err(Error::InvalidPeer);
        }
        Ok(Self {
            address: (address.host().trim_matches(['[', ']']).to_owned(), port),
            host: HeaderValue::from_str(host).map_err(|_| Error::InvalidPeer)?,
            deadline,
        })
    }

    /// Forward the original Authorization value after the caller has verified
    /// the bearer and selected its authorized scope. The owner still verifies
    /// its own grants. Pass an owner-generated request, never a browser target.
    ///
    /// GET accepts an optional flat object of unencoded string, number or
    /// boolean query values. POST sends a JSON body. Paths are already encoded
    /// origin-form paths without a query or fragment. Other shapes are rejected.
    ///
    /// Collect a body only for the operation's `body_statuses` and reject
    /// selected bodies exceeding `max_response_bytes`. Other statuses return
    /// immediately with an empty body. Only initial Content-Type and
    /// Cache-Control values are retained; Location is never exposed.
    pub async fn send(
        &self,
        bearer: &HeaderValue,
        scope: Scope,
        request: Request,
        max_response_bytes: usize,
        body_statuses: &[u16],
    ) -> Result<ResponseWithMetadata, Error> {
        timeout(self.deadline, async {
            let request = self.request(bearer, scope, request)?;
            let socket = TcpStream::connect((self.address.0.as_str(), self.address.1))
                .await
                .map_err(|_| Error::Connect)?;
            exchange(socket, request, max_response_bytes, body_statuses).await
        })
        .await
        .map_err(|_| Error::Timeout)?
    }

    fn request(
        &self,
        bearer: &HeaderValue,
        scope: Scope,
        request: Request,
    ) -> Result<HttpRequest<Full<Bytes>>, Error> {
        let (scheme, token) = bearer
            .to_str()
            .ok()
            .and_then(|value| value.split_once(' '))
            .ok_or(Error::InvalidRequest)?;
        if !scheme.eq_ignore_ascii_case("bearer")
            || token.is_empty()
            || token.contains(' ')
            || scope.tenant_id.is_nil()
            || scope.organization_id.is_nil()
        {
            return Err(Error::InvalidRequest);
        }
        let mut bearer = bearer.clone();
        bearer.set_sensitive(true);
        if request.method != Method::Get && request.query.is_some() {
            return Err(Error::InvalidRequest);
        }
        let target = request_target(request.path, request.query)?;
        let mut wire = HttpRequest::builder()
            .uri(target)
            .header(header::HOST, self.host.clone())
            .header(header::CONNECTION, "close")
            .header(header::AUTHORIZATION, bearer);
        for (name, value) in scope.headers() {
            wire = wire.header(name, value);
        }
        let body = match (request.method, request.body) {
            (Method::Get, None) => {
                wire = wire
                    .method(HttpMethod::GET)
                    .header(header::ACCEPT, "application/json");
                Bytes::new()
            }
            (Method::Post, Some(body)) => {
                wire = wire
                    .method(HttpMethod::POST)
                    .header(header::CONTENT_TYPE, "application/json");
                serde_json::to_vec(&body)
                    .map_err(|_| Error::InvalidRequest)?
                    .into()
            }
            _ => return Err(Error::InvalidRequest),
        };
        wire.body(Full::new(body))
            .map_err(|_| Error::InvalidRequest)
    }
}

fn authority(value: &str) -> Result<Authority, Error> {
    let authority: Authority = value.parse().map_err(|_| Error::InvalidPeer)?;
    let host = authority.host();
    if host.is_empty()
        || value.contains('@')
        || (host.len() != value.len() && !authority.port_u16().is_some_and(|port| port > 0))
    {
        return Err(Error::InvalidPeer);
    }
    Ok(authority)
}

fn request_target(mut path: String, query: Option<Value>) -> Result<Uri, Error> {
    if !path.starts_with('/') || path.starts_with("//") || path.contains(['?', '#', '\\']) {
        return Err(Error::InvalidRequest);
    }
    if let Some(query) = query {
        let Value::Object(parameters) = query else {
            return Err(Error::InvalidRequest);
        };
        let mut encoded = form_urlencoded::Serializer::new(String::new());
        for (key, value) in parameters {
            let value = match value {
                Value::String(value) => value,
                Value::Number(value) => value.to_string(),
                Value::Bool(value) => value.to_string(),
                _ => return Err(Error::InvalidRequest),
            };
            encoded.append_pair(&key, &value);
        }
        let encoded = encoded.finish();
        if !encoded.is_empty() {
            path.push('?');
            path.push_str(&encoded);
        }
    }
    path.parse().map_err(|_| Error::InvalidRequest)
}

async fn exchange(
    socket: TcpStream,
    request: HttpRequest<Full<Bytes>>,
    max_response_bytes: usize,
    body_statuses: &[u16],
) -> Result<ResponseWithMetadata, Error> {
    let (mut client, connection) = http1::handshake(TokioIo::new(socket))
        .await
        .map_err(|_| Error::Exchange)?;
    // Dropping the exchange on any exit aborts the HTTP driver.
    let mut connection_task = JoinSet::new();
    connection_task.spawn(connection);
    let (parts, body) = client
        .send_request(request)
        .await
        .map_err(|_| Error::Exchange)?
        .into_parts();
    let status = parts.status.as_u16();
    let values = |name| {
        parts
            .headers
            .get_all(name)
            .iter()
            .map(|value| value.as_bytes().to_vec())
            .collect()
    };
    let body = if body_statuses.contains(&status) {
        Limited::new(body, max_response_bytes)
            .collect()
            .await
            .map_err(|error| {
                if error.is::<LengthLimitError>() {
                    Error::ResponseTooLarge
                } else {
                    Error::Exchange
                }
            })?
            .to_bytes()
            .to_vec()
    } else {
        Vec::new()
    };
    Ok(ResponseWithMetadata {
        response: Response {
            status,
            location: None,
            body,
        },
        metadata: ResponseMetadata {
            content_type: values(header::CONTENT_TYPE),
            cache_control: values(header::CACHE_CONTROL),
        },
    })
}

/// Transport failures without peer, credentials, request or response data.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    InvalidPeer,
    InvalidRequest,
    Connect,
    Exchange,
    ResponseTooLarge,
    Timeout,
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::InvalidPeer => "invalid owner HTTP peer configuration",
            Self::InvalidRequest => "invalid owner HTTP request",
            Self::Connect => "could not connect to owner HTTP peer",
            Self::Exchange => "owner HTTP exchange failed",
            Self::ResponseTooLarge => "owner HTTP response exceeds the byte limit",
            Self::Timeout => "owner HTTP exchange timed out",
        })
    }
}

impl std::error::Error for Error {}
