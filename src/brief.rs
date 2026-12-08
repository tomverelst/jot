//! The records `jot` keeps: briefs, `/jot` turns in flight, waiting pointers,
//! and the rule that expires all three.

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::level::Level;

/// How long a brief, a waiting pointer or a pending turn lives.
pub(crate) const EXPIRY: Duration = Duration::from_secs(48 * 60 * 60);

/// A saved brief.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Brief {
    /// Short id the user types, as in `/jot load <id>`.
    pub id: String,
    /// The folder the session ran in.
    pub worktree: PathBuf,
    /// The Claude Code process that wrote it.
    pub pid: u32,
    /// The session that wrote it.
    pub session_id: String,
    /// The level it was written at.
    pub level: Level,
    /// When it was saved, in seconds since the Unix epoch.
    pub created: u64,
    /// The brief itself, in Markdown.
    pub text: String,
}

/// A `/jot` turn in flight: set when the command expands, taken when the turn
/// stops, so only that turn's final message is saved as the brief.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Turn {
    /// The prompt the turn answers; the `Stop` payload carries the same id.
    pub prompt_id: String,
    /// The session the turn runs in.
    pub session_id: String,
    /// The folder the session runs in.
    pub worktree: PathBuf,
    /// The level the user asked for.
    pub level: Level,
    /// When the turn began, in seconds since the Unix epoch.
    pub created: u64,
}

/// Points a Claude process at the brief its next `/clear` loads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Waiting {
    /// The brief's id.
    pub id: String,
    /// When the pointer was set, in seconds since the Unix epoch.
    pub created: u64,
}

/// Whether a record made at `created` has expired by `now`. A clock that
/// stepped back reads as no time passed.
pub(crate) fn is_expired(created: u64, now: u64) -> bool {
    now.saturating_sub(created) >= EXPIRY.as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;
    const HOUR: u64 = 60 * 60;

    #[test]
    fn records_expire_after_48_hours() {
        assert!(!is_expired(NOW, NOW + 47 * HOUR));
        assert!(is_expired(NOW, NOW + 48 * HOUR));
        assert!(
            !is_expired(NOW, NOW - HOUR),
            "a clock step back is not expiry"
        );
    }
}
