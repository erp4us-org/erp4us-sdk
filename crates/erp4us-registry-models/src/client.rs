use crate::{HeaderValue, Peer, Policy, ReplacePolicy, Scope, Status, TransportError};
use erp4us_owner_http::{
    Method, Request,
    hyper_transport::{JsonResponseError, check_no_store_json_response},
};
use serde::de::DeserializeOwned;
use std::fmt;

// Registry may repeat strings from its 16 KiB workspace file across profiles.
const MAX_RESPONSE_BYTES: usize = 128 * 1024;
const POLICY_PATH: &str = "/v1/admin/workspace-models/policy";

/// A scoped client for an operator-configured, private Registry peer.
///
/// Supply the original verified caller's Authorization header and selected
/// scope. Registry independently verifies the identity and the scoped
/// `registry.workspace-model.admin` grant for every operation, and
/// `registry.workspace-model.policy.write` on replacement.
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
        self.send(request).await.map_err(read_error)
    }

    /// Read or refresh the saved policy, active routes and available profiles.
    pub async fn policy(&self) -> Result<Policy, Error> {
        let request = Request {
            method: Method::Get,
            path: POLICY_PATH.into(),
            query: None,
            body: None,
        };
        self.send(request).await.map_err(|error| match error {
            JsonResponseError::Status(409) => Error::PolicyNotEnabled,
            error => read_error(error),
        })
    }

    /// Submit one conditional PUT. This never retries, follows a redirect,
    /// or refreshes the revision automatically. After an unconfirmed outcome
    /// (including cancellation), read [`Self::policy`] before deciding what
    /// to do next. After a conflict, refresh and review before replacing again.
    pub async fn replace_policy(&self, replacement: &ReplacePolicy) -> Result<Policy, Error> {
        let request = Request::encode(Method::Put, POLICY_PATH.into(), Some(replacement))
            .map_err(|_| Error::InvalidPolicyRequest)?;
        self.send(request).await.map_err(|error| match error {
            JsonResponseError::Transport(
                error @ (TransportError::InvalidRequest | TransportError::Connect),
            ) => Error::Transport(error),
            JsonResponseError::Status(400) => Error::InvalidPolicyRequest,
            JsonResponseError::Status(401) => Error::Unauthorized,
            JsonResponseError::Status(403) => Error::Forbidden,
            JsonResponseError::Status(408) => Error::PolicyBodyTimeout,
            JsonResponseError::Status(409) => Error::PolicyConflict,
            JsonResponseError::Status(413) => Error::PolicyBodyTooLarge,
            JsonResponseError::Status(415) => Error::PolicyMediaType,
            JsonResponseError::Status(422) => Error::InvalidPolicySelection,
            _ => Error::WriteUnconfirmed,
        })
    }

    async fn send<T: DeserializeOwned>(&self, request: Request) -> Result<T, JsonResponseError> {
        let expected = &[200];
        let result = self
            .peer
            .send(
                self.bearer,
                self.scope,
                request,
                MAX_RESPONSE_BYTES,
                expected,
            )
            .await;
        check_no_store_json_response(result, MAX_RESPONSE_BYTES, expected)
    }
}

fn read_error(error: JsonResponseError) -> Error {
    match error {
        JsonResponseError::Status(400) => Error::InvalidScope,
        JsonResponseError::Status(401) => Error::Unauthorized,
        JsonResponseError::Status(403) => Error::Forbidden,
        JsonResponseError::Status(503) => Error::Unavailable,
        JsonResponseError::Status(status) => Error::UnexpectedStatus(status),
        JsonResponseError::Transport(error) => Error::Transport(error),
        JsonResponseError::ResponseTooLarge => Error::ResponseTooLarge,
        JsonResponseError::InvalidResponse => Error::InvalidResponse,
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
    /// A policy read returned `409`: the host has not opted in.
    PolicyNotEnabled,
    /// A policy replacement returned `409`: stale revision or no host opt-in.
    PolicyConflict,
    InvalidPolicyRequest,
    InvalidPolicySelection,
    PolicyBodyTimeout,
    PolicyBodyTooLarge,
    PolicyMediaType,
    /// A replacement may have committed; refresh before taking another action.
    WriteUnconfirmed,
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Transport(error) => return error.fmt(formatter),
            Self::InvalidScope => "Registry rejected the selected scope",
            Self::Unauthorized => "Registry requires valid authentication",
            Self::Forbidden => "Registry denied the workspace model operation",
            Self::Unavailable => "Registry workspace model read is unavailable",
            Self::UnexpectedStatus(status) => {
                return write!(formatter, "unexpected Registry HTTP status {status}");
            }
            Self::ResponseTooLarge => "Registry response exceeds the byte limit",
            Self::InvalidResponse => "invalid Registry workspace model response",
            Self::PolicyNotEnabled => "editable Registry model policy is not enabled",
            Self::PolicyConflict => "Registry policy replacement conflicted; refresh the policy",
            Self::InvalidPolicyRequest => "invalid Registry policy request or scope",
            Self::InvalidPolicySelection => "Registry rejected the requested profile selection",
            Self::PolicyBodyTimeout => "Registry did not receive the policy body in time",
            Self::PolicyBodyTooLarge => "Registry rejected the policy body size",
            Self::PolicyMediaType => "Registry rejected the policy media type",
            Self::WriteUnconfirmed => {
                "Registry policy replacement could not be confirmed; read back"
            }
        })
    }
}

impl std::error::Error for Error {}
