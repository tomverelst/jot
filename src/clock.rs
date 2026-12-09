//! Where [`Jot`](crate::Jot) gets the time from.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// A source of the current time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clock {
    /// The system clock.
    System,
    /// Always this many seconds since the Unix epoch; for tests.
    Fixed(u64),
}

impl Clock {
    /// The time since the Unix epoch. A system clock set before the epoch
    /// reads as the epoch.
    #[must_use]
    pub fn now(self) -> Duration {
        match self {
            Self::System => SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default(),
            Self::Fixed(secs) => Duration::from_secs(secs),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    #[test]
    fn fixed_clock_stands_still() {
        assert_eq!(Clock::Fixed(NOW).now(), Duration::from_secs(NOW));
    }

    #[test]
    fn system_clock_is_past_the_epoch() {
        assert!(Clock::System.now() > Duration::ZERO);
    }
}
