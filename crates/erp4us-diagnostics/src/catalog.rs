//! Service catalog and MongoDB metadata from Diagnostics OpenAPI 1.4.0.

use crate::ObservationWindow;
use serde::{Deserialize, Deserializer, de};
use std::time::Duration;

/// Configured services and independently probed readiness, not runtime discovery.
#[derive(Debug, Deserialize)]
#[serde(try_from = "CatalogWire")]
pub struct ServiceCatalog {
    window: ObservationWindow,
    services: Vec<ServiceObservation>,
}

impl ServiceCatalog {
    pub fn window(&self) -> ObservationWindow {
        self.window
    }

    /// Read current evidence on a clock synchronized with the owner.
    pub fn snapshot_at(&self, now_unix_ms: u64) -> Option<&[ServiceObservation]> {
        self.window.contains(now_unix_ms).then_some(&self.services)
    }

    /// Measure elapsed time monotonically starting before the request.
    pub fn snapshot_after(
        &self,
        elapsed_since_request_start: Duration,
    ) -> Option<&[ServiceObservation]> {
        (elapsed_since_request_start < self.window.validity()).then_some(&self.services)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CatalogWire {
    observed_at_unix_ms: u64,
    expires_at_unix_ms: u64,
    services: Vec<ServiceObservation>,
}

impl TryFrom<CatalogWire> for ServiceCatalog {
    type Error = &'static str;

    fn try_from(wire: CatalogWire) -> Result<Self, Self::Error> {
        let window = observation_window(wire.observed_at_unix_ms, wire.expires_at_unix_ms)?;
        if wire.services.len() > 32
            || !wire.services.is_sorted_by(|a, b| a.id < b.id)
            || wire.services.iter().any(|entry| {
                !service_id(&entry.id)
                    || entry.display_name.trim().is_empty()
                    || entry.display_name.chars().count() > 80
                    || entry.display_name.chars().any(char::is_control)
            })
        {
            return Err("invalid service catalog");
        }
        Ok(Self {
            window,
            services: wire.services,
        })
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceObservation {
    pub id: String,
    pub display_name: String,
    pub readiness: ServiceReadiness,
    /// Observed numeric release version, never inferred from configuration.
    #[serde(deserialize_with = "release_version")]
    pub version: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ServiceReadiness {
    Ready,
    Unready,
    Unavailable,
    Unknown,
}

/// A point-in-time observation of one MongoDB deployment and its exact allowlist.
#[derive(Debug, Deserialize)]
#[serde(try_from = "MongoWire")]
pub struct MongoDiagnostics {
    window: ObservationWindow,
    snapshot: MongoSnapshot,
}

impl MongoDiagnostics {
    pub fn window(&self) -> ObservationWindow {
        self.window
    }

    /// Read current evidence on a clock synchronized with the owner.
    pub fn snapshot_at(&self, now_unix_ms: u64) -> Option<&MongoSnapshot> {
        self.window.contains(now_unix_ms).then_some(&self.snapshot)
    }

    /// Measure elapsed time monotonically starting before the request.
    pub fn snapshot_after(&self, elapsed_since_request_start: Duration) -> Option<&MongoSnapshot> {
        (elapsed_since_request_start < self.window.validity()).then_some(&self.snapshot)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MongoWire {
    observed_at_unix_ms: u64,
    expires_at_unix_ms: u64,
    server: MongoServerObservation,
    databases: Vec<MongoDatabaseObservation>,
}

impl TryFrom<MongoWire> for MongoDiagnostics {
    type Error = &'static str;

    fn try_from(wire: MongoWire) -> Result<Self, Self::Error> {
        let window = observation_window(wire.observed_at_unix_ms, wire.expires_at_unix_ms)?;
        if wire.databases.len() > 16
            || wire
                .databases
                .iter()
                .map(|db| db.collections.len())
                .sum::<usize>()
                > 16
            || !wire.databases.is_sorted_by(|a, b| a.name < b.name)
            || !wire.databases.iter().all(MongoDatabaseObservation::valid)
        {
            return Err("invalid MongoDB metadata inventory");
        }
        Ok(Self {
            window,
            snapshot: MongoSnapshot {
                server: wire.server,
                databases: wire.databases,
            },
        })
    }
}

/// Independent metadata reads without a shared atomic snapshot.
#[derive(Debug)]
pub struct MongoSnapshot {
    pub server: MongoServerObservation,
    pub databases: Vec<MongoDatabaseObservation>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MongoServerObservation {
    /// Authenticated ping, independent of collection metadata access.
    pub readiness: MongoReadiness,
    #[serde(deserialize_with = "release_version")]
    pub version: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum MongoReadiness {
    Ready,
    Unavailable,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MongoDatabaseObservation {
    pub name: String,
    pub owner_service: String,
    /// Allocated storage excluding indexes, summed over the allowlist only.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub storage_bytes: Option<u64>,
    pub collections: Vec<MongoCollectionObservation>,
}

impl MongoDatabaseObservation {
    fn valid(&self) -> bool {
        mongo_name(&self.name, 63, false)
            && service_id(&self.owner_service)
            && !self.collections.is_empty()
            && self.collections.is_sorted_by(|a, b| a.name < b.name)
            && self
                .collections
                .iter()
                .all(MongoCollectionObservation::valid)
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MongoCollectionObservation {
    pub name: String,
    pub state: MongoCollectionState,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub stats: Option<MongoCollectionStats>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub indexes: Option<Vec<MongoIndexObservation>>,
}

impl MongoCollectionObservation {
    fn valid(&self) -> bool {
        mongo_name(&self.name, 80, false)
            && self.indexes.as_ref().is_none_or(|indexes| {
                indexes.len() <= 64
                    && indexes.iter().all(|index| {
                        (1..=32).contains(&index.key_count)
                            && index
                                .name
                                .as_deref()
                                .is_none_or(|name| mongo_name(name, 80, true))
                    })
            })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum MongoCollectionState {
    Observed,
    Missing,
    Unavailable,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MongoCollectionStats {
    /// Storage-engine estimate, without a document scan.
    pub documents: u64,
    pub data_bytes: u64,
    pub storage_bytes: u64,
    pub index_bytes: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MongoIndexObservation {
    /// Null for an index whose name is not approved for disclosure.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub name: Option<String>,
    pub key_count: u8,
    pub unique: bool,
    pub sparse: bool,
    pub hidden: bool,
}

fn observation_window(observed: u64, expires: u64) -> Result<ObservationWindow, &'static str> {
    ObservationWindow::ten_seconds(observed, expires).ok_or("invalid observation timestamps")
}

pub(crate) fn service_id(id: &str) -> bool {
    let mut bytes = id.bytes();
    id.len() <= 63
        && bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn mongo_name(name: &str, max_bytes: usize, allow_dot: bool) -> bool {
    !name.is_empty()
        && name.len() <= max_bytes
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-') || (allow_dot && b == b'.')
        })
}

fn release_version<'de, D: Deserializer<'de>>(value: D) -> Result<Option<String>, D::Error> {
    let version = Option::<String>::deserialize(value)?;
    if let Some(version) = &version {
        let mut parts = version.split('.');
        let valid_part = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
        if version.len() > 32
            || !(0..3).all(|_| parts.next().is_some_and(valid_part))
            || parts.next().is_some()
        {
            return Err(de::Error::custom("invalid observed release version"));
        }
    }
    Ok(version)
}
