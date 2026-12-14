//! Application diagnostics OpenAPI 1.2.0.

use serde::{Deserialize, Deserializer, de};
use uuid::Uuid;

#[derive(Deserialize)]
pub struct ApplicationHealth {
    pub observed_at_unix_ms: u64,
    pub application_checks: Vec<ApplicationCheck>,
    pub jetstream: JetStream,
    #[serde(default, deserialize_with = "present")]
    pub article_relay_heartbeat: Option<ArticleRelayHeartbeat>,
}

#[derive(Deserialize)]
pub struct ApplicationCheck {
    pub service: ApplicationService,
    pub readiness: Readiness,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum ApplicationService {
    MasterData,
    Manufacturing,
    Jetstream,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Readiness {
    Ready,
    Unready,
    Unreachable,
}

#[derive(Deserialize)]
pub struct JetStream {
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub stream: Option<StreamCounters>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub consumer: Option<ConsumerCounters>,
    #[serde(default, deserialize_with = "present")]
    pub pipeline_consumers: Option<PipelineConsumers>,
}

// These fields can be omitted by the owner but cannot be null when present.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    value: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(value).map(Some)
}

#[derive(Deserialize)]
pub struct StreamCounters {
    pub messages: u64,
    pub bytes: u64,
}

#[derive(Deserialize)]
pub struct ConsumerCounters {
    pub pending: u64,
    pub ack_pending: u64,
    pub redelivered: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PipelineConsumers {
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub inventory_sales: Option<ConsumerCounters>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub procurement_material_plans: Option<ConsumerCounters>,
}

#[derive(Deserialize)]
pub struct ArticleRelayHeartbeat {
    pub state: HeartbeatState,
    #[serde(deserialize_with = "heartbeat_interval")]
    pub interval_seconds: Option<u16>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub instance_id: Option<Uuid>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub age_seconds: Option<u64>,
}

fn heartbeat_interval<'de, D: Deserializer<'de>>(value: D) -> Result<Option<u16>, D::Error> {
    let seconds = Option::<u16>::deserialize(value)?;
    if seconds.is_some_and(|seconds| seconds > 3600) {
        return Err(de::Error::custom("invalid heartbeat interval"));
    }
    Ok(seconds)
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum HeartbeatState {
    Waiting,
    Fresh,
    Stale,
    Disabled,
    Unavailable,
}
