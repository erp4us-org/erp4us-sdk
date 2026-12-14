use super::{CatalogId, valid_replica};
use crate::{
    ObservationWindow,
    preview::{MAX_RUNTIME_FRESHNESS_MS, MAX_TIMESTAMP},
};
use serde::Deserialize;

const MAX_EXACT_COUNT: u64 = (1 << 53) - 1;
const MAX_REPLICAS: usize = 128;

#[derive(Deserialize)]
#[serde(try_from = "RuntimeWire")]
pub struct RuntimeReport {
    scan: Scan,
    versions: Versions,
}

impl RuntimeReport {
    /// Recheck expiry against a synchronized Unix clock each time evidence is used.
    pub fn state_at(&self, now_unix_ms: u64) -> RuntimeState<'_> {
        match &self.scan {
            Scan::Fresh { window, services } if window.contains(now_unix_ms) => {
                RuntimeState::Fresh {
                    window: *window,
                    services,
                }
            }
            Scan::Fresh { window, .. } | Scan::Stale(window) => RuntimeState::Stale(*window),
            Scan::Unavailable => RuntimeState::Unavailable,
            Scan::Unsupported => RuntimeState::Unsupported,
        }
    }

    /// Platform installation/candidate evidence has its own freshness window.
    /// Drop values from earlier reports if the owner withholds this evidence.
    pub fn versions_at(&self, now_unix_ms: u64) -> VersionsState<'_> {
        match &self.versions {
            Versions::Available {
                observed_at_unix_ms,
                installed,
                candidate,
            } if now_unix_ms
                .checked_sub(*observed_at_unix_ms)
                .is_some_and(|age| age < MAX_RUNTIME_FRESHNESS_MS) =>
            {
                VersionsState::Available {
                    observed_at_unix_ms: *observed_at_unix_ms,
                    installed,
                    candidate,
                }
            }
            Versions::Available { .. } | Versions::Stale => VersionsState::Stale,
            Versions::Unavailable => VersionsState::Unavailable,
            Versions::NotConfigured => VersionsState::NotConfigured,
        }
    }
}

#[derive(Debug)]
pub enum RuntimeState<'a> {
    Fresh {
        window: ObservationWindow,
        services: &'a [ServiceRuntime],
    },
    Stale(ObservationWindow),
    Unavailable,
    Unsupported,
}

