use crate::Capability;
use serde::{Deserialize, Deserializer, Serialize, de};
use std::{fmt, str::FromStr};

/// Required for both reading and replacing the policy in the selected scope.
pub const MODEL_ADMIN_PERMISSION: &str = "registry.workspace-model.admin";
/// Required in addition to [`MODEL_ADMIN_PERMISSION`] for replacement.
pub const POLICY_WRITE_PERMISSION: &str = "registry.workspace-model.policy.write";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct Policy {
    pub revision: PolicyRevision,
    /// `None` means no policy has been saved yet.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub saved: Option<PolicySelection>,
    /// Currently routed roles. This does not assert provider health or budget admission.
    pub active: PolicyRoutes,
    pub state: PolicyState,
    pub available_profiles: Vec<AvailableProfile>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum PolicyState {
    Disabled,
    Active,
    /// Registry kept routing off after host drift or invalid saved selections.
    ReviewRequired,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct AvailableProfile {
    pub profile_id: ProfileId,
    pub capability: Capability,
    /// Empty when no role can select this profile.
    #[serde(deserialize_with = "eligible_roles")]
    pub eligible_roles: Vec<EditableRole>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum EditableRole {
    Assistant,
    Reasoning,
}

fn eligible_roles<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<EditableRole>, D::Error> {
    let roles = Vec::deserialize(deserializer)?;
    match roles.as_slice() {
        [] | [_] => Ok(roles),
        [first, second] if first != second => Ok(roles),
        _ => Err(de::Error::custom("duplicate eligible model roles")),
    }
}

/// Opaque compare-and-swap token. Carry it unchanged from the owner response
/// for the same peer and scope; it has no ordering or authorization semantics.
#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(try_from = "String")]
pub struct PolicyRevision(String);

impl TryFrom<String> for PolicyRevision {
    type Error = PolicyInputError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.len() == 64
            && value
                .bytes()
                .all(|byte| b"0123456789abcdef".contains(&byte))
        {
            Ok(Self(value))
        } else {
            Err(PolicyInputError::InvalidRevision)
        }
    }
}

impl fmt::Debug for PolicyRevision {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("PolicyRevision(..)")
    }
}

/// Identifier of a host-provisioned profile, never a provider address.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(try_from = "String")]
pub struct ProfileId(String);

impl ProfileId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ProfileId {
    type Error = PolicyInputError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.len() <= 64
            && value
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
        {
            Ok(Self(value))
        } else {
            Err(PolicyInputError::InvalidProfileId)
        }
    }
}

impl FromStr for ProfileId {
    type Err = PolicyInputError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::try_from(value.to_owned())
    }
}

/// Complete routing. An omitted role is unrouted. Reasoning never falls back
/// to the assistant route.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyRoutes {
    #[serde(
        default,
        deserialize_with = "present_profile",
        skip_serializing_if = "Option::is_none"
    )]
    pub assistant: Option<ProfileId>,
    #[serde(
        default,
        deserialize_with = "present_profile",
        skip_serializing_if = "Option::is_none"
    )]
    pub reasoning: Option<ProfileId>,
}

fn present_profile<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<ProfileId>, D::Error> {
    ProfileId::deserialize(deserializer).map(Some)
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(try_from = "Selection")]
pub struct PolicySelection {
    enabled: bool,
    routes: PolicyRoutes,
}

impl PolicySelection {
    pub fn new(enabled: bool, routes: PolicyRoutes) -> Result<Self, PolicyInputError> {
        if enabled && routes.assistant.is_none() {
            return Err(PolicyInputError::MissingAssistantRoute);
        }
        Ok(Self { enabled, routes })
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn routes(&self) -> &PolicyRoutes {
        &self.routes
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    enabled: bool,
    routes: PolicyRoutes,
}

impl TryFrom<Selection> for PolicySelection {
    type Error = PolicyInputError;

    fn try_from(selection: Selection) -> Result<Self, Self::Error> {
        Self::new(selection.enabled, selection.routes)
    }
}

/// One explicit replacement of the entire policy.
#[derive(Debug, Serialize)]
pub struct ReplacePolicy {
    expected_revision: PolicyRevision,
    enabled: bool,
    routes: PolicyRoutes,
}

impl ReplacePolicy {
    pub fn new(expected_revision: PolicyRevision, selection: PolicySelection) -> Self {
        Self {
            expected_revision,
            enabled: selection.enabled,
            routes: selection.routes,
        }
    }
}

/// Invalid input shape. The rejected input is never included.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum PolicyInputError {
    InvalidRevision,
    InvalidProfileId,
    MissingAssistantRoute,
}

impl fmt::Display for PolicyInputError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::InvalidRevision => "invalid Registry model policy revision",
            Self::InvalidProfileId => "invalid Registry model profile identifier",
            Self::MissingAssistantRoute => "an enabled Registry policy needs an assistant route",
        })
    }
}

impl std::error::Error for PolicyInputError {}
