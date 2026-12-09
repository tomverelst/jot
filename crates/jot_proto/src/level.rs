//! Brief levels (`light`, `mid`, `detailed`) and their size limits.
//!
//! The limits are in words, because a model keeps to a word budget far better
//! than to a character or token count. They exclude the "Kept on request"
//! section, which is never trimmed. `detailed` stays well under the
//! 10,000-character cap Claude Code puts on a hook's `additionalContext`, so the
//! brief reaches the next session whole.
//!
//! Each limit is a ceiling, not a target: most briefs should end well under it.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Word limit of a `light` brief.
pub const LIGHT_WORDS: u32 = 200;
/// Word limit of a `mid` brief.
pub const MID_WORDS: u32 = 500;
/// Word limit of a `detailed` brief.
pub const DETAILED_WORDS: u32 = 1200;

/// Word cap of the Core section (goal, current state, next steps), the same at
/// every level.
///
/// Core is what a fresh session reads first and must be enough to start from
/// on its own, so it stays small whatever the level: a deeper brief adds
/// sections, not a longer Core. 150 words is about 1,000 characters, a short
/// paragraph per item, and leaves a `light` brief, which is mostly Core, room
/// for its title and a line or two under the `light` limit.
pub const CORE_WORDS: u32 = 150;

/// How much a brief holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// Goal, current state, next step.
    Light,
    /// Adds constraints, decisions, state detail, pitfalls. The default.
    #[default]
    Mid,
    /// Adds rationale, history, test results, risks, a step checklist.
    Detailed,
}

impl Level {
    /// The most words the brief may use, the "Kept on request" section aside.
    #[must_use]
    pub const fn word_limit(self) -> u32 {
        match self {
            Self::Light => LIGHT_WORDS,
            Self::Mid => MID_WORDS,
            Self::Detailed => DETAILED_WORDS,
        }
    }

    /// The name the user types, as in `/jot detailed`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Mid => "mid",
            Self::Detailed => "detailed",
        }
    }
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.name())
    }
}

/// The word is not a level name.
#[derive(Debug, PartialEq, Eq)]
pub struct NotALevel;

impl FromStr for Level {
    type Err = NotALevel;

    /// Case-insensitive, so `/jot Light` works.
    fn from_str(word: &str) -> Result<Self, NotALevel> {
        [Self::Light, Self::Mid, Self::Detailed]
            .into_iter()
            .find(|level| level.name().eq_ignore_ascii_case(word))
            .ok_or(NotALevel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_level_is_mid() {
        assert_eq!(Level::default(), Level::Mid);
    }

    #[test]
    fn level_names_parse_case_insensitively() {
        assert_eq!("light".parse(), Ok(Level::Light));
        assert_eq!("MID".parse(), Ok(Level::Mid));
        assert_eq!("Detailed".parse(), Ok(Level::Detailed));
        assert_eq!("keep".parse::<Level>(), Err(NotALevel));
    }

    #[test]
    fn word_limits_grow_with_the_level() {
        assert!(Level::Light.word_limit() < Level::Mid.word_limit());
        assert!(Level::Mid.word_limit() < Level::Detailed.word_limit());
    }

    #[test]
    fn core_fits_inside_the_smallest_brief() {
        assert_eq!(CORE_WORDS, 150);
        assert!(CORE_WORDS < Level::Light.word_limit());
    }

    #[test]
    fn display_round_trips_through_parse() {
        for level in [Level::Light, Level::Mid, Level::Detailed] {
            assert_eq!(level.to_string().parse(), Ok(level));
        }
    }
}
