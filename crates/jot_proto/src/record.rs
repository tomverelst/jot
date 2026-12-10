//! How the records sit in a store, and the changes a plan makes to them.
//!
//! A store holds four kinds of [`Record`]: briefs by [`BriefId`], and the
//! waiting pointer, pending turn and version warning of each Claude Code
//! process by its pid (`/clear` keeps the process but starts a new session
//! id). The store only
//! reads, writes, lists and removes them; what has expired, what is corrupt
//! and what goes is decided here.

use std::fmt;
use std::str::FromStr;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::brief::{Brief, BriefId, Turn, Waiting, is_expired};
use crate::version::VersionWarning;

/// The kinds of record a store keeps apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// [`Brief`]s.
    Brief,
    /// [`Waiting`] pointers.
    Waiting,
    /// Pending [`Turn`]s.
    Pending,
    /// [`VersionWarning`]s.
    VersionWarning,
}

/// A record type a store keeps.
pub trait Record: Serialize + DeserializeOwned {
    /// Which kind of record this is.
    const KIND: Kind;
    /// What the store keys it by. Its `Display` is the stored name and its
    /// `FromStr` reads the name back, rejecting anything that is not a key.
    type Id: fmt::Debug + fmt::Display + FromStr + Clone + PartialEq;

    /// When it was made, in seconds since the Unix epoch.
    fn created(&self) -> u64;

    /// The [`Key`] of the record with this id.
    fn key(id: Self::Id) -> Key;
}

impl Record for Brief {
    const KIND: Kind = Kind::Brief;
    type Id = BriefId;

    fn created(&self) -> u64 {
        self.created
    }

    fn key(id: BriefId) -> Key {
        Key::Brief(id)
    }
}

/// Keyed by the pid of the Claude Code process it points.
impl Record for Waiting {
    const KIND: Kind = Kind::Waiting;
    type Id = u32;

    fn created(&self) -> u64 {
        self.created
    }

    fn key(pid: u32) -> Key {
        Key::Waiting(pid)
    }
}

/// Keyed by the pid of the Claude Code process the turn runs in.
impl Record for Turn {
    const KIND: Kind = Kind::Pending;
    type Id = u32;

    fn created(&self) -> u64 {
        self.created
    }

    fn key(pid: u32) -> Key {
        Key::Pending(pid)
    }
}

/// Keyed by the pid of the Claude Code process the user was warned in.
impl Record for VersionWarning {
    const KIND: Kind = Kind::VersionWarning;
    type Id = u32;

    fn created(&self) -> u64 {
        self.created
    }

    fn key(pid: u32) -> Key {
        Key::VersionWarning(pid)
    }
}

/// One record in a store, of any kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Key {
    /// The brief with this id.
    Brief(BriefId),
    /// The waiting pointer of this Claude Code process.
    Waiting(u32),
    /// The pending turn of this Claude Code process.
    Pending(u32),
    /// The version warning last shown in this Claude Code process.
    VersionWarning(u32),
}

/// A change to a store, applied in plan order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Record the `/jot` turn in flight in Claude Code process `pid`.
    BeginTurn {
        /// The Claude Code process.
        pid: u32,
        /// The turn.
        turn: Turn,
    },
    /// Write a brief.
    SaveBrief(Brief),
    /// Point the next `/clear` in Claude Code process `pid` at a brief.
    SetWaiting {
        /// The Claude Code process.
        pid: u32,
        /// The pointer.
        waiting: Waiting,
    },
    /// Note that Claude Code process `pid` was warned that the binary and
    /// the plugin differ.
    WarnVersion {
        /// The Claude Code process.
        pid: u32,
        /// What it was warned about, and in which session.
        warning: VersionWarning,
    },
    /// Delete a record; a missing one is no error.
    Remove(Key),
}

/// A record as a store lists it: its id, and the record or why it could not
/// be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored<R: Record> {
    /// The id the store keeps it under.
    pub id: R::Id,
    /// The record, or why it could not be read or parsed.
    pub record: Result<R, String>,
}

/// Every record in a store. Everything expires within two days, so the
/// caller reads them all and the plans pick what they need.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Records {
    /// The briefs.
    pub briefs: Vec<Stored<Brief>>,
    /// The waiting pointers, by Claude Code pid.
    pub waiting: Vec<Stored<Waiting>>,
    /// The pending turns, by Claude Code pid.
    pub pending: Vec<Stored<Turn>>,
    /// The version warnings, by Claude Code pid.
    pub warned: Vec<Stored<VersionWarning>>,
}

impl Records {
    /// Removes every expired brief, waiting pointer, pending turn and version
    /// warning, and any record that is corrupt. A brief another process is
    /// waiting on stays until it expires itself.
    pub(crate) fn prune(&self, now: u64) -> Vec<Effect> {
        let mut effects = expired(&self.briefs, now);
        effects.extend(expired(&self.waiting, now));
        effects.extend(expired(&self.pending, now));
        effects.extend(expired(&self.warned, now));
        effects
    }

    /// The brief stored under `id`, readable or not.
    pub(crate) fn brief(&self, id: &BriefId) -> Option<&Result<Brief, String>> {
        find(&self.briefs, id)
    }

    /// The waiting pointer of Claude Code process `pid`, readable or not.
    pub(crate) fn waiting(&self, pid: u32) -> Option<&Result<Waiting, String>> {
        find(&self.waiting, &pid)
    }

    /// The pending turn of Claude Code process `pid`, readable or not.
    pub(crate) fn pending(&self, pid: u32) -> Option<&Result<Turn, String>> {
        find(&self.pending, &pid)
    }

