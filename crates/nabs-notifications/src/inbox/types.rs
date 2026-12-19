use crate::{CanonicalId, Category, Severity};
use serde::{Deserialize, Deserializer, de::Error as _};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use super::Error;

/// Opaque live-page position. It carries no authorization.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(try_from = "String")]
pub struct Cursor(String);

impl Cursor {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Cursor {
    type Error = Error;

    fn try_from(value: String) -> Result<Self, Error> {
        if !(1..=64).contains(&value.len()) {
            return Err(Error::InvalidCursor);
        }
        Ok(Self(value))
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub items: Vec<Notification>,
    /// Explicit null means there is no continuation on this observation.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub next_cursor: Option<Cursor>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(try_from = "CountFields")]
pub struct Count {
    pub total: u16,
    pub unread: u16,
    /// Older retained alerts were excluded; unread may be a lower bound.
    pub truncated: bool,
}

#[derive(Deserialize)]
struct CountFields {
    total: u16,
    unread: u16,
    truncated: bool,
}

impl TryFrom<CountFields> for Count {
    type Error = Error;

    fn try_from(fields: CountFields) -> Result<Self, Error> {
        let CountFields {
            total,
            unread,
            truncated,
        } = fields;
        if total > 1000 || unread > total {
            return Err(Error::InvalidResponse);
        }
        Ok(Self {
            total,
            unread,
            truncated,
        })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
pub enum Code {
    #[serde(rename = "inventory.material-shortage")]
    InventoryMaterialShortage,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum PersonalState {
    Unread,
    Read,
    Acknowledged,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Notification {
    #[serde(deserialize_with = "id")]
    pub id: Uuid,
    pub code: Code,
    #[serde(deserialize_with = "category")]
    pub category: Category,
    #[serde(deserialize_with = "severity")]
    pub severity: Severity,
    #[serde(deserialize_with = "instant")]
    pub occurred_at: OffsetDateTime,
    #[serde(deserialize_with = "id")]
    pub correlation_id: Uuid,
    pub parameters: Parameters,
    pub evidence: Evidence,
    pub state: PersonalState,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Parameters {
    #[serde(deserialize_with = "material_count")]
    pub uncovered_materials: u16,
}

/// A frozen Inventory material-shortages read. Registry supplies the link;
/// Inventory authorizes retrieval separately. Resolving the path has no effect
/// on personal state or business records.
#[derive(Debug, Deserialize)]
#[serde(try_from = "EvidenceFields")]
pub struct Evidence {
    order_id: Uuid,
    line_id: Uuid,
    plan_id: Uuid,
}

impl Evidence {
    pub fn order_id(&self) -> Uuid {
        self.order_id
    }

    pub fn line_id(&self) -> Uuid {
        self.line_id
    }

    pub fn plan_id(&self) -> Uuid {
        self.plan_id
    }

    /// Relative GET path for a trusted Inventory peer in the original scope.
    pub fn path(&self) -> String {
        let Self {
            order_id,
            line_id,
            plan_id,
        } = self;
        format!("/v1/inventory/reservations/{order_id}/{line_id}/material-plan/{plan_id}/shortages")
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EvidenceFields {
    #[serde(rename = "kind")]
    _kind: EvidenceKind,
    #[serde(deserialize_with = "id")]
    order_id: Uuid,
    #[serde(deserialize_with = "id")]
    line_id: Uuid,
    #[serde(deserialize_with = "id")]
    plan_id: Uuid,
    path: String,
}

#[derive(Deserialize)]
enum EvidenceKind {
    #[serde(rename = "frozen-material-shortages")]
    FrozenMaterialShortages,
}

impl TryFrom<EvidenceFields> for Evidence {
    type Error = Error;

    fn try_from(fields: EvidenceFields) -> Result<Self, Error> {
        let link = Self {
            order_id: fields.order_id,
            line_id: fields.line_id,
            plan_id: fields.plan_id,
        };
        if fields.path != link.path() {
            return Err(Error::InvalidResponse);
        }
        Ok(link)
    }
}

fn id<'de, D: Deserializer<'de>>(decoder: D) -> Result<Uuid, D::Error> {
    let CanonicalId(id) = CanonicalId::deserialize(decoder)?;
    if id.is_nil() {
        return Err(D::Error::custom("nil inbox identifier"));
    }
    Ok(id)
}

fn category<'de, D: Deserializer<'de>>(decoder: D) -> Result<Category, D::Error> {
    match Category::deserialize(decoder)? {
        Category::BusinessAlert => Ok(Category::BusinessAlert),
        _ => Err(D::Error::custom("invalid inbox category")),
    }
}

fn severity<'de, D: Deserializer<'de>>(decoder: D) -> Result<Severity, D::Error> {
    match Severity::deserialize(decoder)? {
        Severity::Warning => Ok(Severity::Warning),
        _ => Err(D::Error::custom("invalid inbox severity")),
    }
}

fn material_count<'de, D: Deserializer<'de>>(decoder: D) -> Result<u16, D::Error> {
    let count = u16::deserialize(decoder)?;
    if !(1..=256).contains(&count) {
        return Err(D::Error::custom("invalid uncovered material count"));
    }
    Ok(count)
}

fn instant<'de, D: Deserializer<'de>>(decoder: D) -> Result<OffsetDateTime, D::Error> {
    let value = String::deserialize(decoder)?;
    OffsetDateTime::parse(&value, &Rfc3339).map_err(|_| D::Error::custom("invalid occurrence time"))
}
