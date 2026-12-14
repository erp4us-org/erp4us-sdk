//! Scoped consumer for the Documents owner's HTTP OpenAPI 1.0.0.
//!
//! Staging, uploading, finalizing and redeeming each perform one exchange.
//! Keep the original declaration and upload ID for explicit recovery. A dropped
//! future, transport failure or invalid success response does not establish
//! that a mutation failed to commit.

mod reference_owner;
mod types;

pub use erp4us_owner_http::{
    Scope,
    hyper_transport::{Bytes, HeaderValue, Peer},
};
pub use reference_owner::{OwnerDecision, ReferenceOwner};
pub use types::*;

use erp4us_owner_http::{
    Method,
    hyper_transport::{self, BoundedRequest, BoundedResponse, RequestBody, header},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{fmt, num::NonZeroU64};
use time::OffsetDateTime;
use uuid::Uuid;

const ROOT: &str = "/v1/documents";
const DOWNLOADS: &str = "/v1/documents/downloads/";
const MAX_JSON_BYTES: usize = 2 * 1024 * 1024;
const MAX_CURSOR_BYTES: usize = 4096;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    InvalidRequest,
    ScopeMismatch,
    ContentLimit,
    ContentMismatch,
    Transport(hyper_transport::Error),
    /// Actual status; in particular 404, 409, 410, 413, 422, 429 and 503
    /// retain distinct owner decisions. Raw response data is omitted.
    OwnerStatus(u16),
    InvalidResponse,
}

impl fmt::Display for Error {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRequest => out.write_str("invalid Documents request"),
            Self::ScopeMismatch => out.write_str("Documents evidence belongs to another scope"),
            Self::ContentLimit => out.write_str("file exceeds the client transfer limit"),
            Self::ContentMismatch => out.write_str("bytes do not match Documents file evidence"),
            Self::Transport(error) => write!(out, "Documents transport: {error}"),
            Self::OwnerStatus(status) => write!(out, "Documents returned HTTP {status}"),
            Self::InvalidResponse => out.write_str("invalid Documents response"),
        }
    }
}

impl std::error::Error for Error {}

/// Scope-tagged evidence obtained from the owner. It is not a permission grant.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScopedEvidence<T> {
    scope: Scope,
    evidence: T,
}

impl<T> ScopedEvidence<T> {
    pub fn evidence(&self) -> &T {
        &self.evidence
    }
}

pub type Upload = ScopedEvidence<UploadEvidence>;
pub type Version = ScopedEvidence<VersionEvidence>;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Write<T> {
    Created(T),
    Replayed(T),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Released {
    /// Current authorized metadata; it may have advanced since the release.
    pub document: Document,
    /// The immutable version produced by this upload.
    pub version: Version,
}

/// One verified bearer and its selected tenant/organization, bound to a
/// configured private owner peer. Documents reauthorizes every operation.
#[derive(Clone, Copy)]
pub struct Client<'a> {
    peer: &'a Peer,
    bearer: &'a HeaderValue,
    scope: Scope,
    max_content_bytes: usize,
}

impl<'a> Client<'a> {
    /// `max_content_bytes` is this consumer's per-transfer ceiling, independent
    /// of the owner's configured limit. Metadata reads use a separate limit.
    pub fn new(
        peer: &'a Peer,
        bearer: &'a HeaderValue,
        scope: Scope,
        max_content_bytes: usize,
    ) -> Result<Self, Error> {
        if scope.tenant_id.is_nil() || scope.organization_id.is_nil() || max_content_bytes == 0 {
            return Err(Error::InvalidRequest);
        }
        Ok(Self {
            peer,
            bearer,
            scope,
            max_content_bytes,
        })
    }

