use crate::{ValidationError, check, check_id, id, nullable_id, valid_code, valid_name};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// One positive, signed 32-bit revision shared by a warehouse and its locations.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(try_from = "i32", into = "i32")]
pub struct LayoutRevision(i32);

impl LayoutRevision {
    pub fn new(value: i32) -> Result<Self, ValidationError> {
        Self::try_from(value)
    }

    pub fn get(self) -> i32 {
        self.0
    }

    pub(crate) fn follows(self, previous: Self) -> bool {
        previous.0.checked_add(1) == Some(self.0)
    }
}

impl TryFrom<i32> for LayoutRevision {
    type Error = ValidationError;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        check(value > 0, ValidationError::Revision)?;
        Ok(Self(value))
    }
}

impl From<LayoutRevision> for i32 {
    fn from(revision: LayoutRevision) -> Self {
        revision.get()
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Warehouse {
    #[serde(deserialize_with = "id")]
    pub id: Uuid,
    pub code: String,
    pub name: String,
    pub active: bool,
    pub revision: LayoutRevision,
    pub linked_existing: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Location {
    #[serde(deserialize_with = "id")]
    pub id: Uuid,
    pub code: String,
    pub name: String,
    #[serde(deserialize_with = "nullable_id")]
    pub parent_id: Option<Uuid>,
    pub active: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct LocationDetail {
    #[serde(flatten)]
    pub location: Location,
    pub warehouse_revision: LayoutRevision,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CreateWarehouse {
    pub code: String,
    pub name: String,
    #[serde(
        default,
        deserialize_with = "nullable_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub adopt_warehouse_id: Option<Uuid>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateWarehouse {
    pub expected_revision: LayoutRevision,
    pub name: String,
    pub active: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CreateLocation {
    pub expected_revision: LayoutRevision,
    pub code: String,
    pub name: String,
    #[serde(
        default,
        deserialize_with = "nullable_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub parent_id: Option<Uuid>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateLocation {
    pub expected_revision: LayoutRevision,
    pub name: String,
    pub active: bool,
    /// `None` moves the location to the root; it does not preserve the old parent.
    #[serde(
        default,
        deserialize_with = "nullable_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub parent_id: Option<Uuid>,
}

pub(crate) fn check_layout_input(
    code: Option<&str>,
    name: &str,
    related_id: Option<Uuid>,
) -> Result<(), ValidationError> {
    if let Some(code) = code {
        check(valid_code(code), ValidationError::Code)?;
    }
    check(valid_name(name), ValidationError::Name)?;
    if let Some(id) = related_id {
        check_id(id)?;
    }
    Ok(())
}
