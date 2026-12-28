//! The records `jot` keeps, how a store keys them, and the changes a plan makes to them.
//!
//! This is the one reference for the five kinds: the four that are a [`Record`], kept as JSON, and the [`Recall`], kept as plain text.
//! The store (`jot_store`) only reads, writes, lists and removes them; what has expired, what is corrupt and what goes is decided here and in the plans of [`crate::hook`] and [`crate::command`].
//!
//! # The five kinds
//!
//! | Kind | Store path | Holds | Key |
//! |------|------------|-------|-----|
//! | [`Kind::Brief`] | `briefs/<id>.json` | a saved [`Brief`]: its text, level, worktree, session and pid | [`BriefId`] |
//! | [`Kind::Pending`] | `pending/<pid>.json` | the `/jot` [`Turn`] in flight: its `prompt_id`, session, worktree and level | Claude Code pid |
//! | [`Kind::Waiting`] | `waiting/<pid>.json` | a [`Waiting`] pointer: the id of the brief the next `/clear` loads, and when the process that set it started | Claude Code pid |
//! | [`Kind::VersionWarning`] | `warned/<pid>.json` | the [`VersionWarning`] last shown: its session and the two versions | Claude Code pid |
//! | [`Kind::Recall`] | `recall/<id>.txt` | the conversation a brief was written from, as text to search (see [`crate::recall`]) | [`BriefId`] |
//!
//! Briefs and recalls are keyed by brief id.
//! The other three are keyed by pid alone, so a process has at most one of each, and writing a new one replaces the old.
//! The operating system reuses pids, so a record keyed by a pid may be one an earlier process with that pid left, within the 48 hours before it expires.
//! Only the waiting pointer needs to tell the two apart, and it holds the start time of the process that set it ([`StartTime`]); see [Pid reuse](#pid-reuse).
//! The worktree is a field on the brief and the turn, not part of any key; `jot ls` filters briefs by it.
//!
//! Every record is readable by its owner only, from the moment its file exists, and so are the folders `jot` creates for them, the store's root included.
//! A folder of records that was there with a wider mode is closed to others at the next write into it, unless it is a symlink; when that fails, the record is written all the same.
//! A root that was there keeps its mode, as `$JOT_DIR` may name a folder shared on purpose; its parents always do.
//!
//! ## `briefs/<id>`
//!
//! - Written by the `Stop` of the `/jot` turn, from its `last_assistant_message`, under the first free id of [`BriefId::candidates`].
//! - Read by `/clear` (to load it), `/jot load <id>` (to check it exists and is unexpired), `/jot drop` (to check the brief it would drop is still there), `jot ls`, `jot show <id>`, `jot drop <id>` (to check the store holds it), and the saving `Stop`, whose new id must differ from every stored brief's ([`Records::free_id`]).
//! - Deleted by `/jot drop` (the brief this process waits on), `jot drop <id>`, and a prune; both drops also remove its recall, finished or not, and every live `waiting/<pid>` that points at it.
//!   `/clear` does not delete it, so `jot ls` still lists it and `/jot load <id>` can bring it back.
//!
//! ## `pending/<pid>`
//!
//! - Written when `/jot [level] [note]` expands, and only if the expansion carries a `prompt_id`.
//! - Read by the next `Stop` in the same process.
//! - Deleted by that `Stop`, whichever turn it ends, and by a prune.
//!   A corrupt one is kept at `Stop`, with a message saying why, until a prune removes it.
//!
//! ## `waiting/<pid>`
//!
//! - Written by the `Stop` that saves a brief, and by `/jot load <id>`, with the start time of the process that writes it; when that cannot be read, neither writes one.
//! - Read by `/clear`, `/jot drop`, `jot drop <id>`, and `jot ls`, which marks the briefs a process waits on.
//!   `/clear` and `/jot drop` act only on a pointer whose start time is this process's.
//! - Deleted by `/clear` (so a brief loads once, and an earlier process's pointer is not seen again), a prune, and the dropping of the brief it points at.
//!   When `/jot drop` or `jot drop <id>` deletes a brief, they remove every live pointer to it, so no `/clear` looks for a brief that is gone.
//!   When `/jot drop` finds its brief already gone or unreadable, it removes only its own pointer; any other pointer to that brief loads nothing and goes at its `/clear` or a prune.
//!   A drop removes another process's pointer only if, re-read just before removal, it still points at the dropped brief ([`Effect::RemoveWaitingIfPointsAt`]).
//!   A pointer written after the drop read the store survives it: one that points elsewhere stays and loads its brief, and one that points at the dropped brief (another process's `/jot load` of it, say) stays too, so that process's next `/clear` finds no brief and is a normal clear.
//!   With no lock, a pointer written in the instant between the re-read and the removal can still be lost; that process's next `/clear` is then a normal clear too.
//!
//! ## `warned/<pid>`
//!
//! - Written at the end of a hook run whose binary and plugin versions differ, unless this process holds a live warning for the same session and versions (see [`crate::version`]).
//!   Only a run with a session id and a plugin version writes one, so an ignored event never does.
//! - Read by that same check on later hook runs.
//! - Deleted only by a prune.
//!   `/clear` starts a new session id, so the new session is warned once too.
//!
//! ## `recall/<id>`
//!
//! - Written by the `Stop` that saves brief `<id>`, after the brief and the pointer ([`Effect::SaveRecall`]), from the end of the session's transcript.
//!   When that fails, or the `Stop` names no transcript, the brief and the pointer stand and the user is told why there is no recall.
//!   Unlike the other records, it is not written when its folder cannot be closed to others.
//!   It is written as `recall/<id>.tmp-<pid>` first; a process killed while writing leaves that file ([`UnfinishedRecall`]).
//! - Read by Claude in the session after `/clear`, never by `jot`: a plan only knows whether a recall is there and its path, and the `/clear` that loads the brief passes that path on.
//! - Deleted with its brief: by both drops, and by a prune when its brief is missing, expired or corrupt.
//!   It has no `created` time of its own.
//!   A drop also removes every unfinished one of its brief at once, however young: were a write under way, it then fails, and there is no brief left for it to belong to.
//!   A prune also removes an unfinished one last written an hour ago or more: a write takes seconds, so a younger one may be under way.
//! - An extra: when the recalls cannot be listed ([`Records::recalls_unread`]) or one cannot be deleted, briefs are saved, loaded, listed and dropped all the same, and the user is told.
//!   A `recall` that is a symlink or not a folder counts as one that cannot be listed; it is never followed.
//!   A `Stop` says nothing about the listing, as it fires after every turn; when it saves a brief, it says why that has no recall.
//!
//! # Why five records
//!
//! - A pending turn exists before any brief text does.
//!   The expansion knows the level and the `prompt_id`; only the `Stop` with the same `prompt_id` has the final message.
//!   Matching on `prompt_id` keeps any other turn's message from being saved as the brief.
//! - The waiting pointer is keyed by pid because `/clear` keeps the Claude Code process but starts a new session id: the pid is what the `Stop` and the `SessionStart` after `/clear` share.
//!   It is apart from the brief so that `/jot load <id>` can point a process at an older brief, and so that loading a brief once leaves the brief in place.
//! - The recall is apart from the brief because it can be megabytes: every hook run reads every brief, and Claude searches the recall as a file.
//! - The version warning remembers only that a session was told, so the warning shows once per session and not on every hook run.
//!
//! # Pid reuse
//!
//! A pid names one live process, but once that process exits the operating system may give the pid to a new one, which may be another Claude Code session in another project.
//! The pid and the start time of the process together name one process (on Linux, where the start time counts clock ticks from boot, the start time holds the boot's id too, so a reboot within the 48 hours does not repeat it), so a waiting pointer holds the start time of the process that set it ([`Waiting::process_started`]), and a hook gets the start time of the process it runs for ([`Inputs::process_started`](crate::Inputs::process_started)).
//!
//! - `/clear` loads the brief only when the two are equal; a pointer an earlier process left is removed unloaded, so the new session's `/clear` is a normal clear.
//!   `/jot drop` finds no brief waiting and drops nothing.
//! - When the hook cannot read the start time, no pointer can be proven to be this process's: the `Stop` saves the brief but points no `/clear` at it, `/jot load <id>` sets nothing, `/jot drop` drops nothing, and `/clear` removes the pointer without loading it; each tells the user why, and the brief stays for `jot show <id>`.
//! - A pointer written before pointers held a start time does not parse: like any corrupt record it is read as absent and a prune removes it, and its brief stays for `/jot load <id>`.
//!   It cannot be told from an earlier process's, so loading it would risk exactly the mistake the start time prevents.
//!   So upgrading to a `jot` with start times drops any brief waiting at the time: the next `/clear` is a normal clear, and `/jot load <id>` makes the brief the waiting one again.
//! - The pending turn needs no start time: the `Stop` saves it only when its `prompt_id`, unique to one prompt, is the one that stopped, so a later process's `Stop` only removes it.
//! - The version warning needs none either: it covers only the session it names, and a later process runs other sessions, so it is warned as if no record were there.
//!
//! # Lifecycle
//!
//! 1. `/jot` expands: `pending/<pid>` is written.
//! 2. That turn stops: its `Stop` carries the same `prompt_id`, so `pending/<pid>` goes, and its `last_assistant_message` is written to `briefs/<id>` with `waiting/<pid>` pointing at it, and the conversation to `recall/<id>`.
//!    The `Stop` of any other turn finds no pending turn, or one with another `prompt_id`; it removes `pending/<pid>` if there is one and saves nothing.
//!    The `Stop` also removes `pending/<pid>` and saves nothing when the turn has expired, when the message is empty (and says so), or when no brief id is free (and says so).
//!    A corrupt `pending/<pid>` is kept, with a message saying why, until a prune removes it.
//! 3. `/clear` in the same process: the brief `waiting/<pid>` points at goes in as context, with the path of `recall/<id>` when there is one, and `waiting/<pid>` goes; the brief and the recall stay.
//!    A `/clear` in a later process with the same pid finds another start time in `waiting/<pid>`: it loads nothing, and `waiting/<pid>` goes.
//!
//! # Expiry and pruning
//!
//! Every record but the recall expires 48 hours after its `created` time ([`EXPIRY`](crate::brief::EXPIRY)); a recall goes with its brief.
//! The plans read an expired record as absent, with three exceptions: `jot drop <id>` deletes a brief the store holds even when it is expired or corrupt, `Stop` removes an expired pending turn (without saving it) since no prune runs on `Stop`, and a new brief's id skips the ids of every stored brief, expired or corrupt ones too.
//! A prune ([`Records::prune`]) removes every expired or corrupt record of the other four kinds, every recall whose brief is not live, and every recall a killed process left unfinished.
//! Each record expires on its own clock: a brief a process waits on goes when the brief expires, whatever the pointer's age.
//! A prune runs first on every `/jot` command, on every `/clear`, and on `jot ls`; in a hook its removals are the plan's first effects.
//! It never runs on `Stop`, which fires after every turn, nor on `jot show` or `jot drop`.

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::brief::{Brief, BriefId, StartTime, Turn, Waiting, is_expired};
use crate::version::VersionWarning;

