//! Scoped notification facts over NATS and an opt-in Registry inbox client.
//! See the crate README for the required owner and broker trust boundaries.

mod binding;
pub use binding::{Binding, Correlation, Error};

#[cfg(feature = "hyper-transport")]
pub mod inbox;

use erp4us_messaging::{Contract, Delivery, Error as WireError, Kind, Layer, Route};
use serde::{Deserialize, Deserializer, Serialize};
use std::{collections::BTreeSet, marker::PhantomData};
use uuid::Uuid;

const VERSION: &str = "1.0.0";

/// Register one owner domain and channel with a reviewed code/parameter/link catalog.
pub trait Producer {
    const DOMAIN: &'static str;
    const CHANNEL: Channel;

    fn accepts(details: &Details) -> bool;
}

#[derive(Clone, Copy)]
pub enum Channel {
    Business,
    CriticalDiagnostics,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Category {
    TechnicalAlert,
    BusinessAlert,
    Task,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Severity {
    Info,
    Success,
    Warning,
    Error,
    Critical,
}

/// An owner-defined link kind and ordered identifiers. Never a URL.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntityRef {
    pub kind: String,
    #[serde(deserialize_with = "entity_ids")]
    pub ids: Vec<Uuid>,
}

/// Locale-neutral substitutions. Free text and arbitrary JSON are deliberately excluded.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ParameterValue {
    Count(u32),
    Flag(bool),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Parameter {
    pub name: String,
    pub value: ParameterValue,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Details {
    pub code: String,
    pub category: Category,
    pub severity: Severity,
    pub entity: EntityRef,
    pub parameters: Vec<Parameter>,
    /// Stable logical occurrence ID, independent of the transport message ID.
    #[serde(deserialize_with = "occurrence_id")]
    pub deduplication_key: Uuid,
}

/// The payload stored in an envelope. Use [`Binding`] for authorized I/O.
#[derive(Serialize, Deserialize)]
#[serde(transparent, bound = "")]
pub struct Notification<P>(Details, #[serde(skip)] PhantomData<fn() -> P>);

impl<P> Notification<P> {
    pub fn details(&self) -> &Details {
        &self.0
    }
}

impl<P: Producer> Contract for Notification<P> {
    const ROUTE: Route<'static> = Route {
        layer: match P::CHANNEL {
            Channel::Business => Layer::Business,
            Channel::CriticalDiagnostics => Layer::Diagnostics,
        },
        domain: P::DOMAIN,
        kind: Kind::Event,
        resource: "notification",
        action: match P::CHANNEL {
            Channel::Business => "raised",
            Channel::CriticalDiagnostics => "critical",
        },
    };
    const SCHEMA_VERSION: &'static str = VERSION;
    const PROTOCOL_SUPPORT: &'static str = "=1.0.0";
    const SCHEMA_SUPPORT: &'static str = "=1.0.0";
    const DELIVERY: Delivery = Delivery::JetStream(match P::CHANNEL {
        Channel::Business => "ERP4US_BUSINESS_EVENTS_V1",
        Channel::CriticalDiagnostics => "ERP4US_DIAGNOSTICS_CRITICAL_V1",
    });

    fn validate(&self) -> Result<(), WireError> {
        let details = self.details();
        let channel_matches = match P::CHANNEL {
            Channel::Business => {
                matches!(details.category, Category::BusinessAlert | Category::Task)
            }
            Channel::CriticalDiagnostics => {
                details.category == Category::TechnicalAlert
                    && details.severity == Severity::Critical
            }
        };
        if !channel_matches
            || details.code.len() > 127
            || !details.code.split('.').all(token)
            || !token(&details.entity.kind)
            || !(1..=3).contains(&details.entity.ids.len())
            || details.entity.ids.iter().any(Uuid::is_nil)
            || details.deduplication_key.is_nil()
            || details.parameters.len() > 8
        {
            return Err(WireError::InvalidEnvelope("notification payload"));
        }
        let mut names = BTreeSet::new();
        for parameter in &details.parameters {
            if !token(&parameter.name) || !names.insert(&parameter.name) {
                return Err(WireError::InvalidEnvelope("notification parameters"));
            }
        }
        if !P::accepts(details) {
            return Err(WireError::InvalidEnvelope("notification catalog"));
        }
        Ok(())
    }
}

fn token(value: &str) -> bool {
    (1..=63).contains(&value.len())
        && value.as_bytes()[0].is_ascii_lowercase()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

#[derive(Deserialize)]
#[serde(try_from = "String")]
struct CanonicalId(Uuid);

impl TryFrom<String> for CanonicalId {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let id = Uuid::try_parse(&value).map_err(|_| "invalid notification identifier")?;
        if id.to_string() != value {
            return Err("invalid notification identifier");
        }
        Ok(Self(id))
    }
}

fn entity_ids<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Uuid>, D::Error> {
    Ok(Vec::<CanonicalId>::deserialize(deserializer)?
        .into_iter()
        .map(|id| id.0)
        .collect())
}

fn occurrence_id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Uuid, D::Error> {
    Ok(CanonicalId::deserialize(deserializer)?.0)
}
