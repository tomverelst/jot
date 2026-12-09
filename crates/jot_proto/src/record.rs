//! How the records sit in a store, and the changes a plan makes to them.
//!
//! A store holds three kinds of [`Record`]: briefs by [`BriefId`], and the
//! waiting pointer and pending turn of each Claude Code process by its pid
//! (`/clear` keeps the process but starts a new session id). The store only
//! reads, writes, lists and removes them; what has expired, what is corrupt
//! and what goes is decided here.

use std::fmt;
use std::str::FromStr;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::brief::{Brief, BriefId, Turn, Waiting, is_expired};

/// The kinds of record a store keeps apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// [`Brief`]s.
    Brief,
    /// [`Waiting`] pointers.
    Waiting,
    /// Pending [`Turn`]s.
    Pending,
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

/// One record in a store, of any kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Key {
    /// The brief with this id.
    Brief(BriefId),
    /// The waiting pointer of this Claude Code process.
    Waiting(u32),
    /// The pending turn of this Claude Code process.
    Pending(u32),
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
    /// Delete a record; a missing one is no error.
    Remove(Key),
}

/// A record as a store lists it: its id, and the record unless it could not
/// be read or parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored<R: Record> {
    /// The id the store keeps it under.
    pub id: R::Id,
    /// The record; `None` when it is corrupt or unreadable.
    pub record: Option<R>,
}

/// Every record in a store, as listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// The briefs.
    pub briefs: Vec<Stored<Brief>>,
    /// The waiting pointers.
    pub waiting: Vec<Stored<Waiting>>,
    /// The pending turns.
    pub pending: Vec<Stored<Turn>>,
}

impl Snapshot {
    /// Removes every expired brief, waiting pointer and pending turn, and any
    /// record that is corrupt. A brief another process is waiting on stays
    /// until it expires itself.
    #[must_use]
    pub fn prune(&self, now: u64) -> Vec<Effect> {
        let mut effects = expired(&self.briefs, now);
        effects.extend(expired(&self.waiting, now));
        effects.extend(expired(&self.pending, now));
        effects
    }
}

fn expired<R: Record>(entries: &[Stored<R>], now: u64) -> Vec<Effect> {
    entries
        .iter()
        .filter(|entry| {
            entry
                .record
                .as_ref()
                .is_none_or(|record| is_expired(record.created(), now))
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

    fn id(id: &str) -> BriefId {
        id.parse().unwrap()
    }

    fn brief(id_text: &str, created: u64) -> Stored<Brief> {
        Stored {
            id: id(id_text),
            record: Some(Brief {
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
            record: Some(Waiting {
                id: id(id_text),
                created,
            }),
        }
    }

    fn pending(pid: u32, created: u64) -> Stored<Turn> {
        Stored {
            id: pid,
            record: Some(Turn {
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
        let snapshot = Snapshot {
            briefs: vec![
                brief(OLD_ID, NOW),
                brief(FRESH_ID, fresh),
                Stored {
                    id: id(CORRUPT_ID),
                    record: None,
                },
            ],
            waiting: vec![waiting(PID, OLD_ID, NOW), waiting(PID + 1, FRESH_ID, fresh)],
            pending: vec![
                pending(OTHER_PID, NOW),
                pending(OTHER_PID + 1, fresh),
                Stored {
                    id: corrupt_pending_pid,
                    record: None,
                },
            ],
        };
        assert_eq!(
            snapshot.prune(NOW + 48 * HOUR),
            [
                Effect::Remove(Key::Brief(id(OLD_ID))),
                Effect::Remove(Key::Brief(id(CORRUPT_ID))),
                Effect::Remove(Key::Waiting(PID)),
                Effect::Remove(Key::Pending(OTHER_PID)),
                Effect::Remove(Key::Pending(corrupt_pending_pid)),
            ],
            "fresh records stay"
        );
    }

    #[test]
    fn an_empty_store_prunes_nothing() {
        let empty = Snapshot {
            briefs: Vec::new(),
            waiting: Vec::new(),
            pending: Vec::new(),
        };
        assert_eq!(empty.prune(NOW), []);
    }

    #[test]
    fn records_name_their_kind_and_key() {
        assert_eq!(Brief::KIND, Kind::Brief);
        assert_eq!(Waiting::KIND, Kind::Waiting);
        assert_eq!(Turn::KIND, Kind::Pending);
        assert_eq!(Brief::key(id(OLD_ID)), Key::Brief(id(OLD_ID)));
        assert_eq!(Waiting::key(PID), Key::Waiting(PID));
        assert_eq!(Turn::key(PID), Key::Pending(PID));
    }
}
