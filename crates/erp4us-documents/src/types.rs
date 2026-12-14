use crate::Error;
use serde::{Deserialize, Deserializer, Serialize, de};
use sha2::{Digest, Sha256 as Hasher};
use std::num::NonZeroU64;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(try_from = "String")]
pub struct Sha256(String);

impl Sha256 {
    pub fn digest(bytes: &[u8]) -> Self {
        Self(hex::encode(Hasher::digest(bytes)))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Sha256 {
    type Error = Error;

    fn try_from(value: String) -> Result<Self, Error> {
        if !is_lower_hex_digest(&value) {
            return Err(Error::InvalidRequest);
        }
        Ok(Self(value))
    }
}

pub(crate) fn is_lower_hex_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum MediaType {
    #[serde(rename = "application/pdf")]
    Pdf,
    #[serde(rename = "image/png")]
    Png,
    #[serde(rename = "image/jpeg")]
    Jpeg,
    #[serde(rename = "text/plain")]
    PlainText,
    #[serde(rename = "text/csv")]
    Csv,
    #[serde(rename = "application/json")]
    Json,
    /// Original RFC 822 mail. The owner validates the outer header block.
    #[serde(rename = "message/rfc822")]
    Eml,
    /// Original Outlook mail in the owner's bounded IPM.Note compound-file subset.
    #[serde(rename = "application/vnd.ms-outlook")]
    Msg,
}

impl MediaType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pdf => "application/pdf",
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::PlainText => "text/plain",
            Self::Csv => "text/csv",
            Self::Json => "application/json",
            Self::Eml => "message/rfc822",
            Self::Msg => "application/vnd.ms-outlook",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Reference {
    pub kind: String,
    pub id: Uuid,
}

impl Reference {
    pub(crate) fn is_valid(&self) -> bool {
        valid_code(&self.kind, 32) && !self.id.is_nil()
    }

    pub(crate) fn matches(&self, link: &LinkedReference) -> bool {
        self.kind == link.kind && self.id == link.id
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectorySort {
    UpdatedDesc,
    CreatedDesc,
    TitleAsc,
    TitleDesc,
}

#[derive(Clone, Debug, Default)]
pub struct DirectoryQuery {
    pub q: Option<String>,
    pub category: Option<String>,
    /// Omit to use the whole-directory permission; set both selectors together.
    pub reference: Option<Reference>,
    pub media_type: Option<MediaType>,
    pub sort: Option<DirectorySort>,
    pub limit: Option<u16>,
    /// Owner-issued opaque cursor; continue even after a short or empty page.
    pub cursor: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct DirectoryPage {
    pub items: Vec<Document>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Document {
    #[serde(deserialize_with = "non_nil_uuid")]
    pub document_id: Uuid,
    pub title: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub description: Option<String>,
    #[serde(deserialize_with = "nullable_category")]
    pub category: Option<String>,
    pub revision: NonZeroU64,
    pub current: CurrentVersion,
    pub references: Vec<LinkedReference>,
    #[serde(deserialize_with = "timestamp")]
    pub created_at: OffsetDateTime,
    #[serde(deserialize_with = "timestamp")]
    pub updated_at: OffsetDateTime,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CurrentVersion {
    pub version: NonZeroU64,
    pub file_name: String,
    pub media_type: MediaType,
    pub size_bytes: NonZeroU64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LinkedReference {
    #[serde(deserialize_with = "entity_kind")]
    pub kind: String,
    #[serde(deserialize_with = "non_nil_uuid")]
    pub id: Uuid,
    #[serde(deserialize_with = "timestamp")]
    pub linked_at: OffsetDateTime,
}

/// Omitted fields stay unchanged. Set description or category to an empty
/// string to clear it. This revision is independent of the file version.
#[derive(Clone, Debug, Serialize)]
pub struct DocumentPatch {
    pub expected_revision: NonZeroU64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
}

impl DocumentPatch {
    pub(crate) fn is_valid(&self) -> bool {
        (self.title.is_some() || self.description.is_some() || self.category.is_some())
            && self
                .title
                .as_deref()
                .is_none_or(|value| text_length(value.trim(), 200))
            && self
                .description
                .as_deref()
                .is_none_or(|value| value.trim().chars().count() <= 2000)
            && self.category.as_deref().is_none_or(|value| {
                let code = value.trim();
                code.is_empty() || valid_code(code, 40)
            })
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct CreateCategory {
    pub code: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl CreateCategory {
    pub(crate) fn is_valid(&self) -> bool {
        valid_code(&self.code, 40)
            && text_length(self.name.trim(), 100)
            && self
                .description
                .as_deref()
                .is_none_or(|value| value.trim().chars().count() <= 500)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Category {
    #[serde(deserialize_with = "category_code")]
    pub code: String,
    pub name: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub description: Option<String>,
    #[serde(deserialize_with = "timestamp")]
    pub created_at: OffsetDateTime,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct AuditQuery {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u16>,
    /// Opaque cursor from the preceding page for the same document and scope.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct AuditPage {
    pub items: Vec<AuditEntry>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AuditEntry {
    #[serde(deserialize_with = "timestamp")]
    pub at: OffsetDateTime,
    #[serde(deserialize_with = "non_nil_uuid")]
    pub actor_id: Uuid,
    pub action: String,
    pub outcome: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub reason: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub version: Option<NonZeroU64>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct VersionEvidence {
    #[serde(deserialize_with = "non_nil_uuid")]
    pub document_id: Uuid,
    pub version: NonZeroU64,
    pub file_name: String,
    pub media_type: MediaType,
    pub size_bytes: NonZeroU64,
    pub sha256: Sha256,
    #[serde(deserialize_with = "timestamp")]
    pub released_at: OffsetDateTime,
    #[serde(deserialize_with = "non_nil_uuid")]
    pub released_by: Uuid,
}

#[derive(Clone, Debug, Serialize)]
pub struct NewDocument {
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    pub references: Vec<Reference>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(untagged)]
pub enum UploadTarget {
    NewDocument {
        document: NewDocument,
    },
    NewVersion {
        document_id: Uuid,
        expected_version: NonZeroU64,
    },
}

#[derive(Clone, Debug, Serialize)]
pub struct StageUpload {
    pub command_id: String,
    #[serde(flatten)]
    pub target: UploadTarget,
    pub file_name: String,
    pub media_type: MediaType,
    pub size_bytes: NonZeroU64,
    pub sha256: Sha256,
}

impl StageUpload {
    pub(crate) fn validate(&self) -> Result<(), Error> {
        let valid_target = match &self.target {
            UploadTarget::NewDocument { document } => {
                text_length(&document.title, 200)
                    && document
                        .description
                        .as_deref()
                        .is_none_or(|value| text_length(value, 2000))
                    && document
                        .category
                        .as_deref()
                        .is_none_or(|value| valid_code(value, 40))
                    && (1..=10).contains(&document.references.len())
                    && document.references.iter().all(Reference::is_valid)
            }
            UploadTarget::NewVersion {
                document_id,
                expected_version,
            } => !document_id.is_nil() && expected_version.get() < i64::MAX as u64,
        };
        let valid_command = (1..=64).contains(&self.command_id.len())
            && self
                .command_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b));
        if !valid_target || !valid_command || !text_length(&self.file_name, 255) {
            return Err(Error::InvalidRequest);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum UploadState {
    Staged,
    Stored,
    Released,
    Rejected,
    Expired,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UploadEvidence {
    #[serde(deserialize_with = "non_nil_uuid")]
    pub upload_id: Uuid,
    #[serde(deserialize_with = "non_nil_uuid")]
    pub document_id: Uuid,
    pub state: UploadState,
    pub expected_version: u64,
    pub file_name: String,
    pub media_type: MediaType,
    pub size_bytes: NonZeroU64,
    pub sha256: Sha256,
    pub(crate) content_path: String,
    #[serde(deserialize_with = "timestamp")]
    pub expires_at: OffsetDateTime,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub version: Option<NonZeroU64>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub reason: Option<String>,
}

pub(crate) fn valid_code(value: &str, max_len: usize) -> bool {
    let mut bytes = value.bytes();
    value.len() <= max_len
        && bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn text_length(value: &str, max_chars: usize) -> bool {
    (1..=max_chars).contains(&value.chars().count())
}

pub(crate) fn non_nil_uuid<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Uuid, D::Error> {
    let id = Uuid::deserialize(deserializer)?;
    if id.is_nil() {
        return Err(de::Error::custom("expected a non-nil ID"));
    }
    Ok(id)
}

fn entity_kind<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let kind = String::deserialize(deserializer)?;
    if !valid_code(&kind, 32) {
        return Err(de::Error::custom("invalid entity kind"));
    }
    Ok(kind)
}

fn category_code<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let code = String::deserialize(deserializer)?;
    if !valid_code(&code, 40) {
        return Err(de::Error::custom("invalid category"));
    }
    Ok(code)
}

fn nullable_category<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    let category = Option::<String>::deserialize(deserializer)?;
    if category
        .as_deref()
        .is_some_and(|value| !valid_code(value, 40))
    {
        return Err(de::Error::custom("invalid category"));
    }
    Ok(category)
}

pub(crate) fn timestamp<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<OffsetDateTime, D::Error> {
    let value = String::deserialize(deserializer)?;
    OffsetDateTime::parse(&value, &Rfc3339).map_err(de::Error::custom)
}
