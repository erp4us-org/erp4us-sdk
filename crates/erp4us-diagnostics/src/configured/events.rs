use super::{CatalogId, valid_replica};
use crate::{LogCursor, LogLimit, preview::MAX_TIMESTAMP};
use serde::Deserialize;
use uuid::{Uuid, Variant, Version};

const RETENTION_MS: u64 = 24 * 60 * 60 * 1000;

#[derive(Deserialize)]
#[serde(try_from = "LogWire")]
pub struct LogReport(LogWire);

impl LogReport {
    pub fn id(&self) -> &CatalogId {
        &self.0.id
    }

    /// Artifact expiry, if known. This is independent of the event watermark.
    pub fn expires_at_unix_ms(&self) -> Option<u64> {
        self.0.expires_at_unix_ms
    }

    /// Recheck expiry against a synchronized Unix clock each time evidence is used.
    /// Retire the page and its cursors on expiry or when continuity is lost.
    pub fn state_at(&self, now_unix_ms: u64) -> LogState<'_> {
        let report = &self.0;
        if matches!(
            report.state,
            FeedState::Available | FeedState::Pending | FeedState::Absent
        ) && !report
            .through_unix_ms
            .zip(report.expires_at_unix_ms)
            .is_some_and(|(through, expires)| (through..expires).contains(&now_unix_ms))
        {
            return LogState::Stale;
        }
        match (report.state, report.window(), &report.page) {
            (FeedState::Available, Some(window), Some(page)) => {
                LogState::Available { window, page }
            }
            (FeedState::Pending, Some(window), _) => LogState::Pending(window),
            (FeedState::Absent, Some(window), _) => LogState::Absent(window),
            (FeedState::Unsupported, _, _) => LogState::Unsupported,
            (FeedState::Stale, _, _) => LogState::Stale,
            _ => LogState::Unavailable { gap: report.gap },
        }
    }

    #[cfg(feature = "hyper-transport")]
    pub(crate) fn matches_request(&self, id: &CatalogId, limit: LogLimit, anchored: bool) -> bool {
        self.id() == id
            && self
                .0
                .page
                .as_ref()
                .map_or(!anchored, |page| page.records.len() <= limit.get())
    }
}

pub enum LogState<'a> {
    Available {
        window: EventWindow,
        page: &'a LogPage,
    },
    /// An initial watermark, with no established event history.
    Pending(EventWindow),
    Absent(EventWindow),
    Unavailable {
        gap: Option<Gap>,
    },
    Unsupported,
    Stale,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EventWindow {
    /// Generation start, before any retention eviction.
    pub started_at_unix_ms: u64,
    /// Exclusive watermark of the observer's last interval.
    pub through_unix_ms: u64,
    pub gap: Gap,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Gap {
    ObserverStarted,
    ReadFailed,
    InventoryUnavailable,
    SourceChanged,
    PollGap,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum FeedState {
    Available,
    Pending,
    Absent,
    Unavailable,
    Unsupported,
    Stale,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LogWire {
    id: CatalogId,
    state: FeedState,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    expires_at_unix_ms: Option<u64>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    gap: Option<Gap>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    started_at_unix_ms: Option<u64>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    through_unix_ms: Option<u64>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    page: Option<LogPage>,
}

impl LogWire {
    fn window(&self) -> Option<EventWindow> {
        Some(EventWindow {
            started_at_unix_ms: self.started_at_unix_ms?,
            through_unix_ms: self.through_unix_ms?,
            gap: self.gap?,
        })
    }

    fn valid(&self) -> bool {
        let no_bounds = self.started_at_unix_ms.is_none() && self.through_unix_ms.is_none();
        if self
            .expires_at_unix_ms
            .is_some_and(|expires| expires > MAX_TIMESTAMP)
        {
            return false;
        }
        match self.state {
            FeedState::Unavailable => {
                no_bounds
                    && self.page.is_none()
                    && matches!(
                        self.gap,
                        None | Some(Gap::ReadFailed | Gap::InventoryUnavailable)
                    )
            }
            FeedState::Unsupported => no_bounds && self.gap.is_none() && self.page.is_none(),
            FeedState::Stale => {
                no_bounds
                    && self.gap.is_none()
                    && self.page.is_none()
                    && self.expires_at_unix_ms.is_some()
            }
            FeedState::Available | FeedState::Pending | FeedState::Absent => {
                let Some((window, expires)) = self.window().zip(self.expires_at_unix_ms) else {
                    return false;
                };
                let start = window.started_at_unix_ms;
                let through = window.through_unix_ms;
                through < expires
                    && match self.state {
                        FeedState::Available => {
                            start < through
                                && self.page.as_ref().is_some_and(|page| page.valid(window))
                        }
                        FeedState::Pending => start == through && self.page.is_none(),
                        FeedState::Absent => start <= through && self.page.is_none(),
                        _ => false,
                    }
            }
        }
    }
}

impl TryFrom<LogWire> for LogReport {
    type Error = &'static str;

    fn try_from(wire: LogWire) -> Result<Self, Self::Error> {
        if wire.valid() {
            Ok(Self(wire))
        } else {
            Err("invalid configured Diagnostics event window")
        }
    }
}

/// Opaque v2 continuation, bound by the owner to the actor, project, catalog
/// ID and feed generation. `CursorGone` requires dropping the page and
/// restarting without a cursor while indicating a gap.
#[derive(Deserialize)]
#[serde(transparent)]
pub struct EventCursor {
    _cursor: LogCursor,
}

impl EventCursor {
    #[cfg(feature = "hyper-transport")]
    pub(crate) fn as_str(&self) -> &str {
        self._cursor.as_str()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogPage {
    /// Oldest to newest in the returned portion, possibly empty.
    pub records: Vec<Event>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub before_cursor: Option<EventCursor>,
    pub after_cursor: EventCursor,
    /// This page starts at the retained history boundary.
    pub gap_before: bool,
}

impl LogPage {
    fn valid(&self, window: EventWindow) -> bool {
        self.records.len() <= LogLimit::MAX.get()
            && self.gap_before == self.before_cursor.is_none()
            && self
                .records
                .is_sorted_by_key(|event| event.observed_at_unix_ms)
            && self.records.iter().all(|event| event.valid(window))
    }
}

#[derive(Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub observed_at_unix_ms: u64,
    pub replica: u32,
    pub severity: Severity,
    /// Structured code approved by the owner's deployment-specific policy.
    pub code: String,
    #[serde(deserialize_with = "correlation_id")]
    pub correlation_id: Option<Uuid>,
}

impl Event {
    fn valid(&self, window: EventWindow) -> bool {
        let mut code = self.code.bytes();
        (window.started_at_unix_ms..window.through_unix_ms).contains(&self.observed_at_unix_ms)
            && self.observed_at_unix_ms > window.through_unix_ms.saturating_sub(RETENTION_MS)
            && valid_replica(self.replica)
            && self.code.len() <= 63
            && code.next().is_some_and(|byte| byte.is_ascii_lowercase())
            && code.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
    }
}

fn correlation_id<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<Uuid>, D::Error> {
    Option::<String>::deserialize(input)?
        .map(|wire| {
            Uuid::try_parse(&wire)
                .ok()
                .filter(|id| {
                    id.get_version() == Some(Version::Random)
                        && id.get_variant() == Variant::RFC4122
                        && id.hyphenated().encode_lower(&mut Uuid::encode_buffer()) == wire.as_str()
                })
                .ok_or_else(|| serde::de::Error::custom("invalid opaque event correlation"))
        })
        .transpose()
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Debug,
    Info,
    Warning,
    Error,
}