enum Scan {
    Fresh {
        window: ObservationWindow,
        services: Vec<ServiceRuntime>,
    },
    Stale(ObservationWindow),
    Unavailable,
    Unsupported,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ScanState {
    Fresh,
    Stale,
    Unavailable,
    Unsupported,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RuntimeWire {
    state: ScanState,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    observed_at_unix_ms: Option<u64>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    expires_at_unix_ms: Option<u64>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    services: Option<Vec<ServiceRuntime>>,
    versions: Versions,
}

impl TryFrom<RuntimeWire> for RuntimeReport {
    type Error = &'static str;

    fn try_from(wire: RuntimeWire) -> Result<Self, Self::Error> {
        let scan = match (
            wire.state,
            wire.observed_at_unix_ms,
            wire.expires_at_unix_ms,
            wire.services,
        ) {
            (ScanState::Fresh, Some(observed), Some(expires), Some(services)) => {
                let window = scan_window(observed, expires)?;
                if services.len() > 32
                    || services
                        .iter()
                        .map(|row| row.instances.len())
                        .sum::<usize>()
                        > MAX_REPLICAS
                    || !services.is_sorted_by(|a, b| a.id.as_str() < b.id.as_str())
                    || !services.iter().all(|row| row.valid(window))
                {
                    return Err("invalid configured runtime inventory");
                }
                Scan::Fresh { window, services }
            }
            (ScanState::Stale, Some(observed), Some(expires), None) => {
                Scan::Stale(scan_window(observed, expires)?)
            }
            (ScanState::Unavailable, None, None, None) => Scan::Unavailable,
            (ScanState::Unsupported, None, None, None) => Scan::Unsupported,
            _ => return Err("invalid configured runtime state"),
        };
        if !wire.versions.valid() {
            return Err("invalid Platform release evidence");
        }
        Ok(Self {
            scan,
            versions: wire.versions,
        })
    }
}

fn scan_window(observed: u64, expires: u64) -> Result<ObservationWindow, &'static str> {
    ObservationWindow::new(observed, expires)
        .filter(|_| expires <= MAX_TIMESTAMP && expires - observed <= MAX_RUNTIME_FRESHNESS_MS)
        .ok_or("invalid configured runtime timestamps")
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceRuntime {
    pub id: CatalogId,
    pub state: ServiceState,
    /// Ordered by replica number. Only present services have replicas.
    pub instances: Vec<ReplicaObservation>,
}

impl ServiceRuntime {
    fn valid(&self, window: ObservationWindow) -> bool {
        (self.state == ServiceState::Present) != self.instances.is_empty()
            && self
                .instances
                .is_sorted_by(|a, b| a.replica() < b.replica())
            && self.instances.iter().all(|replica| {
                valid_replica(replica.replica())
                    && match replica {
                        ReplicaObservation::Observed(sample) => sample.valid(window),
                        ReplicaObservation::Unavailable { .. } => true,
                    }
            })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ServiceState {
    Present,
    Absent,
    Unavailable,
    Unsupported,
}

#[derive(Debug, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum ReplicaObservation {
    Unavailable {
        replica: u32,
        state: UnavailableReplica,
    },
    Observed(Box<ReplicaSample>),
}

impl ReplicaObservation {
    pub fn replica(&self) -> u32 {
        match self {
            Self::Unavailable { replica, .. } => *replica,
            Self::Observed(sample) => sample.replica,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum UnavailableReplica {
    Unavailable,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplicaSample {
    pub replica: u32,
    pub state: ReplicaState,
    pub observed_at_unix_ms: u64,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub started_at_unix_ms: Option<u64>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub uptime_ms: Option<u64>,
    pub restart_count: Measurement<u64>,
    /// Engine configuration reference, possibly with a configured digest pin.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub configured_image: Option<String>,
    /// Configuration tag; this does not establish a component version.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub configured_image_tag: Option<String>,
    /// Local image configuration identity, not an OCI manifest/index digest.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub image_config_digest: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub metrics_at_unix_ms: Option<u64>,
    /// Percentage of one logical CPU; can exceed 100.
    pub cpu_percent: Measurement<f64>,
    /// Linux cgroup working set in bytes.
    pub memory_bytes: Measurement<u64>,
    pub memory_limit_bytes: Measurement<u64>,
    pub writable_layer_bytes: Measurement<u64>,
    pub volume_mount_count: u16,
    pub volume_used_bytes: Measurement<u64>,
}

impl ReplicaSample {
    fn valid(&self, window: ObservationWindow) -> bool {
        // Inspections may finish at expiry; the report itself expires at that instant.
        let observed = self.observed_at_unix_ms;
        let expires = window.expires_at_unix_ms();
        let running = self.state == ReplicaState::Running;
        let exact = |value| value <= MAX_EXACT_COUNT;
        (window.observed_at_unix_ms()..=expires).contains(&observed)
            && self
                .started_at_unix_ms
                .is_none_or(|start| start > 0 && start <= observed)
            && self.uptime_ms
                == self
                    .started_at_unix_ms
                    .filter(|_| running)
                    .and_then(|start| observed.checked_sub(start))
            && self.uptime_ms.is_none_or(exact)
            && self.restart_count.valid(exact)
            && self.memory_bytes.valid(exact)
            && self.memory_limit_bytes.valid(exact)
            && self.writable_layer_bytes.valid(exact)
            && self.volume_mount_count <= 256
            && matches!(self.volume_used_bytes, Measurement::Unsupported { .. })
            && self.cpu_percent.valid(|cpu| cpu.is_finite() && cpu >= 0.0)
            && self.valid_metrics(expires)
            && self
                .configured_image
                .as_deref()
                .is_none_or(|value| bounded_image(value, 255))
            && self
                .configured_image_tag
                .as_deref()
                .is_none_or(|value| self.configured_image.is_some() && bounded_image(value, 128))
            && self
                .image_config_digest
                .as_deref()
                .is_none_or(|value| value.strip_prefix("sha256:").is_some_and(hex_digest))
    }

    fn valid_metrics(&self, expires: u64) -> bool {
        let states = [
            self.cpu_percent.state(),
            self.memory_bytes.state(),
            self.memory_limit_bytes.state(),
        ];
        match self.metrics_at_unix_ms {
            Some(stamp) => {
                self.state == ReplicaState::Running
                    && stamp <= expires
                    && self.started_at_unix_ms.is_some_and(|start| start <= stamp)
                    && states.iter().all(|state| {
                        matches!(
                            state,
                            MeasurementState::Available | MeasurementState::Unavailable
                        )
                    })
            }
            None => {
                let missing = match self.state {
                    ReplicaState::Exited | ReplicaState::Dead => MeasurementState::Exited,
                    ReplicaState::Unsupported => MeasurementState::Unsupported,
                    _ => MeasurementState::Unavailable,
                };
                states == [missing; 3]
            }
        }
    }
}

fn bounded_image(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_' | b':' | b'/' | b'@')
        })
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ReplicaState {
    Created,
    Running,
    Paused,
    Restarting,
    Removing,
    Exited,
    Dead,
    Unsupported,
}

/// Measured zero is an available value. Missing measurements carry JSON null.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum Measurement<T> {
    Available { value: T },
    Unavailable { value: () },
    Unsupported { value: () },
    Exited { value: () },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MeasurementState {
    Available,
    Unavailable,
    Unsupported,
    Exited,
}

impl<T: Copy> Measurement<T> {
    fn valid(self, check: impl FnOnce(T) -> bool) -> bool {
        match self {
            Self::Available { value } => check(value),
            _ => true,
        }
    }

    fn state(self) -> MeasurementState {
        match self {
            Self::Available { .. } => MeasurementState::Available,
            Self::Unavailable { .. } => MeasurementState::Unavailable,
            Self::Unsupported { .. } => MeasurementState::Unsupported,
            Self::Exited { .. } => MeasurementState::Exited,
        }
    }
}

#[derive(Debug)]
pub enum VersionsState<'a> {
    NotConfigured,
    Unavailable,
    Stale,
    Available {
        observed_at_unix_ms: u64,
        installed: &'a ReleaseIdentity,
        candidate: &'a Candidate,
    },
}

#[derive(Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
enum Versions {
    NotConfigured,
    Unavailable,
    Stale,
    Available {
        observed_at_unix_ms: u64,
        installed: ReleaseIdentity,
        candidate: Candidate,
    },
}

impl Versions {
    fn valid(&self) -> bool {
        match self {
            Self::Available {
                observed_at_unix_ms,
                installed,
                candidate,
            } => {
                *observed_at_unix_ms <= MAX_TIMESTAMP
                    && installed.valid()
                    && match candidate {
                        Candidate::Verified {
                            platform_version,
                            manifest_sha256,
                            ..
                        } => valid_release(platform_version, manifest_sha256),
                        _ => true,
                    }
            }
            _ => true,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseIdentity {
    pub platform_version: String,
    pub manifest_sha256: String,
}

impl ReleaseIdentity {
    fn valid(&self) -> bool {
        valid_release(&self.platform_version, &self.manifest_sha256)
    }
}

/// Recorded candidate verification does not imply upgrade compatibility.
#[derive(Debug, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum Candidate {
    NotConfigured,
    Unavailable,
    Verified {
        platform_version: String,
        manifest_sha256: String,
        relation: CandidateRelation,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum CandidateRelation {
    Older,
    Newer,
    Same,
    VersionConflict,
}

fn hex_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn valid_release(version: &str, digest: &str) -> bool {
    (1..=128).contains(&version.len())
        && version
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
        && hex_digest(digest)
}
