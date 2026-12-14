use std::time::Duration;

/// The owner-defined validity window of a timestamped observation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ObservationWindow {
    observed_at_unix_ms: u64,
    expires_at_unix_ms: u64,
}

impl ObservationWindow {
    pub(crate) fn ten_seconds(observed_at_unix_ms: u64, expires_at_unix_ms: u64) -> Option<Self> {
        Self::new(observed_at_unix_ms, expires_at_unix_ms)
            .filter(|window| window.validity() == Duration::from_secs(10))
    }

    pub(crate) fn new(observed_at_unix_ms: u64, expires_at_unix_ms: u64) -> Option<Self> {
        (observed_at_unix_ms < expires_at_unix_ms).then_some(Self {
            observed_at_unix_ms,
            expires_at_unix_ms,
        })
    }

    pub fn observed_at_unix_ms(self) -> u64 {
        self.observed_at_unix_ms
    }

    pub fn expires_at_unix_ms(self) -> u64 {
        self.expires_at_unix_ms
    }

    /// Validity on a clock synchronized with the owner, excluding expiry.
    pub fn contains(self, now_unix_ms: u64) -> bool {
        (self.observed_at_unix_ms..self.expires_at_unix_ms).contains(&now_unix_ms)
    }

    pub fn validity(self) -> Duration {
        Duration::from_millis(self.expires_at_unix_ms - self.observed_at_unix_ms)
    }
}