/// How long after its last write an unfinished recall is taken for a leftover,
/// in seconds. Writing one takes seconds.
const UNFINISHED_IS_LEFT_AFTER: u64 = 60 * 60;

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
    /// [`Recall`]s: plain text, not a [`Record`].
    Recall,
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
    /// The recall of the brief with this id.
    Recall(BriefId),
    /// What process `pid` wrote of the recall of brief `id`.
    UnfinishedRecall {
        /// The brief.
        id: BriefId,
        /// The `jot` process that was writing.
        pid: u32,
    },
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
    /// Write the recall of a brief: what [`crate::recall::text`] makes of
    /// the session's transcript, which is read when this is applied and not
    /// before, as it can be tens of megabytes. When this fails, the effects
    /// around it still apply and the user is told
    /// ([`crate::recall::not_saved`]).
    SaveRecall {
        /// The brief, saved by an earlier effect.
        id: BriefId,
        /// The transcript of the session that wrote the brief.
        transcript: PathBuf,
    },
    /// Delete a record; a missing one is no error. When a recall, finished
    /// or not, cannot be deleted, the effects after it still apply and the
    /// user is told ([`crate::recall::not_removed`]).
    Remove(Key),
    /// Delete the waiting pointer of Claude Code process `pid` only if, when
    /// applied, it still points at `brief`: re-read just before removal, so
    /// a pointer another process wrote since the plan read the store stays.
    /// A missing or unreadable pointer is left alone.
    RemoveWaitingIfPointsAt {
        /// The Claude Code process.
        pid: u32,
        /// The dropped brief the pointer must still point at.
        brief: BriefId,
    },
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

