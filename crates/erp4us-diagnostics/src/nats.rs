//! Platform NATS diagnostics from Diagnostics OpenAPI 1.3.0.

use crate::{ObservationWindow, Readiness};
use serde::Deserialize;
use std::{num::NonZeroU64, time::Duration};

const VALIDITY: Duration = Duration::from_secs(10);
const CONSUMERS: [NatsConsumerName; 3] = [
    NatsConsumerName::ArticleReceipts,
    NatsConsumerName::InventorySalesV1,
    NatsConsumerName::ProcurementMaterialPlansV1,
];

/// A point-in-time broker observation. Recheck freshness before presenting it.
#[derive(Debug, Deserialize)]
#[serde(try_from = "WireReport")]
pub struct NatsReport {
    window: ObservationWindow,
    snapshot: NatsSnapshot,
}

impl NatsReport {
    pub fn window(&self) -> ObservationWindow {
        self.window
    }

    /// Get current evidence using a Unix clock synchronized with Diagnostics.
    pub fn snapshot_at(&self, now_unix_ms: u64) -> Option<&NatsSnapshot> {
        self.window.contains(now_unix_ms).then_some(&self.snapshot)
    }

    /// Get current evidence without relying on synchronized clocks. Measure
    /// `elapsed_since_request_start` on a monotonic clock starting before the
    /// request. This conservatively includes network and probe time.
    pub fn snapshot_after(&self, elapsed_since_request_start: Duration) -> Option<&NatsSnapshot> {
        (elapsed_since_request_start < self.window.validity()).then_some(&self.snapshot)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireReport {
    observed_at_unix_ms: u64,
    expires_at_unix_ms: u64,
    server: NatsServerObservation,
    jetstream: NatsJetStreamObservation,
    unobserved: NatsUnobserved,
}

impl TryFrom<WireReport> for NatsReport {
    type Error = &'static str;

    fn try_from(report: WireReport) -> Result<Self, Self::Error> {
        let window = ObservationWindow::new(report.observed_at_unix_ms, report.expires_at_unix_ms)
            .filter(|window| window.validity() == VALIDITY)
            .ok_or("invalid NATS observation timestamps")?;
        if report
            .jetstream
            .consumers
            .each_ref()
            .map(|consumer| consumer.name)
            != CONSUMERS
        {
            return Err("invalid NATS consumer order");
        }
        Ok(Self {
            window,
            snapshot: NatsSnapshot {
                server: report.server,
                jetstream: report.jetstream,
                unobserved: report.unobserved,
            },
        })
    }
}

/// Independent probes from one sample, with no atomicity guarantee.
#[derive(Debug)]
pub struct NatsSnapshot {
    pub server: NatsServerObservation,
    pub jetstream: NatsJetStreamObservation,
    pub unobserved: NatsUnobserved,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NatsServerObservation {
    pub state: NatsReachability,
    /// The Diagnostics observer's connection, not a broker-wide measurement.
    pub observer_connection: NatsObserverConnection,
    /// Includes initial connection. Resets on Diagnostics restart.
    pub observer_successful_connections: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum NatsReachability {
    Reachable,
    Unknown,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum NatsObserverConnection {
    Pending,
    Connected,
    Disconnected,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NatsJetStreamObservation {
    pub readiness: Readiness,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub account_storage: Option<NatsAccountStorage>,
    pub stream: ResourceObservation<NatsStreamName, NatsStreamMetrics>,
    pub consumers: [ResourceObservation<NatsConsumerName, NatsConsumerMetrics>; 3],
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NatsAccountStorage {
    pub memory_bytes: u64,
    pub file_bytes: u64,
}

/// A named resource whose measurements may be unavailable independently.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceObservation<Name, Metrics> {
    pub name: Name,
    #[serde(
        deserialize_with = "Deserialize::deserialize",
        bound(deserialize = "Metrics: Deserialize<'de>")
    )]
    pub metrics: Option<Metrics>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
pub enum NatsStreamName {
    #[serde(rename = "ERP4US_BUSINESS_EVENTS_V1")]
    BusinessEventsV1,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NatsStreamMetrics {
    pub messages: u64,
    pub bytes: u64,
    pub storage: NatsStorage,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub max_bytes: Option<NonZeroU64>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub subject_filter: Option<NatsSubjectFilter>,
    pub other_subject_filters: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum NatsStorage {
    File,
    Memory,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
pub enum NatsSubjectFilter {
    #[serde(rename = "v1.business.*.*.event.*.*.*")]
    BusinessEventsV1,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum NatsConsumerName {
    ArticleReceipts,
    InventorySalesV1,
    ProcurementMaterialPlansV1,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NatsConsumerMetrics {
    pub pending: u64,
    pub ack_pending: u64,
    pub redelivered: u64,
    pub delivered_consumer_sequence: u64,
    pub ack_floor_consumer_sequence: u64,
}

/// Signals for which the owner has no authorized source.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NatsUnobserved {
    pub connections: Unobserved,
    pub traffic_rates: Unobserved,
    pub quarantine: Unobserved,
    pub correlation_history: Unobserved,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Unobserved {
    Unavailable,
}