    pub async fn directory(&self, query: &DirectoryQuery) -> Result<DirectoryPage, Error> {
        let limit = query.limit.unwrap_or(25);
        if !(1..=100).contains(&limit)
            || query.q.as_ref().is_some_and(|q| q.chars().count() > 200)
            || query
                .category
                .as_deref()
                .is_some_and(|value| !valid_code(value, 40))
            || query
                .reference
                .as_ref()
                .is_some_and(|reference| !reference.is_valid())
            || query
                .cursor
                .as_deref()
                .is_some_and(|cursor| !valid_cursor(cursor))
        {
            return Err(Error::InvalidRequest);
        }
        #[derive(Serialize)]
        struct Parameters<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            q: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            category: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            entity_kind: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            entity_id: Option<Uuid>,
            #[serde(skip_serializing_if = "Option::is_none")]
            media_type: Option<MediaType>,
            #[serde(skip_serializing_if = "Option::is_none")]
            sort: Option<DirectorySort>,
            limit: u16,
            #[serde(skip_serializing_if = "Option::is_none")]
            cursor: Option<&'a str>,
        }
        let parameters = encode(&Parameters {
            q: query.q.as_deref(),
            category: query.category.as_deref(),
            entity_kind: query
                .reference
                .as_ref()
                .map(|reference| reference.kind.as_str()),
            entity_id: query.reference.as_ref().map(|reference| reference.id),
            media_type: query.media_type,
            sort: query.sort,
            limit,
            cursor: query.cursor.as_deref(),
        })?;
        let page: DirectoryPage = self.get(ROOT.into(), Some(parameters)).await?;
        if page.items.len() > usize::from(limit)
            || page
                .next_cursor
                .as_deref()
                .is_some_and(|cursor| !valid_cursor(cursor))
            || page.items.iter().any(|row| {
                query.reference.as_ref().is_some_and(|filter| {
                    !row.references
                        .iter()
                        .any(|link| link.kind == filter.kind && link.id == filter.id)
                }) || query
                    .category
                    .as_ref()
                    .is_some_and(|category| row.category.as_ref() != Some(category))
                    || query
                        .media_type
                        .is_some_and(|media| row.current.media_type != media)
            })
        {
            return Err(Error::InvalidResponse);
        }
        Ok(page)
    }

    pub async fn document(&self, id: Uuid) -> Result<Document, Error> {
        validate_id(id)?;
        let document: Document = self.get(format!("{ROOT}/{id}"), None).await?;
        if document.document_id != id {
            return Err(Error::InvalidResponse);
        }
        Ok(document)
    }

    pub async fn versions(&self, id: Uuid) -> Result<Vec<Version>, Error> {
        validate_id(id)?;
        let versions: Vec<VersionEvidence> =
            self.get(format!("{ROOT}/{id}/versions"), None).await?;
        if versions.len() > 1000
            || versions.iter().any(|version| version.document_id != id)
            || versions
                .windows(2)
                .any(|pair| pair[0].version >= pair[1].version)
        {
            return Err(Error::InvalidResponse);
        }
        Ok(versions
            .into_iter()
            .map(|version| self.scoped(version))
            .collect())
    }

    pub async fn version(&self, id: Uuid, number: NonZeroU64) -> Result<Version, Error> {
        validate_id(id)?;
        if number.get() > i64::MAX as u64 {
            return Err(Error::InvalidRequest);
        }
        let version: VersionEvidence = self
            .get(format!("{ROOT}/{id}/versions/{number}"), None)
            .await?;
        if version.document_id != id || version.version != number {
            return Err(Error::InvalidResponse);
        }
        Ok(self.scoped(version))
    }

    /// Replay with the same command ID and unchanged declaration only when the
    /// caller explicitly chooses to reconcile an uncertain result.
    pub async fn stage(&self, declaration: &StageUpload) -> Result<Write<Upload>, Error> {
        declaration.validate()?;
        self.transfer_size(declaration.size_bytes)?;
        let (status, evidence): (_, UploadEvidence) = self
            .json(
                write_request(
                    Method::Post,
                    format!("{ROOT}/uploads"),
                    RequestBody::Json(encode(declaration)?),
                ),
                &[200, 201],
            )
            .await?;
        let matches_target = match &declaration.target {
            UploadTarget::NewDocument { .. } => evidence.expected_version == 0,
            UploadTarget::NewVersion {
                document_id,
                expected_version,
            } => {
                evidence.document_id == *document_id
                    && evidence.expected_version == expected_version.get()
            }
        };
        if !matches_target
            || evidence.file_name != declaration.file_name.trim()
            || evidence.media_type != declaration.media_type
            || evidence.size_bytes != declaration.size_bytes
            || evidence.sha256 != declaration.sha256
            || (status == 201 && evidence.state != UploadState::Staged)
        {
            return Err(Error::InvalidResponse);
        }
        self.upload(evidence)
            .map(|upload| write_outcome(status, upload))
    }

    /// Read the owner state after an interruption. Only the owner can decide
    /// whether a staged attempt can continue or a released one can be replayed.
    pub async fn get_upload(&self, id: Uuid) -> Result<Upload, Error> {
        validate_id(id)?;
        let evidence: UploadEvidence = self.get(format!("{ROOT}/uploads/{id}"), None).await?;
        if evidence.upload_id != id {
            return Err(Error::InvalidResponse);
        }
        self.upload(evidence)
    }

    /// Send exact bytes (never base64 or compressed). MIME is taken from the
    /// declaration; Documents still validates the file structure and expiry.
    pub async fn put_content(&self, upload: &Upload, bytes: Bytes) -> Result<Upload, Error> {
        self.require_scope(upload)?;
        let expected = upload.evidence();
        let size = self.transfer_size(expected.size_bytes)?;
        if bytes.len() != size || Sha256::digest(&bytes) != expected.sha256 {
            return Err(Error::ContentMismatch);
        }
        let (_, updated): (_, UploadEvidence) = self
            .json(
                write_request(
                    Method::Put,
                    content_path(expected.upload_id),
                    RequestBody::Binary {
                        content_type: expected.media_type.as_str(),
                        bytes,
                    },
                ),
                &[200],
            )
            .await?;
        if updated.upload_id != expected.upload_id
            || updated.document_id != expected.document_id
            || updated.expected_version != expected.expected_version
            || updated.file_name != expected.file_name
            || updated.media_type != expected.media_type
            || updated.size_bytes != expected.size_bytes
            || updated.sha256 != expected.sha256
            || updated.expires_at != expected.expires_at
            || !matches!(updated.state, UploadState::Stored | UploadState::Released)
        {
            return Err(Error::InvalidResponse);
        }
        self.upload(updated)
    }

    pub async fn finalize(&self, upload: &Upload) -> Result<Write<Released>, Error> {
        self.require_scope(upload)?;
        let expected = upload.evidence();
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Finalized {
            document: Document,
            version: VersionEvidence,
        }
        let path = format!("{ROOT}/uploads/{}/finalize", expected.upload_id);
        let (status, Finalized { document, version }) = self
            .json(
                write_request(Method::Post, path, RequestBody::Empty),
                &[200, 201],
            )
            .await?;
        let current = &document.current;
        if document.document_id != expected.document_id
            || version.document_id != expected.document_id
            || version.version.get() != expected.expected_version + 1
            || version.file_name != expected.file_name
            || version.media_type != expected.media_type
            || version.size_bytes != expected.size_bytes
            || version.sha256 != expected.sha256
            || current.version < version.version
            || (status == 201 && current.version != version.version)
            || (current.version == version.version
                && (current.file_name != version.file_name
                    || current.media_type != version.media_type
                    || current.size_bytes != version.size_bytes))
        {
            return Err(Error::InvalidResponse);
        }
        Ok(write_outcome(
            status,
            Released {
                document,
                version: self.scoped(version),
            },
        ))
    }

    /// Mint a grant for this exact scoped version. Obtain immutable version
    /// evidence first (from version readback or finalize).
    pub async fn create_download_grant(
        &self,
        version: &Version,
    ) -> Result<DownloadGrant<'a>, Error> {
        self.require_scope(version)?;
        let version = version.evidence();
        let size = self.transfer_size(version.size_bytes)?;
        let path = format!(
            "{ROOT}/{}/versions/{}/download-grants",
            version.document_id, version.version
        );
        let (_, grant): (_, GrantResponse) = self
            .json(
                write_request(Method::Post, path, RequestBody::Empty),
                &[201],
            )
            .await?;
        let download_id = grant
            .redeem_path
            .strip_prefix(DOWNLOADS)
            .and_then(|id| Uuid::try_parse(id).ok())
            .filter(|id| !id.is_nil() && format!("{DOWNLOADS}{id}") == grant.redeem_path)
            .ok_or(Error::InvalidResponse)?;
        if !is_lower_hex_digest(&grant.grant) {
            return Err(Error::InvalidResponse);
        }
        Ok(DownloadGrant {
            client: *self,
            download_id,
            secret: grant.grant,
            expires_at: grant.expires_at,
            media_type: version.media_type,
            size,
            sha256: version.sha256.clone(),
        })
    }

    fn scoped<T>(&self, evidence: T) -> ScopedEvidence<T> {
        ScopedEvidence {
            scope: self.scope,
            evidence,
        }
    }

    fn require_scope<T>(&self, value: &ScopedEvidence<T>) -> Result<(), Error> {
        if value.scope != self.scope {
            return Err(Error::ScopeMismatch);
        }
        Ok(())
    }

    fn upload(&self, evidence: UploadEvidence) -> Result<Upload, Error> {
        if evidence.content_path != content_path(evidence.upload_id)
            || evidence.expected_version >= i64::MAX as u64
            || match evidence.state {
                UploadState::Released => {
                    evidence.version.map(NonZeroU64::get) != Some(evidence.expected_version + 1)
                }
                _ => evidence.version.is_some(),
            }
        {
            return Err(Error::InvalidResponse);
        }
        Ok(self.scoped(evidence))
    }

    fn transfer_size(&self, size: NonZeroU64) -> Result<usize, Error> {
        usize::try_from(size.get())
            .ok()
            .filter(|&size| size <= self.max_content_bytes && size as u64 <= i64::MAX as u64)
            .ok_or(Error::ContentLimit)
    }

    async fn get<T: DeserializeOwned>(
        &self,
        path: String,
        query: Option<Value>,
    ) -> Result<T, Error> {
        let request = BoundedRequest {
            method: Method::Get,
            path,
            query,
            body: RequestBody::Empty,
        };
        self.json(request, &[200]).await.map(|(_, value)| value)
    }

    async fn json<T: DeserializeOwned>(
        &self,
        request: BoundedRequest,
        statuses: &[u16],
    ) -> Result<(u16, T), Error> {
        let response = self
            .exchange(request, MAX_JSON_BYTES, statuses)
            .await?
            .message;
        response
            .metadata
            .require_json()
            .map_err(|_| Error::InvalidResponse)?;
        let body = response
            .response
            .decode()
            .map_err(|_| Error::InvalidResponse)?;
        Ok((response.response.status, body))
    }

    async fn exchange(
        &self,
        request: BoundedRequest,
        limit: usize,
        statuses: &[u16],
    ) -> Result<BoundedResponse, Error> {
        let response = self
            .peer
            .send_bounded(self.bearer, self.scope, request, limit, statuses)
            .await
            .map_err(Error::Transport)?;
        if !statuses.contains(&response.message.response.status) {
            return Err(Error::OwnerStatus(response.message.response.status));
        }
        response
            .message
            .metadata
            .require_no_store()
            .map_err(|_| Error::InvalidResponse)?;
        if response
            .header_values(header::CONTENT_ENCODING)
            .next()
            .is_some()
        {
            return Err(Error::InvalidResponse);
        }
        Ok(response)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GrantResponse {
    grant: String,
    redeem_path: String,
    #[serde(deserialize_with = "timestamp")]
    expires_at: OffsetDateTime,
}

/// An opaque secret bound to the identity, scope, peer and immutable evidence
/// used at issuance. It cannot be serialized or redeemed through another client.
pub struct DownloadGrant<'a> {
    client: Client<'a>,
    download_id: Uuid,
    secret: String,
    expires_at: OffsetDateTime,
    media_type: MediaType,
    size: usize,
    sha256: Sha256,
}

