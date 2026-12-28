//! Three of the records `jot` keeps (briefs, `/jot` turns in flight, waiting pointers), brief ids, the start time that tells a process from a later one with the same pid, the rule that expires every record with a time of its own, and the summary and age a brief is shown with.
//!
//! The version warning is in [`crate::version`] and the recall in [`crate::recall`]; [`crate::record`] describes all five kinds.

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::level::Level;

/// The longest [`Brief::summary`], in characters.
pub(crate) const SUMMARY_CHARS: usize = 60;

/// How long a brief, a pending turn, a waiting pointer or a version warning lives.
pub(crate) const EXPIRY: Duration = Duration::from_secs(48 * 60 * 60);

/// Length of a generated brief id, in base-36 digits.
const ID_LEN: usize = 6;

/// The longest brief id accepted, in characters.
const ID_MAX_LEN: usize = 16;

/// How many ids [`BriefId::candidates`] offers before the caller gives up.
const ID_ATTEMPTS: u32 = 64;

/// A saved brief.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Brief {
    /// Short id the user types, as in `/jot load <id>`.
    pub id: BriefId,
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

/// A brief's id: lowercase base-36 only, so a typed id can never name a path
/// outside the folder that holds the briefs.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct BriefId(String);

impl BriefId {
    /// The ids to try, in order, for a brief saved at `now` (and `nanos`
    /// into that second) by Claude Code process `pid`: the first one no brief
    /// has yet is the new brief's. When all are taken, give up.
    pub(crate) fn candidates(now: u64, nanos: u32, pid: u32) -> impl Iterator<Item = Self> {
        (0..ID_ATTEMPTS).map(move |attempt| {
            Self(fnv_base36(&[
                now,
                u64::from(nanos),
                u64::from(pid),
                u64::from(attempt),
            ]))
        })
    }

    /// The id as the user types it.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for BriefId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(&self.0)
    }
}

impl FromStr for BriefId {
    type Err = InvalidId;

    fn from_str(id: &str) -> Result<Self, InvalidId> {
        let valid = (1..=ID_MAX_LEN).contains(&id.len())
            && id
                .chars()
                .all(|c| c.is_ascii_digit() || c.is_ascii_lowercase());
        if valid {
            Ok(Self(id.to_owned()))
        } else {
            Err(InvalidId(id.to_owned()))
        }
    }
}

impl TryFrom<String> for BriefId {
    type Error = InvalidId;

    fn try_from(id: String) -> Result<Self, InvalidId> {
        id.parse()
    }
}

impl From<BriefId> for String {
    fn from(id: BriefId) -> Self {
        id.0
    }
}

/// The text is not a brief id. A typed error, so [`BriefId`] can be a
/// [`FromStr`] and a serde `try_from` type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidId(String);

impl fmt::Display for InvalidId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "`{}` is not a brief id; `jot ls` lists them", self.0)
    }
}

impl std::error::Error for InvalidId {}

/// FNV-1a over the seeds, as [`ID_LEN`] base-36 digits.
fn fnv_base36(seeds: &[u64]) -> String {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;
    const BASE: u32 = 36;
    let mut hash = OFFSET;
    for byte in seeds.iter().flat_map(|seed| seed.to_le_bytes()) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(PRIME);
    }
    let mut id = String::with_capacity(ID_LEN);
    for _ in 0..ID_LEN {
        let digit = u32::try_from(hash % u64::from(BASE)).unwrap_or(0);
        id.push(char::from_digit(digit, BASE).unwrap_or('0'));
        hash /= u64::from(BASE);
    }
    id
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

/// A `/jot` turn in flight: set when the command expands, taken when the turn
/// stops, so only that turn's final message is saved as the brief.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Turn {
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

/// When a process started, as the operating system reports it: on macOS,
/// microseconds after the Unix epoch; on Linux, clock ticks after boot, with
/// the id of that boot.
///
/// The operating system reuses pids, but not a pid and a start time together,
/// so the two name one process. A clock that restarts at boot repeats its
/// values after a reboot, so a start time on one holds the boot's id too: the
/// same pid and ticks in another boot are another process. The value means
/// nothing across platforms; it is only compared, whole, with another read for
/// the same pid on the same machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartTime {
    /// The boot whose clock `start` is on, or `None` for a clock that runs on
    /// across boots.
    boot_id: Option<u128>,
    /// When the process started, on that clock.
    start: u64,
}

