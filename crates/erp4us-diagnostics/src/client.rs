use crate::{
    ApplicationHealth, HeaderValue, LogCursor, LogLimit, LogReport, MongoDiagnostics, NatsReport,
    Peer, RuntimeReport, ServiceCatalog, configured,
};
use erp4us_owner_http::hyper_transport::{
    Error as TransportError, JsonResponseError, check_no_store_json_response,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::fmt;

/// Preview wire ceiling and SDK bound for application health and NATS.
pub const MAX_RESPONSE_BYTES: usize = 64 * 1024;
// 16 collections × 64 projected indexes with up to 80 ASCII bytes per name
// can exceed the legacy 64 KiB limit in a valid owner response.
const MAX_DATABASE_RESPONSE_BYTES: usize = 256 * 1024;
// 128 replicas can each include a full image reference, tag and measurements.
const MAX_CONFIGURED_RUNTIME_BYTES: usize = 256 * 1024;
const SUCCESS: &[u16] = &[200];

/// Read from a fixed, trusted Diagnostics owner. Pass the current verified
/// caller's Authorization header; the owner authenticates it and checks the
/// exact platform grant on every call. No scope selectors are sent.
pub struct Client<'a> {
    peer: &'a Peer,
}

impl<'a> Client<'a> {
    pub fn new(peer: &'a Peer) -> Self {
        Self { peer }
    }

    pub async fn application_health(
        &self,
        bearer: &HeaderValue,
    ) -> Result<ApplicationHealth, Error> {
        self.read(bearer, "/v1/admin/application-health", None)
            .await
    }

    pub async fn runtime(&self, bearer: &HeaderValue) -> Result<RuntimeReport, Error> {
        self.read(bearer, "/v1/admin/runtime", None).await
    }

    /// Read configured per-replica observations with both `platform.runtime.read`
    /// and `platform.services.read`. The v1 preview remains independent.
    pub async fn configured_runtime(
        &self,
        bearer: &HeaderValue,
    ) -> Result<configured::RuntimeReport, Error> {
        self.read_bounded(
            bearer,
            "/v2/admin/runtime",
            None,
            MAX_CONFIGURED_RUNTIME_BYTES,
        )
        .await
    }

    /// Read approved structured events for one catalog ID with `platform.logs.read`.
    /// On `CursorGone`, discard the previous window and reload without a cursor,
    /// showing the discontinuity.
    pub async fn configured_logs(
        &self,
        bearer: &HeaderValue,
        service: &configured::CatalogId,
        limit: LogLimit,
        cursor: Option<&configured::EventCursor>,
    ) -> Result<configured::LogReport, Error> {
        let query = match cursor {
            Some(cursor) => {
                json!({"service": service.as_str(), "limit": limit.get(), "cursor": cursor.as_str()})
            }
            None => json!({"service": service.as_str(), "limit": limit.get()}),
        };
        let report: configured::LogReport = self
            .read(bearer, "/v2/admin/diagnostic-logs", Some(query))
            .await
            .map_err(|error| match error {
                Error::UnexpectedStatus(404) => Error::UnknownCatalogService,
                _ => error,
            })?;
        if !report.matches_request(service, limit, cursor.is_some()) {
            return Err(Error::InvalidResponse);
        }
        Ok(report)
    }

    /// Read the fixed NATS/JetStream observation with `platform.nats.read`.
    pub async fn nats(&self, bearer: &HeaderValue) -> Result<NatsReport, Error> {
        self.read(bearer, "/v1/admin/nats", None).await
    }

    /// Read deployment-configured service readiness with `platform.services.read`.
    pub async fn services(&self, bearer: &HeaderValue) -> Result<ServiceCatalog, Error> {
        self.read(bearer, "/v1/admin/services", None).await
    }