    /// The brief under `id` when it is readable and unexpired at `now`; a
    /// prune removes every other.
    pub(crate) fn live_brief(&self, id: &BriefId, now: u64) -> Option<&Brief> {
        live(self.brief(id), now)
    }

    /// The version warning last shown in `pid` when it is readable and
    /// unexpired.
    pub(crate) fn live_warning(&self, pid: u32, now: u64) -> Option<&VersionWarning> {
        live(find(&self.warned, &pid), now)
    }

    /// The waiting pointer of `pid` when it is readable and unexpired.
    pub(crate) fn live_waiting(&self, pid: u32, now: u64) -> Option<&Waiting> {
        live(self.waiting(pid), now)
    }

    /// The first of [`BriefId::candidates`] no stored brief has, readable or
    /// not.
    pub(crate) fn free_id(&self, now: u64, nanos: u32, pid: u32) -> Option<BriefId> {
        BriefId::candidates(now, nanos, pid)
            .find(|candidate| !self.briefs.iter().any(|stored| stored.id == *candidate))
    }
}

fn find<'a, R: Record>(entries: &'a [Stored<R>], id: &R::Id) -> Option<&'a Result<R, String>> {
    entries
        .iter()
        .find(|stored| stored.id == *id)
        .map(|stored| &stored.record)
}

fn live<R: Record>(found: Option<&Result<R, String>>, now: u64) -> Option<&R> {
    found
        .and_then(|record| record.as_ref().ok())
        .filter(|record| !is_expired(record.created(), now))
}

fn expired<R: Record>(entries: &[Stored<R>], now: u64) -> Vec<Effect> {
    entries
        .iter()
        .filter(|entry| {
            entry
                .record
                .as_ref()
                .map_or(true, |record| is_expired(record.created(), now))
        })
        .map(|entry| Effect::Remove(R::key(entry.id.clone())))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::level::Level;

    const PID: u32 = 4242;
    const OTHER_PID: u32 = 4343;
    const NOW: u64 = 1_800_000_000;
    const HOUR: u64 = 60 * 60;
    const OLD_ID: &str = "old123";
    const FRESH_ID: &str = "new123";
    const CORRUPT_ID: &str = "garbage";
    const CORRUPT: &str = "parsing garbage.json: EOF";

    fn id(id: &str) -> BriefId {
        id.parse().unwrap()
    }

    fn brief(id_text: &str, created: u64) -> Stored<Brief> {
        Stored {
            id: id(id_text),
            record: Ok(Brief {
                id: id(id_text),
                worktree: PathBuf::from("/work/a"),
                pid: PID,
                session_id: "session-a".to_owned(),
                level: Level::Mid,
                created,
                text: "text".to_owned(),
            }),
        }
    }

    fn waiting(pid: u32, id_text: &str, created: u64) -> Stored<Waiting> {
        Stored {
            id: pid,
            record: Ok(Waiting {
                id: id(id_text),
                created,
            }),
        }
    }

    fn warned(pid: u32, created: u64) -> Stored<VersionWarning> {
        Stored {
            id: pid,
            record: Ok(VersionWarning {
                session_id: "session-a".to_owned(),
                binary: "0.1.0".to_owned(),
                plugin: "0.2.0".to_owned(),
                created,
            }),
        }
    }

    fn pending(pid: u32, created: u64) -> Stored<Turn> {
        Stored {
            id: pid,
            record: Ok(Turn {
                prompt_id: "prompt".to_owned(),
                session_id: "session-a".to_owned(),
                worktree: PathBuf::from("/work/a"),
                level: Level::Light,
                created,
            }),
        }
    }

    #[test]
    fn prune_removes_expired_and_corrupt_records_only() {
        let fresh = NOW + 47 * HOUR;
        let corrupt_pending_pid = 9;
        let records = Records {
            briefs: vec![
                brief(OLD_ID, NOW),
                brief(FRESH_ID, fresh),
                Stored {
                    id: id(CORRUPT_ID),
                    record: Err(CORRUPT.to_owned()),
                },
            ],
            waiting: vec![waiting(PID, OLD_ID, NOW), waiting(PID + 1, FRESH_ID, fresh)],
            pending: vec![
                pending(OTHER_PID, NOW),
                pending(OTHER_PID + 1, fresh),
                Stored {
                    id: corrupt_pending_pid,
                    record: Err(CORRUPT.to_owned()),
                },
            ],
            warned: vec![warned(PID, NOW), warned(OTHER_PID, fresh)],
        };
        assert_eq!(
            records.prune(NOW + 48 * HOUR),
            [
                Effect::Remove(Key::Brief(id(OLD_ID))),
                Effect::Remove(Key::Brief(id(CORRUPT_ID))),
                Effect::Remove(Key::Waiting(PID)),
                Effect::Remove(Key::Pending(OTHER_PID)),
                Effect::Remove(Key::Pending(corrupt_pending_pid)),
                Effect::Remove(Key::VersionWarning(PID)),
            ],
            "fresh records stay"
        );
    }

    #[test]
    fn an_empty_store_prunes_nothing() {
        assert_eq!(Records::default().prune(NOW), []);
    }

    #[test]
    fn records_name_their_kind_and_key() {
        assert_eq!(Brief::KIND, Kind::Brief);
        assert_eq!(Waiting::KIND, Kind::Waiting);
        assert_eq!(Turn::KIND, Kind::Pending);
        assert_eq!(VersionWarning::KIND, Kind::VersionWarning);
        assert_eq!(Brief::key(id(OLD_ID)), Key::Brief(id(OLD_ID)));
        assert_eq!(Waiting::key(PID), Key::Waiting(PID));
        assert_eq!(Turn::key(PID), Key::Pending(PID));
        assert_eq!(VersionWarning::key(PID), Key::VersionWarning(PID));
    }
}
