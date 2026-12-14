//! Runtime diagnostics preview OpenAPI 0.1.0.

use crate::ObservationWindow;
use serde::{Deserialize, Deserializer, de};
use std::time::Duration;

pub(crate) const MAX_TIMESTAMP: u64 = 253_402_300_799_999;
pub(crate) const MAX_RUNTIME_FRESHNESS_MS: u64 = 30_000;

/// A point-in-time scan. Use `state_at` again before presenting retained data.
#[derive(Deserialize)]
#[serde(try_from = "WireRuntime")]
pub struct RuntimeReport(RuntimeObservation);

impl RuntimeReport {
    /// The owner's window for a scan reported as fresh. Recheck it against a
    /// synchronized Unix clock; the scan can predate the HTTP request.
    pub fn window(&self) -> Option<ObservationWindow> {
        match &self.0 {
            RuntimeObservation::Fresh { window, .. } => Some(*window),
            _ => None,
        }
    }

    /// Interpret the scan at the supplied current Unix time in milliseconds.
    /// Service states are available only from observation time until expiry.
    pub fn state_at(&self, now_unix_ms: u64) -> RuntimeState<'_> {
        match &self.0 {
            RuntimeObservation::Fresh { window, services } if window.contains(now_unix_ms) => {
                RuntimeState::Fresh {
                    observed_at_unix_ms: window.observed_at_unix_ms(),
                    expires_at_unix_ms: window.expires_at_unix_ms(),
                    services,
                }
            }
            RuntimeObservation::Fresh { window, .. } => RuntimeState::Stale {
                observed_at_unix_ms: window.observed_at_unix_ms(),
            },
            RuntimeObservation::Stale {
                observed_at_unix_ms,
            } => RuntimeState::Stale {
                observed_at_unix_ms: *observed_at_unix_ms,
            },
            RuntimeObservation::Unavailable => RuntimeState::Unavailable,
        }
    }
}

enum RuntimeObservation {
    Fresh {
        window: ObservationWindow,
        services: RuntimeServices,
    },
    Stale {
        observed_at_unix_ms: u64,
    },
    Unavailable,
}

pub enum RuntimeState<'a> {
    Fresh {
        observed_at_unix_ms: u64,
        expires_at_unix_ms: u64,
        services: &'a RuntimeServices,
    },
    Stale {
        observed_at_unix_ms: u64,
    },
    Unavailable,
}

#[derive(Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
enum WireRuntime {
    Fresh {
        observed_at_unix_ms: u64,
        expires_at_unix_ms: u64,
        services: RuntimeServices,
    },
    Stale {
        observed_at_unix_ms: u64,
        #[serde(rename = "expires_at_unix_ms")]
        _expires_at_unix_ms: (),
        #[serde(rename = "services")]
        _services: (),
    },
    Unavailable {
        #[serde(rename = "observed_at_unix_ms")]
        _observed_at_unix_ms: (),
        #[serde(rename = "expires_at_unix_ms")]
        _expires_at_unix_ms: (),
        #[serde(rename = "services")]
        _services: (),
    },
}

impl TryFrom<WireRuntime> for RuntimeReport {
    type Error = &'static str;

    fn try_from(report: WireRuntime) -> Result<Self, Self::Error> {
        let observation = match report {
            WireRuntime::Fresh {
                observed_at_unix_ms,
                expires_at_unix_ms,
                services,
            } => {
                let window = ObservationWindow::new(observed_at_unix_ms, expires_at_unix_ms)
                    .filter(|window| {
                        window.expires_at_unix_ms() <= MAX_TIMESTAMP
                            && window.validity() <= Duration::from_millis(MAX_RUNTIME_FRESHNESS_MS)
                    })
                    .ok_or("invalid runtime timestamps")?;
                RuntimeObservation::Fresh { window, services }
            }
            WireRuntime::Stale {
                observed_at_unix_ms,
                ..
            } if observed_at_unix_ms <= MAX_TIMESTAMP => RuntimeObservation::Stale {
                observed_at_unix_ms,
            },
            WireRuntime::Stale { .. } => return Err("invalid runtime timestamps"),
            WireRuntime::Unavailable { .. } => RuntimeObservation::Unavailable,
        };
        Ok(Self(observation))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct RuntimeServices {
    pub master_data: ServiceState,
    pub manufacturing: ServiceState,
    pub article_relay: ServiceState,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ServiceState {
    PresentRunning,
    PresentExited,
    Absent,
}

/// A checked request limit (1–100 records).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LogLimit(usize);

impl LogLimit {
    pub const MAX: Self = Self(100);

    pub fn new(limit: usize) -> Option<Self> {
        (1..=Self::MAX.0).contains(&limit).then_some(Self(limit))
    }

    pub fn get(self) -> usize {
        self.0
    }
}

/// An opaque continuation. Keep it with the same owner and verified principal
/// and discard it after a cursor gap or identity change.
#[derive(Deserialize)]
#[serde(try_from = "String")]
pub struct LogCursor {
    _value: String,
}

impl LogCursor {
    #[cfg(feature = "hyper-transport")]
    pub(crate) fn as_str(&self) -> &str {
        &self._value
    }
}

impl TryFrom<String> for LogCursor {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if (1..=256).contains(&value.len())
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            Ok(Self { _value: value })
        } else {
            Err("invalid log cursor shape")
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum LogReport {
    Available { page: LogPage },
    Unavailable { page: () },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogPage {
    #[serde(deserialize_with = "log_records")]
    pub records: Vec<LogRecord>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub before_cursor: Option<LogCursor>,
    pub after_cursor: LogCursor,
    pub gap_before: bool,
}

fn log_records<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<LogRecord>, D::Error> {
    let records: Vec<LogRecord> = Vec::deserialize(deserializer)?;
    if records.len() > LogLimit::MAX.get() {
        return Err(de::Error::custom("too many log records"));
    }
    if !records.iter().all(LogRecord::allowed) {
        return Err(de::Error::custom("invalid diagnostic severity for code"));
    }
    Ok(records)
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(tag = "service", rename_all = "kebab-case", deny_unknown_fields)]
pub enum LogRecord {
    Manufacturing {
        #[serde(deserialize_with = "timestamp")]
        observed_at_unix_ms: u64,
        severity: LogSeverity,
        code: ManufacturingCode,
    },
    ArticleRelay {
        #[serde(deserialize_with = "timestamp")]
        observed_at_unix_ms: u64,
        severity: LogSeverity,
        code: RelayCode,
    },
}

impl LogRecord {
    fn allowed(&self) -> bool {
        matches!(
            self,
            Self::Manufacturing {
                code: ManufacturingCode::ManufacturingListening,
                severity: LogSeverity::Info,
                ..
            } | Self::Manufacturing {
                code: ManufacturingCode::PlanReadUnavailable,
                severity: LogSeverity::Error,
                ..
            } | Self::ArticleRelay {
                code: RelayCode::RelayConnected,
                severity: LogSeverity::Info,
                ..
            } | Self::ArticleRelay {
                code: RelayCode::RelayDeliveryDelayed,
                severity: LogSeverity::Warning,
                ..
            }
        )
    }
}

fn timestamp<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    let value = u64::deserialize(deserializer)?;
    if value > MAX_TIMESTAMP {
        return Err(de::Error::custom("invalid log timestamp"));
    }
    Ok(value)
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum LogSeverity {
    Info,
    Warning,
    Error,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ManufacturingCode {
    ManufacturingListening,
    PlanReadUnavailable,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum RelayCode {
    RelayConnected,
    RelayDeliveryDelayed,
}
