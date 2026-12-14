//! A single HTTP/1 exchange on a trusted internal plaintext connection.

use crate::{
    DecodeError, ExchangeError, Method, Request, Response, ResponseMetadata, ResponseWithMetadata,
    Scope, ScopedMethod, check_exchange,
};
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::{
    Method as HttpMethod, Request as HttpRequest, Uri,
    body::Body,
    client::conn::http1,
    header::{HeaderMap, HeaderName},
    http::uri::Authority,
};
use hyper_util::rt::TokioIo;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::{fmt, time::Duration};
use tokio::{net::TcpStream, task::JoinSet, time::timeout};

pub use hyper::body::Bytes;
pub use hyper::header::{self, HeaderValue};

/// An owner-generated request for an endpoint that needs explicit body framing.
/// Like [`Request`], `path` is an origin-form path and `query` is unencoded.
pub struct BoundedRequest<M = Method> {
    pub method: M,
    pub path: String,
    pub query: Option<Value>,
    pub body: RequestBody,
}

pub enum RequestBody {
    Empty,
    Json(Value),
    /// Exact bytes; callers must enforce the owner's upload size limit.
    Binary {
        content_type: &'static str,
        bytes: Bytes,
    },
}

/// Bounded response and initial headers. Neither header values nor body bytes
/// are logged by `Debug`.
#[derive(Debug)]
pub struct BoundedResponse {
    pub message: ResponseWithMetadata,
    headers: InitialHeaders,
}

struct InitialHeaders(HeaderMap);

impl fmt::Debug for InitialHeaders {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("InitialHeaders { .. }")
    }
}

