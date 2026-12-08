//! Where [`Jot`](crate::Jot) gets the time from.

use std::time::{SystemTime, UNIX_EPOCH};

/// A source of the current time, in seconds since the Unix epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clock {
    /// The system clock.
    System,
    /// Always this time; for tests.
    Fixed(u64),
}

impl Clock {
    /// The current time, in seconds since the Unix epoch. A system clock set
    /// before the epoch reads as the epoch.
    #[must_use]
    pub fn now(self) -> u64 {
        match self {
            Self::System => SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_secs()),
            Self::Fixed(now) => now,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    #[test]
    fn fixed_clock_stands_still() {
        assert_eq!(Clock::Fixed(NOW).now(), NOW);
    }

    #[test]
    fn system_clock_is_past_the_epoch() {
        assert!(Clock::System.now() > 0);
    }
}