    /// Read allowlisted MongoDB metadata with `platform.database.read`.
    pub async fn databases(&self, bearer: &HeaderValue) -> Result<MongoDiagnostics, Error> {
        self.read_bounded(
            bearer,
            "/v1/admin/databases",
            None,
            MAX_DATABASE_RESPONSE_BYTES,
        )
        .await
    }

    /// Read the newest page or continue with an owner-issued before/after
    /// cursor. On `CursorGone`, discard the previous window and start without
    /// a cursor, showing the gap to the operator.
    pub async fn logs(
        &self,
        bearer: &HeaderValue,
        limit: LogLimit,
        cursor: Option<&LogCursor>,
    ) -> Result<LogReport, Error> {
        let query = match cursor {
            Some(cursor) => json!({"limit": limit.get(), "cursor": cursor.as_str()}),
            None => json!({"limit": limit.get()}),
        };
        let report = self
            .read(bearer, "/v1/admin/diagnostic-logs", Some(query))
            .await?;
        if let LogReport::Available { page } = &report
            && page.records.len() > limit.get()
        {
            return Err(Error::InvalidResponse);
        }
        Ok(report)
    }

    async fn read<T: DeserializeOwned>(
        &self,
        bearer: &HeaderValue,
        path: &str,
        query: Option<Value>,
    ) -> Result<T, Error> {
        self.read_bounded(bearer, path, query, MAX_RESPONSE_BYTES)
            .await
    }

    async fn read_bounded<T: DeserializeOwned>(
        &self,
        bearer: &HeaderValue,
        path: &str,
        query: Option<Value>,
        max_bytes: usize,
    ) -> Result<T, Error> {
        let reply = self
            .peer
            .get_authenticated_with_query(bearer, path, query, max_bytes, SUCCESS)
            .await;
        check_no_store_json_response(reply, max_bytes, SUCCESS).map_err(Error::from)
    }
}

/// Failure categories without credentials, cursors, raw owner data or targets.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    InvalidRequest,
    Unauthenticated,
    Forbidden,
    UnknownCatalogService,
    CursorGone,
    Unavailable,
    Timeout,
    ResponseTooLarge,
    InvalidResponse,
    UnexpectedStatus(u16),
    Transport(TransportError),
}

impl From<JsonResponseError> for Error {
    fn from(error: JsonResponseError) -> Self {
        match error {
            JsonResponseError::Transport(TransportError::Connect | TransportError::Exchange)
            | JsonResponseError::Status(500..=599) => Self::Unavailable,
            JsonResponseError::Transport(TransportError::Timeout) => Self::Timeout,
            JsonResponseError::Transport(TransportError::InvalidRequest)
            | JsonResponseError::Status(400) => Self::InvalidRequest,
            JsonResponseError::Transport(error) => Self::Transport(error),
            JsonResponseError::Status(401) => Self::Unauthenticated,
            JsonResponseError::Status(403) => Self::Forbidden,
            JsonResponseError::Status(410) => Self::CursorGone,
            JsonResponseError::Status(status) => Self::UnexpectedStatus(status),
            JsonResponseError::ResponseTooLarge => Self::ResponseTooLarge,
            JsonResponseError::InvalidResponse => Self::InvalidResponse,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::InvalidRequest => "invalid Diagnostics request",
            Self::Unauthenticated => "Diagnostics requires a verified caller",
            Self::Forbidden => "Diagnostics denied the platform read",
            Self::UnknownCatalogService => "service is outside the configured Diagnostics catalog",
            Self::CursorGone => "Diagnostics log cursor no longer continues the same window",
            Self::Unavailable => "Diagnostics owner is unavailable",
            Self::Timeout => "Diagnostics read exceeded the deadline",
            Self::ResponseTooLarge => "Diagnostics response exceeds the byte limit",
            Self::InvalidResponse => "invalid Diagnostics response",
            Self::UnexpectedStatus(status) => {
                return write!(formatter, "unexpected Diagnostics HTTP status {status}");
            }
            Self::Transport(error) => return error.fmt(formatter),
        })
    }
}

impl std::error::Error for Error {}
