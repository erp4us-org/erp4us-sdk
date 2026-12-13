//! Scoped, read-only Article goals on the Registry Workspace route.

use crate::{
    Scope, SearchResults, ValidationError, article_path, search_text, valid_name, valid_sku,
};
use erp4us_owner_http::{
    DecodeError, Method, Request,
    hyper_transport::{Error as TransportError, HeaderValue, Peer},
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::json;
use std::{collections::HashSet, fmt};
use uuid::Uuid;

const GOAL: &str = "/v1/workspace/goals";
const SEARCH_SOURCE: &str = "/v1/articles:search";
const SEARCH_LIMIT: usize = 10;
const EVIDENCE_LIMIT: usize = 5;
const MAX_RESPONSE_BYTES: usize = 256 * 1024;

/// Bound to the caller's original verified bearer and selected tenant and
/// organization. Configure `peer` for Registry on a trusted private boundary.
/// Registry verifies the bearer (including its actor) and grants every time.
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

    /// Submit literal text using the deterministic `article_search_v1` mode.
    pub async fn search(&self, text: &str) -> Result<SearchResult, Error> {
        self.read::<Classical>("article_search_v1", text)
            .await?
            .validate()
    }

    /// Explicitly opt into the synthetic `article_evidence_v1` preview pinned
    /// to Backend #250. Preserves the classical result in all coverage states.
    pub async fn article_evidence_preview(&self, text: &str) -> Result<EvidencePreview, Error> {
        let Preview::ArticleEvidence {
            classical,
            retrieval,
        } = self.read("article_evidence_v1", text).await?;
        let classical = classical.validate()?;
        retrieval.validate()?;
        Ok(EvidencePreview {
            classical,
            retrieval,
        })
    }

    async fn read<R: DeserializeOwned>(&self, mode: &str, text: &str) -> Result<R, Error> {
        search_text(text).map_err(Error::Input)?;
        let request = Request {
            method: Method::Post,
            path: GOAL.into(),
            query: None,
            body: Some(json!({ "text": text, "mode": mode, "allow_model": false })),
        };
        let reply = self
            .peer
            .send(self.bearer, self.scope, request, MAX_RESPONSE_BYTES, &[200])
            .await
            .map_err(|error| match error {
                TransportError::ResponseTooLarge => Error::ResponseTooLarge,
                error => Error::Transport(error),
            })?;
        if reply.response.status != 200 {
            return Err(Error::Status(reply.response.status));
        }
        reply
            .metadata
            .require_json()
            .map_err(|_| Error::InvalidResponse)?;
        reply
            .metadata
            .require_no_store()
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

#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    Input(ValidationError),
    Transport(TransportError),
    /// Actual non-200 Registry status; the response body is discarded.
    Status(u16),
    ResponseTooLarge,
    InvalidResponse,
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Input(error) => error.fmt(formatter),
            Self::Transport(error) => error.fmt(formatter),
            Self::Status(status) => write!(formatter, "Registry Workspace HTTP status {status}"),
            Self::ResponseTooLarge => {
                formatter.write_str("Registry Workspace response exceeds the byte limit")
            }
            Self::InvalidResponse => formatter.write_str("invalid Registry Workspace response"),
        }
    }
}

impl std::error::Error for Error {}

/// The original ranked result. An empty `Answer` with `truncated: true` is
/// still an answer with bounded coverage; it is not `NoMatch`.
#[derive(Clone, Debug)]
pub enum SearchResult {
    Answer(SearchResults),
    NoMatch,
}

impl SearchResult {
    /// The fixed relative Master Data search route (a POST, not a document URL).
    pub fn evidence_path(&self) -> &'static str {
        SEARCH_SOURCE
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Classical {
    Answer {
        source: Deterministic,
        evidence: String,
        data: SearchResults,
    },
    NoMatch {
        source: Deterministic,
        evidence: String,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Deterministic {
    Deterministic,
}

impl Classical {
    fn validate(self) -> Result<SearchResult, Error> {
        match self {
            Self::Answer {
                source: Deterministic::Deterministic,
                evidence,
                data,
            } if evidence == SEARCH_SOURCE
                && data.matches.len() <= SEARCH_LIMIT
                && (!data.matches.is_empty() || data.truncated) =>
            {
                if data.matches.iter().any(|article| {
                    article.id.is_nil()
                        || article.revision == 0
                        || !valid_sku(&article.sku)
                        || !valid_name(&article.name)
                }) {
                    return Err(Error::InvalidResponse);
                }
                Ok(SearchResult::Answer(data))
            }
            Self::NoMatch {
                source: Deterministic::Deterministic,
                evidence,
            } if evidence == SEARCH_SOURCE => Ok(SearchResult::NoMatch),
            _ => Err(Error::InvalidResponse),
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Preview {
    ArticleEvidence {
        classical: Classical,
        retrieval: Retrieval,
    },
}

#[derive(Clone, Debug)]
pub struct EvidencePreview {
    pub classical: SearchResult,
    pub retrieval: Retrieval,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Coverage {
    Disabled,
    Unavailable,
    Incomplete,
    /// Complete within the pilot's bounds and visible scope.
    #[serde(rename = "complete")]
    CompleteWithinBounds,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Retrieval {
    coverage: Coverage,
    items: Vec<ArticleEvidence>,
}

impl Retrieval {
    pub fn coverage(&self) -> Coverage {
        self.coverage
    }

    pub fn items(&self) -> &[ArticleEvidence] {
        &self.items
    }

    fn validate(&self) -> Result<(), Error> {
        if self.items.len() > EVIDENCE_LIMIT
            || (matches!(self.coverage, Coverage::Disabled | Coverage::Unavailable)
                && !self.items.is_empty())
        {
            return Err(Error::InvalidResponse);
        }
        let mut seen = HashSet::new();
        for item in &self.items {
            if item.article_id.is_nil()
                || item.revision == 0
                || item.source != article_path(item.article_id)
                || !seen.insert((item.article_id, item.revision))
            {
                return Err(Error::InvalidResponse);
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    Catalog,
    ServiceParts,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct ArticleEvidence {
    profile: Profile,
    article_id: Uuid,
    revision: u32,
    source: String,
    observed_at_unix_seconds: i64,
}

impl ArticleEvidence {
    pub fn profile(&self) -> Profile {
        self.profile
    }

    pub fn article_id(&self) -> Uuid {
        self.article_id
    }

    pub fn revision(&self) -> u32 {
        self.revision
    }

    /// Canonical relative Master Data path bound to `article_id`.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Original UTC verification time reported by Registry, in Unix seconds.
    pub fn observed_at_unix_seconds(&self) -> i64 {
        self.observed_at_unix_seconds
    }
}