/// The recall of a brief, as a store lists it. The plans need only to know
/// that it is there and where, never its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recall {
    /// The brief it belongs to.
    pub id: BriefId,
    /// The full path of the file.
    pub path: PathBuf,
}

/// A recall some process has begun to write and not finished: it is at it
/// now, or was killed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnfinishedRecall {
    /// The brief it belongs to.
    pub id: BriefId,
    /// The `jot` process that writes or wrote it.
    pub pid: u32,
    /// When it was last written to, in seconds since the Unix epoch.
    pub written: u64,
}

impl UnfinishedRecall {
    /// The effect that deletes it.
    fn removal(&self) -> Effect {
        Effect::Remove(Key::UnfinishedRecall {
            id: self.id.clone(),
            pid: self.pid,
        })
    }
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
    /// The recalls. List them before the briefs: a recall is written after
    /// its brief, so one listed first has its brief in a later listing, and
    /// a prune does not take it for one whose brief is gone.
    pub recalls: Vec<Recall>,
    /// The recalls being written, or left by a killed process.
    pub unfinished_recalls: Vec<UnfinishedRecall>,
    /// Why the recalls could not be listed, in which case both lists of them
    /// are empty. Everything but the recalls works without them.
    pub recalls_unread: Option<String>,
}

impl Records {
    /// Removes every expired brief, waiting pointer, pending turn and version
    /// warning, any record that is corrupt, every recall whose brief is
    /// not live, and every unfinished recall nobody is writing any more. A brief another process is waiting on stays until it expires
    /// itself.
    pub(crate) fn prune(&self, now: u64) -> Vec<Effect> {
        let mut effects = expired(&self.briefs, now);
        effects.extend(expired(&self.waiting, now));
        effects.extend(expired(&self.pending, now));
        effects.extend(expired(&self.warned, now));
        effects.extend(
            self.recalls
                .iter()
                .filter(|recall| self.live_brief(&recall.id, now).is_none())
                .map(|recall| Effect::Remove(Key::Recall(recall.id.clone()))),
        );
        effects.extend(
            self.unfinished_recalls
                .iter()
                .filter(|recall| now.saturating_sub(recall.written) >= UNFINISHED_IS_LEFT_AFTER)
                .map(UnfinishedRecall::removal),
        );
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

    /// The recall of brief `id`, when the store has one.
    pub(crate) fn recall(&self, id: &BriefId) -> Option<&Recall> {
        self.recalls.iter().find(|recall| recall.id == *id)
    }

    /// The version warning last shown in `pid` when it is readable and
    /// unexpired.
    pub(crate) fn live_warning(&self, pid: u32, now: u64) -> Option<&VersionWarning> {
        live(find(&self.warned, &pid), now)
    }

    /// The waiting pointer of `pid` when it is readable and unexpired,
    /// whichever process with that pid set it.
    pub(crate) fn live_waiting(&self, pid: u32, now: u64) -> Option<&Waiting> {
        live(self.waiting(pid), now)
    }

    /// The live waiting pointer of `pid` when the process with that pid now,
    /// which started at `process_started`, set it. One an earlier process
    /// with the same pid set is not this process's.
    pub(crate) fn own_waiting(
        &self,
        pid: u32,
        process_started: StartTime,
        now: u64,
    ) -> Option<&Waiting> {
        self.live_waiting(pid, now)
            .filter(|waiting| waiting.process_started == process_started)
    }

    /// Deletes brief `id`, its recall, whatever processes wrote of that recall
    /// without finishing, and every live waiting pointer to the brief, so no
    /// `/clear` looks for a brief that is gone. `/jot drop` and
    /// `jot drop <id>` both drop a brief this way. An expired or corrupt
    /// pointer is already read as absent and is left to a prune. Each
    /// pointer goes by [`Effect::RemoveWaitingIfPointsAt`], so one rewritten since these
    /// records were read stays.
    pub(crate) fn drop_brief(&self, id: &BriefId, now: u64) -> Vec<Effect> {
        let mut effects: Vec<Effect> = self
            .waiting
            .iter()
            .filter(|stored| {
                live(Some(&stored.record), now).is_some_and(|waiting| waiting.id == *id)
            })
            .map(|stored| Effect::RemoveWaitingIfPointsAt {
                pid: stored.id,
                brief: id.clone(),
            })
            .collect();
        // Whether or not these records list one: it may have been written since.
        effects.push(Effect::Remove(Key::Recall(id.clone())));
        effects.extend(
            self.unfinished_recalls
                .iter()
                .filter(|recall| recall.id == *id)
                .map(UnfinishedRecall::removal),
        );
        // The brief goes last: if applying fails partway, the brief survives and the drop can be run again.
        // A recall that cannot be deleted is no such failure; a prune tries it again.
        effects.push(Effect::Remove(Key::Brief(id.clone())));
        effects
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
    const STARTED: StartTime = StartTime::new(1_700_000_000_000_000);
    const NOW: u64 = 1_800_000_000;
    const HOUR: u64 = 60 * 60;
    const OLD_ID: &str = "old123";
    const FRESH_ID: &str = "new123";
    const CORRUPT_ID: &str = "garbage";
    const CORRUPT: &str = "parsing garbage.json: EOF";
    /// An id no brief has.
    const GONE_ID: &str = "gone12";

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

    fn recall(id_text: &str) -> Recall {
        Recall {
            id: id(id_text),
            path: PathBuf::from(format!("/store/recall/{id_text}.txt")),
        }
    }

    fn waiting(pid: u32, id_text: &str, created: u64) -> Stored<Waiting> {
        Stored {
            id: pid,
            record: Ok(Waiting {
                id: id(id_text),
                process_started: STARTED,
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
            recalls: [OLD_ID, FRESH_ID, CORRUPT_ID, GONE_ID].map(recall).to_vec(),
            ..Records::default()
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
                Effect::Remove(Key::Recall(id(OLD_ID))),
                Effect::Remove(Key::Recall(id(CORRUPT_ID))),
                Effect::Remove(Key::Recall(id(GONE_ID))),
            ],
            "fresh records stay, and the recall of a fresh brief"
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