impl BoundedResponse {
    /// Initial values in wire order, keeping repeated headers distinct.
    pub fn header_values(&self, name: HeaderName) -> impl Iterator<Item = &[u8]> {
        self.headers
            .0
            .get_all(name)
            .into_iter()
            .map(HeaderValue::as_bytes)
    }
}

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
    /// boolean query values. POST and PUT require a JSON body. Paths are already
    /// encoded origin-form paths without a query or fragment. Other shapes are rejected.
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
        if request.method == Method::Post && request.body.is_none() {
            return Err(Error::InvalidRequest);
        }
        let method = request.method.into();
        self.send_request(
            bearer,
            Some(scope),
            request.with_method(method),
            max_response_bytes,
            body_statuses,
        )
        .await
    }

    /// Use the same bounded exchange for owner routes that also use PATCH
    /// (JSON), DELETE (query only), or bodyless POST.
    pub async fn send_scoped(
        &self,
        bearer: &HeaderValue,
        scope: Scope,
        request: Request<ScopedMethod>,
        max_response_bytes: usize,
        body_statuses: &[u16],
    ) -> Result<ResponseWithMetadata, Error> {
        self.send_request(
            bearer,
            Some(scope),
            request,
            max_response_bytes,
            body_statuses,
        )
        .await
    }

    /// Use the same single exchange, deadline and response limit as [`Self::send`].
    /// In addition to JSON, accepts an empty POST or a binary PUT, and makes
    /// initial headers available for owner-specific validation. Trailer headers
    /// cannot supply or override evidence.
    pub async fn send_bounded(
        &self,
        bearer: &HeaderValue,
        scope: Scope,
        request: BoundedRequest,
        max_response_bytes: usize,
        body_statuses: &[u16],
    ) -> Result<BoundedResponse, Error> {
        self.exchange_request(
            || self.bounded_request(bearer, Some(scope), request),
            max_response_bytes,
            body_statuses,
        )
        .await
    }

    /// Read a caller-bound owner endpoint, such as a verified session, which
    /// authenticates the bearer without scope selectors. This sends only a GET
    /// with no query or body. Use an owner-defined path, never a browser target.
    /// The same deadline, response limits and status handling as [`Self::send`] apply.
    pub async fn get_authenticated(
        &self,
        bearer: &HeaderValue,
        path: &str,
        max_response_bytes: usize,
        body_statuses: &[u16],
    ) -> Result<ResponseWithMetadata, Error> {
        self.get_authenticated_with_query(bearer, path, None, max_response_bytes, body_statuses)
            .await
    }

    /// Read a platform or caller-bound owner endpoint that defines query parameters
    /// but accepts no tenant or organization selectors. See [`Self::send`] for
    /// the allowed query shape and [`Self::get_authenticated`] for the trust boundary.
    pub async fn get_authenticated_with_query(
        &self,
        bearer: &HeaderValue,
        path: &str,
        query: Option<Value>,
        max_response_bytes: usize,
        body_statuses: &[u16],
    ) -> Result<ResponseWithMetadata, Error> {
        self.send_request(
            bearer,
            None,
            Request {
                method: ScopedMethod::Get,
                path: path.into(),
                query,
                body: None,
            },
            max_response_bytes,
            body_statuses,
        )
        .await
    }

    /// Send one JSON POST to a platform or caller-bound owner endpoint.
    /// Use a fixed owner-defined path and the original verified caller bearer.
    /// No query, tenant or organization selectors are sent. The same deadline,
    /// response limits and status handling as [`Self::send`] apply.
    pub async fn post_authenticated(
        &self,
        bearer: &HeaderValue,
        path: &str,
        body: Value,
        max_response_bytes: usize,
        body_statuses: &[u16],
    ) -> Result<ResponseWithMetadata, Error> {
        self.send_request(
            bearer,
            None,
            Request {
                method: ScopedMethod::Post,
                path: path.into(),
                query: None,
                body: Some(body),
            },
            max_response_bytes,
            body_statuses,
        )
        .await
    }

    async fn send_request(
        &self,
        bearer: &HeaderValue,
        scope: Option<Scope>,
        request: Request<ScopedMethod>,
        max_response_bytes: usize,
        body_statuses: &[u16],
    ) -> Result<ResponseWithMetadata, Error> {
        self.exchange_request(
            || self.request(bearer, scope, request),
            max_response_bytes,
            body_statuses,
        )
        .await
        .map(|response| response.message)
    }

    async fn exchange_request(
        &self,
        request: impl FnOnce() -> Result<HttpRequest<Full<Bytes>>, Error>,
        max_response_bytes: usize,
        body_statuses: &[u16],
    ) -> Result<BoundedResponse, Error> {
        timeout(self.deadline, async {
            let request = request()?;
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
        scope: Option<Scope>,
        request: Request<impl Into<ScopedMethod>>,
    ) -> Result<HttpRequest<Full<Bytes>>, Error> {
        let body = request.body.map_or(RequestBody::Empty, RequestBody::Json);
        self.bounded_request(
            bearer,
            scope,
            BoundedRequest {
                method: request.method,
                path: request.path,
                query: request.query,
                body,
            },
        )
    }

    fn bounded_request(
        &self,
        bearer: &HeaderValue,
        scope: Option<Scope>,
        request: BoundedRequest<impl Into<ScopedMethod>>,
    ) -> Result<HttpRequest<Full<Bytes>>, Error> {
        let (scheme, token) = bearer
            .to_str()
            .ok()
            .and_then(|value| value.split_once(' '))
            .ok_or(Error::InvalidRequest)?;
        if !scheme.eq_ignore_ascii_case("bearer")
            || token.is_empty()
            || token.contains(' ')
            || scope.is_some_and(|scope| scope.tenant_id.is_nil() || scope.organization_id.is_nil())
        {
            return Err(Error::InvalidRequest);
        }
        let mut bearer = bearer.clone();
        bearer.set_sensitive(true);
        let method = request.method.into();
        if !matches!(method, ScopedMethod::Get | ScopedMethod::Delete) && request.query.is_some() {
            return Err(Error::InvalidRequest);
        }
        let target = request_target(request.path, request.query)?;
        let mut wire = HttpRequest::builder()
            .uri(target)
            .header(header::HOST, self.host.clone())
            .header(header::CONNECTION, "close")
            .header(header::AUTHORIZATION, bearer);
        if let Some(scope) = scope {
            for (name, value) in scope.headers() {
                wire = wire.header(name, value);
            }
        }
        let method = match method {
            ScopedMethod::Get => HttpMethod::GET,
            ScopedMethod::Post => HttpMethod::POST,
            ScopedMethod::Put => HttpMethod::PUT,
            ScopedMethod::Patch => HttpMethod::PATCH,
            ScopedMethod::Delete => HttpMethod::DELETE,
        };
        wire = wire.method(method.clone());
        let body = match (method, request.body) {
            (HttpMethod::GET, RequestBody::Empty) => {
                wire = wire.header(header::ACCEPT, "application/json");
                Bytes::new()
            }
            (HttpMethod::POST | HttpMethod::DELETE, RequestBody::Empty) => Bytes::new(),
            (HttpMethod::POST | HttpMethod::PUT | HttpMethod::PATCH, RequestBody::Json(body)) => {
                wire = wire.header(header::CONTENT_TYPE, "application/json");
                serde_json::to_vec(&body)
                    .map_err(|_| Error::InvalidRequest)?
                    .into()
            }
            (
                HttpMethod::PUT,
                RequestBody::Binary {
                    content_type,
                    bytes,
                },
            ) => {
                wire = wire.header(header::CONTENT_TYPE, content_type);
                bytes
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
) -> Result<BoundedResponse, Error> {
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
        if body.size_hint().lower() > max_response_bytes as u64 {
            return Err(Error::ResponseTooLarge);
        }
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
    Ok(BoundedResponse {
        message: ResponseWithMetadata {
            response: Response {
                status,
                location: None,
                body,
            },
            metadata: ResponseMetadata {
                content_type: values(header::CONTENT_TYPE),
                cache_control: values(header::CACHE_CONTROL),
            },
        },
        headers: InitialHeaders(parts.headers),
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

/// Redacted validation outcomes for a bounded, uncached JSON exchange.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JsonResponseError {
    Transport(Error),
    Status(u16),
    ResponseTooLarge,
    InvalidResponse,
}

impl fmt::Display for JsonResponseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(error) => error.fmt(formatter),
            Self::Status(status) => write!(formatter, "unexpected owner HTTP status {status}"),
            Self::ResponseTooLarge => Error::ResponseTooLarge.fmt(formatter),
            Self::InvalidResponse => formatter.write_str("invalid owner HTTP JSON response"),
        }
    }
}

impl std::error::Error for JsonResponseError {}

/// Validate an already awaited exchange whose success contract requires exactly
/// one `Content-Type: application/json` and one `Cache-Control: no-store`.
///
/// Pass the same response limit and accepted statuses used to collect the
/// body in [`Peer::send`]. Other statuses are returned without validating
/// metadata or decoding the body. The caller maps status and write uncertainty.
pub fn check_no_store_json_response<T: DeserializeOwned>(
    result: Result<ResponseWithMetadata, Error>,
    max_response_bytes: usize,
    expected: &[u16],
) -> Result<T, JsonResponseError> {
    let reply = check_exchange(result, |reply| reply.response.status, expected).map_err(
        |error| match error {
            ExchangeError::Transport(Error::ResponseTooLarge) => {
                JsonResponseError::ResponseTooLarge
            }
            ExchangeError::Transport(error) => JsonResponseError::Transport(error),
            ExchangeError::Status(status) => JsonResponseError::Status(status),
        },
    )?;
    reply
        .decode_no_store_json(max_response_bytes)
        .map_err(|error| match error {
            crate::NoStoreJsonError::Body(DecodeError::TooLarge) => {
                JsonResponseError::ResponseTooLarge
            }
            _ => JsonResponseError::InvalidResponse,
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use uuid::Uuid;

    #[test]
    fn checks_collected_json_at_the_byte_limit() {
        let reply = || {
            Ok(ResponseWithMetadata {
                response: Response {
                    status: 200,
                    location: None,
                    body: b"true".to_vec(),
                },
                metadata: ResponseMetadata {
                    content_type: vec![b"application/json".to_vec()],
                    cache_control: vec![b"no-store".to_vec()],
                },
            })
        };
        assert_eq!(
            check_no_store_json_response::<bool>(reply(), 4, &[200]),
            Ok(true)
        );
        assert_eq!(
            check_no_store_json_response::<bool>(reply(), 3, &[200]),
            Err(JsonResponseError::ResponseTooLarge)
        );
    }

    #[test]
    fn preserves_the_original_bearer_and_marks_the_wire_header_sensitive() {
        let peer = Peer::new("[::1]:8090", "[::1]", Duration::from_secs(3)).unwrap();
        let bearer = HeaderValue::from_static("bEaReR synthetic-verified-caller");
        let scope = Scope {
            tenant_id: Uuid::from_u128(1),
            organization_id: Uuid::from_u128(2),
        };
        let request = Request {
            method: Method::Get,
            path: "/v1/items/A%2fb".into(),
            query: Some(json!({"active": true, "limit": 1, "q": "A%2f+ ä"})),
            body: None,
        };
        let wire = peer.request(&bearer, Some(scope), request).unwrap();
        assert_eq!(
            wire.uri().path_and_query().unwrap().as_str(),
            "/v1/items/A%2fb?active=true&limit=1&q=A%252f%2B+%C3%A4"
        );
        assert_eq!(wire.headers()[header::AUTHORIZATION], bearer);
        assert!(wire.headers()[header::AUTHORIZATION].is_sensitive());
        assert!(!format!("{wire:?}").contains("synthetic-verified-caller"));
    }

    #[test]
    fn put_requires_an_explicit_body_and_rejects_query_parameters() {
        let peer = Peer::new("owner:8090", "owner", Duration::from_secs(3)).unwrap();
        let bearer = HeaderValue::from_static("Bearer synthetic-verified-caller");
        let scope = Scope {
            tenant_id: Uuid::from_u128(1),
            organization_id: Uuid::from_u128(2),
        };
        for (query, body) in [
            (None, None),
            (Some(json!({"q": 1})), Some(json!({"state": "read"}))),
        ] {
            let request = Request {
                method: Method::Put,
                path: "/v1/items/state".into(),
                query,
                body,
            };
            assert!(matches!(
                peer.request(&bearer, Some(scope), request),
                Err(Error::InvalidRequest)
            ));
        }
    }

    #[test]
    fn scoped_reads_still_require_both_selectors() {
        let peer = Peer::new("owner:8090", "owner", Duration::from_secs(3)).unwrap();
        let bearer = HeaderValue::from_static("Bearer synthetic-verified-caller");
        for (tenant_id, organization_id) in [
            (Uuid::nil(), Uuid::from_u128(1)),
            (Uuid::from_u128(1), Uuid::nil()),
        ] {
            let request = Request {
                method: Method::Get,
                path: "/v1/items".into(),
                query: None,
                body: None,
            };
            assert!(matches!(
                peer.request(
                    &bearer,
                    Some(Scope {
                        tenant_id,
                        organization_id,
                    }),
                    request,
                ),
                Err(Error::InvalidRequest)
            ));
        }
    }

    #[test]
    fn explicit_post_and_binary_put_preserve_body_framing() {
        let peer = Peer::new("owner:8090", "owner", Duration::from_secs(3)).unwrap();
        let bearer = HeaderValue::from_static("Bearer synthetic-verified-caller");
        let scope = Scope {
            tenant_id: Uuid::from_u128(1),
            organization_id: Uuid::from_u128(2),
        };
        let bytes = Bytes::from_static(b"\x00\xff\n");
        let put = peer
            .bounded_request(
                &bearer,
                Some(scope),
                BoundedRequest {
                    method: Method::Put,
                    path: "/upload".into(),
                    query: None,
                    body: RequestBody::Binary {
                        content_type: "application/pdf",
                        bytes: bytes.clone(),
                    },
                },
            )
            .unwrap();
        assert_eq!(put.body().size_hint().exact(), Some(bytes.len() as u64));
        assert_eq!(put.headers()[header::CONTENT_TYPE], "application/pdf");
        let post = peer
            .bounded_request(
                &bearer,
                Some(scope),
                BoundedRequest {
                    method: Method::Post,
                    path: "/finalize".into(),
                    query: None,
                    body: RequestBody::Empty,
                },
            )
            .unwrap();
        assert_eq!(post.body().size_hint().exact(), Some(0));
        assert!(!post.headers().contains_key(header::CONTENT_TYPE));
    }

    #[test]
    fn rejects_targets_without_a_single_source_for_path_and_query() {
        for path in [
            "http://other-owner/path",
            "//other-owner/path",
            r"/\other-owner/path",
            "/path#fragment",
            "/path?existing=1",
            "/path with spaces",
            "*",
        ] {
            assert_eq!(
                request_target(path.into(), None),
                Err(Error::InvalidRequest)
            );
        }
        for query in [
            json!({"q": ["one", "two"]}),
            json!({"q": null}),
            json!("q=x"),
        ] {
            assert_eq!(
                request_target("/v1/items".into(), Some(query)),
                Err(Error::InvalidRequest)
            );
        }
        for address in [
            "owner",
            "owner:0",
            "owner:65536",
            "user@owner:80",
            "owner:80/path",
        ] {
            assert!(matches!(
                Peer::new(address, "owner", Duration::from_secs(3)),
                Err(Error::InvalidPeer)
            ));
        }
    }
}