impl StartTime {
    /// A start of `start` on a clock that runs on across boots, as macOS's
    /// microseconds after the Unix epoch.
    #[must_use]
    pub const fn new(start: u64) -> Self {
        Self {
            boot_id: None,
            start,
        }
    }

    /// A start of `start` on a clock that restarts at boot, as Linux's clock
    /// ticks, in the boot `boot_id`.
    #[must_use]
    pub const fn since_boot(boot_id: u128, start: u64) -> Self {
        Self {
            boot_id: Some(boot_id),
            start,
        }
    }
}

/// Points a Claude process at the brief its next `/clear` loads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waiting {
    /// The brief's id.
    pub id: BriefId,
    /// When the Claude Code process the pointer is keyed by started: a later
    /// process that gets the same pid has another start time, so its `/clear`
    /// does not load this brief.
    pub process_started: StartTime,
    /// When the pointer was set, in seconds since the Unix epoch.
    pub created: u64,
}

impl Waiting {
    /// Whether this pointer points at brief `id`.
    #[must_use]
    pub fn points_at(&self, id: &BriefId) -> bool {
        self.id == *id
    }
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
    const PID: u32 = 4242;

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
            id: "abc123".parse().unwrap(),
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

    #[test]
    fn ids_that_could_escape_the_store_are_rejected() {
        for id in [
            "../secrets",
            "a/b",
            "",
            "ABC",
            "x.json",
            "abcdefghijklmnopq",
        ] {
            let err = id.parse::<BriefId>().unwrap_err();
            assert_eq!(
                err.to_string(),
                format!("`{id}` is not a brief id; `jot ls` lists them")
            );
        }
        assert_eq!("abc123".parse::<BriefId>().unwrap().as_str(), "abc123");
    }

    #[test]
    fn a_stored_record_with_a_bad_id_does_not_parse() {
        let waiting = r#"{"id":"../etc","process_started":{"start":1},"created":1}"#;
        assert!(serde_json::from_str::<Waiting>(waiting).is_err());
    }

    /// A pointer written before pointers held a start time cannot be proven
    /// to belong to the process with its pid now, so it does not parse: the
    /// plans read it as absent and a prune removes it.
    #[test]
    fn a_pointer_without_a_start_time_does_not_parse() {
        let before_start_times = r#"{"id":"abc123","created":1}"#;
        assert!(serde_json::from_str::<Waiting>(before_start_times).is_err());
        let with_start_time = r#"{"id":"abc123","process_started":{"start":1},"created":1}"#;
        assert!(serde_json::from_str::<Waiting>(with_start_time).is_ok());
    }

    /// The same ticks after boot in two boots are two processes.
    #[test]
    fn a_start_time_holds_its_boot_and_round_trips() {
        let boot_id = u128::MAX - 1;
        let ticks = 8_000_000;
        let started = StartTime::since_boot(boot_id, ticks);
        assert_ne!(started, StartTime::since_boot(boot_id - 1, ticks));
        assert_ne!(started, StartTime::new(ticks));
        let json = serde_json::to_string(&started).unwrap();
        assert_eq!(serde_json::from_str::<StartTime>(&json).unwrap(), started);
    }

    #[test]
    fn candidates_are_valid_distinct_and_seeded() {
        let ids: Vec<BriefId> = BriefId::candidates(NOW, 0, PID).collect();
        assert_eq!(ids.len(), usize::try_from(ID_ATTEMPTS).unwrap());
        for id in &ids {
            assert_eq!(id.as_str().len(), ID_LEN);
            assert_eq!(id.as_str().parse::<BriefId>().as_ref(), Ok(id));
        }
        let mut distinct = ids.clone();
        distinct.sort();
        distinct.dedup();
        assert_eq!(distinct.len(), ids.len());
        assert_eq!(
            BriefId::candidates(NOW, 0, PID).next(),
            ids.first().cloned(),
            "the same seed gives the same ids"
        );
        assert_ne!(
            BriefId::candidates(NOW, 1, PID).next(),
            ids.first().cloned(),
            "another seed gives other ids"
        );
    }
}
