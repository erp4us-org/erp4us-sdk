//! Operator bindings for Registry's `workspace-models-v1` contract.

mod budget;
#[cfg(feature = "hyper-transport")]
mod client;
mod policy;

pub use budget::{Budget, BudgetState, BudgetUnknownReason, Currency, Euro};
#[cfg(feature = "hyper-transport")]
pub use client::{Client, Error};
pub use erp4us_owner_http::Scope;
#[cfg(feature = "hyper-transport")]
pub use erp4us_owner_http::hyper_transport::{Error as TransportError, HeaderValue, Peer};
pub use policy::{
    AvailableProfile, EditableRole, MODEL_ADMIN_PERMISSION, POLICY_WRITE_PERMISSION, Policy,
    PolicyInputError, PolicyRevision, PolicyRoutes, PolicySelection, PolicyState, ProfileId,
    ReplacePolicy,
};

use serde::{Deserialize, Deserializer, de};
use std::num::NonZeroU32;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct Status {
    pub configuration_management: ConfigurationManagement,
    pub configuration_file: ConfigurationFile,
    /// `None` means Registry started without model configuration.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub effective: Option<EffectiveModel>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ConfigurationManagement {
    OperatorFileRestart,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ConfigurationFile {
    NotConfigured,
    Unchanged,
    RestartRequired,
    Unavailable,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct EffectiveModel {
    pub endpoint_policy: EndpointPolicy,
    /// One profile per role, in fast, assistant, reasoning, embedding order.
    #[serde(deserialize_with = "ordered_profiles")]
    pub profiles: [Profile; 4],
    pub budget: Budget,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum EndpointPolicy {
    LoopbackNoUpstream,
    TrustedHttps,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Fast,
    Assistant,
    Reasoning,
    Embedding,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct Profile {
    pub role: Role,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub profile_id: Option<String>,
    pub configured: bool,
    /// Startup validation and wiring only; this does not assert provider health.
    pub usable: bool,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub reason: Option<ProfileReason>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub capability: Option<Capability>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub provider: Option<Provider>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub embedding_dimensions: Option<u32>,
    pub connection_test_available: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ProfileReason {
    Disabled,
    Unrouted,
    AdapterUnavailable,
    Policy,
    MissingProfile,
    UnsupportedCapability,
    InvalidProvider,
    InvalidSecret,
    InvalidTrustAnchor,
    MissingEmbeddingSettings,
    InvalidEmbeddingSettings,
    IncompatibleIndex,
    InvalidLimits,
    InvalidBudget,
    MissingLedger,
    LedgerLocked,
    LedgerUnsettled,
    PublicDemoPaidDisabled,
    UnknownCost,
    InvalidPrice,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    Text,
    StructuredProposal,
    Embedding,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct Provider {
    pub protocol: ProviderProtocol,
    pub model: String,
    pub max_input_tokens: NonZeroU32,
    pub json_mode: bool,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub secret_reference: Option<SecretReference>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ProviderProtocol {
    OpenaiCompatible,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum SecretReference {
    OperatorFile,
}

fn ordered_profiles<'de, D: Deserializer<'de>>(deserializer: D) -> Result<[Profile; 4], D::Error> {
    let profiles = <[Profile; 4]>::deserialize(deserializer)?;
    if profiles.each_ref().map(|profile| profile.role)
        != [
            Role::Fast,
            Role::Assistant,
            Role::Reasoning,
            Role::Embedding,
        ]
    {
        return Err(de::Error::custom("invalid Registry profile order"));
    }
    if profiles
        .iter()
        .any(|profile| profile.usable != profile.reason.is_none())
    {
        return Err(de::Error::custom("inconsistent Registry profile state"));
    }
    Ok(profiles)
}
