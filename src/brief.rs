//! The records `jot` keeps: briefs, `/jot` turns in flight, waiting pointers,
//! and the rule that expires all three; plus what `jot ls` returns and the
//! summary and age a brief is shown with.

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::level::Level;

/// The longest [`Brief::summary`], in characters.
pub(crate) const SUMMARY_CHARS: usize = 60;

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

impl Brief {
    /// The first line with words in it, without Markdown heading or emphasis
    /// marks, cut short with an ellipsis when it runs long.
    #[must_use]
    pub fn summary(&self) -> String {
        let line = self
            .text
            .lines()
            .map(|line| {
                line.trim()
                    .trim_start_matches('#')
                    .trim()
                    .trim_matches('*')
                    .trim()
            })
            .find(|line| !line.is_empty())
            .unwrap_or("");
        if line.chars().count() <= SUMMARY_CHARS {
            return line.to_owned();
        }
        let cut: String = line.chars().take(SUMMARY_CHARS - 1).collect();
        format!("{}…", cut.trim_end())
    }

    /// How old the brief is at `now`, in seconds since the Unix epoch.
    #[must_use]
    pub fn age(&self, now: u64) -> Age {
        Age::between(self.created, now)
    }
}

/// How long ago something happened; shown short: `<1m`, `42m`, `5h`, `2d`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Age {
    secs: u64,
}

impl Age {
    /// The time from `created` to `now`. A clock that stepped back reads as
    /// no time passed.
    fn between(created: u64, now: u64) -> Self {
        Self {
            secs: now.saturating_sub(created),
        }
    }
}

/// Pads like a string, so `{age:>4}` aligns a column.
impl fmt::Display for Age {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let secs = self.secs;
        let short = match secs {
            0..60 => "<1m".to_owned(),
            60..3_600 => format!("{}m", secs / 60),
            3_600..86_400 => format!("{}h", secs / 3_600),
            _ => format!("{}d", secs / 86_400),
        };
        f.pad(&short)
    }
}

/// What `jot ls` returns: the briefs written in one folder, newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    /// The folder listed.
    pub worktree: PathBuf,
    /// When the listing was taken, in seconds since the Unix epoch. Ages are
    /// relative to it, so showing a listing needs no clock.
    pub listed_at: u64,
    /// The folder's unexpired briefs, newest first.
    pub briefs: Vec<ListedBrief>,
}

/// One brief in a [`Listing`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedBrief {
    /// The brief.
    pub brief: Brief,
    /// Whether some Claude process loads it on its next `/clear`.
    pub waiting: bool,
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
    use crate::level::Level;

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

    fn brief(text: &str) -> Brief {
        Brief {
            id: "abc123".to_owned(),
            worktree: PathBuf::from("/work/a"),
            pid: 7,
            session_id: "session".to_owned(),
            level: Level::Light,
            created: NOW,
            text: text.to_owned(),
        }
    }

    #[test]
    fn summary_is_the_first_line_with_words() {
        assert_eq!(brief("\n## Goal\nFix it").summary(), "Goal");
        assert_eq!(brief("**Core**").summary(), "Core");
        assert_eq!(brief("").summary(), "");
        let cut = brief(&"word ".repeat(30)).summary();
        assert_eq!(cut.chars().count(), SUMMARY_CHARS);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn ages_are_short() {
        assert_eq!(Age::between(NOW, NOW + 59).to_string(), "<1m");
        assert_eq!(Age::between(NOW, NOW + 42 * 60).to_string(), "42m");
        assert_eq!(Age::between(NOW, NOW + 5 * HOUR).to_string(), "5h");
        assert_eq!(Age::between(NOW, NOW + 2 * 24 * HOUR).to_string(), "2d");
        assert_eq!(
            Age::between(NOW, NOW - 10).to_string(),
            "<1m",
            "a clock step back is not negative"
        );
        assert_eq!(brief("").age(NOW + 59), Age::between(NOW, NOW + 59));
    }

    #[test]
    fn age_pads_like_a_string() {
        assert_eq!(format!("{:>4}", Age::between(NOW, NOW)), " <1m");
    }
}