impl fmt::Debug for DownloadGrant<'_> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.debug_struct("DownloadGrant")
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

impl DownloadGrant<'_> {
    /// The owner's deadline. On redemption the owner decides expiry using its
    /// clock and current authorization, including after object verification.
    pub fn expires_at(&self) -> OffsetDateTime {
        self.expires_at
    }

    /// Accept only exactly the previously witnessed MIME type, size and digest.
    /// No bytes are returned until headers and the full body verify.
    pub async fn redeem(&self) -> Result<Vec<u8>, Error> {
        let path = format!("{DOWNLOADS}{}", self.download_id);
        let body = RequestBody::Json(serde_json::json!({ "grant": self.secret }));
        let response = self
            .client
            .exchange(write_request(Method::Post, path, body), self.size, &[200])
            .await?;
        let disposition = single_header(&response, header::CONTENT_DISPOSITION)?;
        if (disposition != b"attachment" && !disposition.starts_with(b"attachment;"))
            || single_header(&response, header::X_CONTENT_TYPE_OPTIONS)? != b"nosniff"
        {
            return Err(Error::InvalidResponse);
        }
        if single_header(&response, header::CONTENT_TYPE)? != self.media_type.as_str().as_bytes()
            || single_header(
                &response,
                header::HeaderName::from_static("x-document-sha256"),
            )? != self.sha256.as_str().as_bytes()
            || response.message.response.body.len() != self.size
            || Sha256::digest(&response.message.response.body) != self.sha256
        {
            return Err(Error::ContentMismatch);
        }
        Ok(response.message.response.body)
    }
}

fn single_header(response: &BoundedResponse, name: header::HeaderName) -> Result<&[u8], Error> {
    let mut values = response.header_values(name);
    match (values.next(), values.next()) {
        (Some(value), None) => Ok(value),
        _ => Err(Error::InvalidResponse),
    }
}

fn valid_cursor(cursor: &str) -> bool {
    !cursor.is_empty() && cursor.len() <= MAX_CURSOR_BYTES
}

fn validate_id(id: Uuid) -> Result<(), Error> {
    if id.is_nil() {
        return Err(Error::InvalidRequest);
    }
    Ok(())
}

fn encode(value: &impl Serialize) -> Result<Value, Error> {
    serde_json::to_value(value).map_err(|_| Error::InvalidRequest)
}

fn content_path(id: Uuid) -> String {
    format!("{ROOT}/uploads/{id}/content")
}

fn write_request(method: Method, path: String, body: RequestBody) -> BoundedRequest {
    BoundedRequest {
        method,
        path,
        query: None,
        body,
    }
}

fn write_outcome<T>(status: u16, value: T) -> Write<T> {
    if status == 201 {
        Write::Created(value)
    } else {
        Write::Replayed(value)
    }
}
