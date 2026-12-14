use crate::{
    Client, Error, MediaType, ROOT, ScopedEvidence, Sha256, Version, types::non_nil_uuid,
    validate_id, validate_revision, write_request,
};
use erp4us_owner_http::{Method, hyper_transport::RequestBody};
use serde::{Deserialize, Deserializer};
use std::{
    fmt,
    num::{NonZeroU32, NonZeroU64},
};
use uuid::Uuid;

const MAX_REPLY_BYTES: usize = 32 * 1024;

pub type MailEvidence = ScopedEvidence<PurchaseOrderMailEvidence>;

/// Read-only evidence for one linked purchase order and immutable file version.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PurchaseOrderMailEvidence {
    pub document_id: Uuid,
    pub version: NonZeroU64,
    pub purchase_order_id: Uuid,
    pub sha256: Sha256,
    pub media_type: MediaType,
    pub extraction: MailExtraction,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum MailExtraction {
    TextAvailable(PlainMailText),
    AmbiguousPlainText,
    MalformedMail,
    MailTooLarge,
    TextTooLarge,
    UnsupportedMsg,
    UnsupportedMediaType,
    NoPlainText,
    UnsupportedEncoding,
    BinaryText,
}

#[derive(Clone, Eq, PartialEq)]
pub struct PlainMailText {
    /// One-based position in MIME tree order.
    pub mime_part: NonZeroU32,
    text: String,
}

impl PlainMailText {
    /// Untrusted evidence: display as inert text and preserve these exact
    /// bytes if submitting a separately reviewed, mail-backed confirmation.
    pub fn as_str(&self) -> &str {
        &self.text
    }
}

impl fmt::Debug for PlainMailText {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.debug_struct("PlainMailText")
            .field("mime_part", &self.mime_part)
            .finish_non_exhaustive()
    }
}

impl Client<'_> {
    /// Ask Documents to extract from exactly this version. The owner checks
    /// the current purchase-order link and all applicable read grants.
    pub async fn purchase_order_mail_evidence(
        &self,
        version: &Version,
        purchase_order_id: Uuid,
    ) -> Result<MailEvidence, Error> {
        self.require_scope(version)?;
        let expected = version.evidence();
        validate_revision(expected.document_id, expected.version)?;
        validate_id(purchase_order_id)?;
        let path = format!(
            "{ROOT}/{}/versions/{}/purchase-orders/{purchase_order_id}/mail-evidence",
            expected.document_id, expected.version
        );
        let reply = self
            .exchange(
                write_request(Method::Get, path, RequestBody::Empty),
                MAX_REPLY_BYTES,
                &[200],
            )
            .await?;
        let wire: Evidence = reply
            .message
            .decode_no_store_json(MAX_REPLY_BYTES)
            .map_err(|_| Error::InvalidResponse)?;
        if wire.document_id != expected.document_id
            || wire.version != expected.version
            || wire.purchase_order_id != purchase_order_id
            || wire.sha256 != expected.sha256
            || wire.media_type != expected.media_type
        {
            return Err(Error::InvalidResponse);
        }
        Ok(self.scoped(wire.checked()?))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
    #[serde(deserialize_with = "non_nil_uuid")]
    document_id: Uuid,
    version: NonZeroU64,
    #[serde(deserialize_with = "non_nil_uuid")]
    purchase_order_id: Uuid,
    sha256: Sha256,
    media_type: MediaType,
    status: Status,
    #[serde(default, deserialize_with = "present")]
    mime_part: Option<NonZeroU32>,
    #[serde(default, deserialize_with = "present")]
    text: Option<String>,
}

fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(input: D) -> Result<Option<T>, D::Error> {
    T::deserialize(input).map(Some)
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    TextAvailable,
    AmbiguousPlainText,
    MalformedMail,
    MailTooLarge,
    TextTooLarge,
    UnsupportedMsg,
    UnsupportedMediaType,
    NoPlainText,
    UnsupportedEncoding,
    BinaryText,
}

impl Evidence {
    fn checked(self) -> Result<PurchaseOrderMailEvidence, Error> {
        let extraction = match (self.media_type, self.status, self.mime_part, self.text) {
            (MediaType::Eml, Status::TextAvailable, Some(mime_part), Some(text))
                if mime_part.get() <= 32 && valid_text(&text) =>
            {
                MailExtraction::TextAvailable(PlainMailText { mime_part, text })
            }
            (MediaType::Eml, Status::AmbiguousPlainText, None, None) => {
                MailExtraction::AmbiguousPlainText
            }
            (MediaType::Eml, Status::MalformedMail, None, None) => MailExtraction::MalformedMail,
            (MediaType::Eml, Status::MailTooLarge, None, None) => MailExtraction::MailTooLarge,
            (MediaType::Eml, Status::TextTooLarge, None, None) => MailExtraction::TextTooLarge,
            (MediaType::Msg, Status::UnsupportedMsg, None, None) => MailExtraction::UnsupportedMsg,
            (media, Status::UnsupportedMediaType, None, None)
                if !matches!(media, MediaType::Eml | MediaType::Msg) =>
            {
                MailExtraction::UnsupportedMediaType
            }
            (MediaType::Eml, Status::NoPlainText, None, None) => MailExtraction::NoPlainText,
            (MediaType::Eml, Status::UnsupportedEncoding, None, None) => {
                MailExtraction::UnsupportedEncoding
            }
            (MediaType::Eml, Status::BinaryText, None, None) => MailExtraction::BinaryText,
            _ => return Err(Error::InvalidResponse),
        };
        Ok(PurchaseOrderMailEvidence {
            document_id: self.document_id,
            version: self.version,
            purchase_order_id: self.purchase_order_id,
            sha256: self.sha256,
            media_type: self.media_type,
            extraction,
        })
    }
}

fn valid_text(text: &str) -> bool {
    text.len() <= 4096
        && !text.trim_ascii().is_empty()
        && text.lines().count() <= 32
        && text
            .lines()
            .all(|line| !line.chars().any(|ch| ch != '\t' && ch.is_control()))
}
