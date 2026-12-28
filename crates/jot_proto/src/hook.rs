//! What `jot` does on `UserPromptExpansion`, `Stop` and `SessionStart`.
//!
//! Each [`Event`] becomes an [`Intent`]:
//!
//! - `/jot [level] [note]` expands: [`Intent::Write`], and `additionalContext` gives the model the level, its word limit and the note to keep.
//! - `/jot drop` and `/jot load <id>` expand: [`Intent::Drop`] and [`Intent::Load`] (or [`Intent::LoadWithoutId`]), answered here; the expansion is blocked and `reason` tells the user the outcome, so no model turn runs.
//! - Any turn stops: [`Intent::Finish`], which saves the brief only when it is the `/jot` turn.
//! - `SessionStart` with `source: clear`: [`Intent::LoadAfterClear`], and the waiting brief goes in as `additionalContext`.
//! - Anything else: [`Intent::Ignore`].
//!
//! The lifecycle from `/jot` through `Stop` to `/clear`, the records each step writes, reads and deletes, and when they expire and are pruned are described once, in [`crate::record`].
//!
//! [`Intent::plan`] turns an intent, every [`Records`] in the store and the run's [`Inputs`] (pid and start time, time, versions) into a [`Plan`]: the [`Effect`]s for the caller to apply, in order, and the [`Output`] to print.
//! A waiting pointer belongs to this process only when its start time is this process's: the operating system reuses pids, and a pointer an earlier process with the same pid left is never loaded or dropped.
//! When this process's start time cannot be read, no pointer can be proven to be its own: `/clear` loads nothing, the `Stop` saves the brief without pointing `/clear` at it, `/jot load` sets nothing and `/jot drop` drops nothing, and each says why.
//! A plan can end with the warning that the binary and the plugin differ (see [`crate::version`]).

use std::path::{Path, PathBuf};

use jot_claude_hooks::{
    Event, Expansion, Output, SESSION_START, SessionSource, USER_PROMPT_EXPANSION,
};

use crate::brief::{Brief, BriefId, StartTime, Turn, Waiting, is_expired};
use crate::level::Level;
use crate::recall;
use crate::record::{Effect, Key, Records};
use crate::request::{COMMAND_NAMES, Request, brief_instructions};
use crate::version::warn_once;

/// Shown when the expansion carries no `prompt_id` to match its `Stop` by.
const NO_PROMPT_ID: &str = "jot: this Claude Code sends no prompt_id with /jot, so the brief \
     cannot be told apart from other turns and will not be saved.";

/// Why a plan cannot tell this process's waiting pointer from one an
/// earlier process with the same pid left.
const UNKNOWN_START: &str = "jot could not read when this Claude Code process started, so it \
     cannot tell this process from an earlier one with the same pid";

/// Why a brief has no recall when the `Stop` has no `transcript_path`.
const NO_TRANSCRIPT: &str = "this Claude Code does not say where the transcript is";

/// What an event asks `jot` to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Intent {
    /// Not for `jot`: another command, another `SessionStart`, another event.
    Ignore,
    /// `/jot [level] [note]`: instruct the model and begin a turn.
    Write {
        /// How much the brief holds.
        level: Level,
        /// What the user named to keep.
        note: Option<String>,
        /// Ties the turn to its `Stop`; without it nothing is saved.
        prompt_id: Option<String>,
        /// The session the turn runs in.
        session_id: String,
        /// The folder the session runs in: the event's `cwd`, which the
        /// caller resolves through symlinks first.
        worktree: PathBuf,
    },
    /// `/jot drop`.
    Drop {
        /// The session the command ran in.
        session_id: String,
    },
    /// `/jot load <id>`.
    Load {
        /// The id as typed.
        id: String,
        /// The session the command ran in.
        session_id: String,
    },
    /// `/jot load` with no id.
    LoadWithoutId {
        /// The session the command ran in.
        session_id: String,
    },
    /// A turn stopped: save it if it is the `/jot` turn.
    Finish {
        /// The prompt the turn answered.
        prompt_id: Option<String>,
        /// The session that stopped.
        session_id: String,
        /// The turn's final assistant message.
        message: Option<String>,
        /// The session's transcript, for the brief's recall.
        transcript: Option<PathBuf>,
    },
    /// `/clear`: load the waiting brief into the fresh session.
    LoadAfterClear {
        /// The fresh session, when the event names it.
        session_id: Option<String>,
    },
}

/// What a hook run brings besides the event and the records: what the
/// event does not carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Inputs<'a> {
    /// The Claude Code process the hook runs for.
    pub pid: u32,
    /// When process `pid` started, or `None` when it could not be read; then
    /// no waiting pointer is set, loaded or dropped.
    pub process_started: Option<StartTime>,
    /// The current time, in seconds since the Unix epoch.
    pub now: u64,
    /// Nanoseconds into the current second: entropy for a new brief's id.
    pub nanos: u32,
    /// The `jot` binary's own version.
    pub binary_version: &'a str,
    /// The version of the plugin running the hook, when its manifest could
    /// be read.
    pub plugin_version: Option<&'a str>,
}

/// What to do for one event: apply `effects` in order, then print `output`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    /// Changes to the store.
    pub effects: Vec<Effect>,
    /// The hook's JSON output, if any.
    pub output: Option<Output>,
}

impl Plan {
    /// What to print once the effects are applied: the output, and after its
    /// message `notice`, what went wrong that the rest of the plan did not
    /// need.
    #[must_use]
    pub fn output_with(self, notice: Option<String>) -> Option<Output> {
        let Some(notice) = notice else {
            return self.output;
        };
        let mut output = self.output.unwrap_or_default();
        output.add_message(&notice);
        Some(output)
    }
}

impl Intent {
    /// What the event asks for.
    #[must_use]
    pub fn from_event(event: Event) -> Self {
        match event {
            Event::UserPromptExpansion(expansion) => Self::from_expansion(expansion),
            Event::Stop(stop) => Self::Finish {
                prompt_id: stop.prompt_id,
                session_id: stop.session_id,
                message: stop.last_assistant_message,
                transcript: stop.transcript_path,
            },
            Event::SessionStart(start) if start.source == SessionSource::Clear => {
                Self::LoadAfterClear {
                    session_id: start.session_id,
                }
            }
            Event::SessionStart(_) | Event::Other => Self::Ignore,
        }
    }

    fn from_expansion(expansion: Expansion) -> Self {
        if !COMMAND_NAMES.contains(&expansion.command_name.as_str()) {
            return Self::Ignore;
        }
        let session_id = expansion.session_id;
        match Request::parse(&expansion.command_args) {
            Request::Write { level, note } => Self::Write {
                level,
                note,
                prompt_id: expansion.prompt_id,
                session_id,
                worktree: expansion.cwd,
            },
            Request::Drop => Self::Drop { session_id },
            Request::Load(id) => Self::Load { id, session_id },
            Request::LoadWithoutId => Self::LoadWithoutId { session_id },
        }
    }

    /// The session the event belongs to, when it names one.
    pub(crate) fn session_id(&self) -> Option<&str> {
        match self {
            Self::Ignore => None,
            Self::Write { session_id, .. }
            | Self::Drop { session_id }
            | Self::Load { session_id, .. }
            | Self::LoadWithoutId { session_id }
            | Self::Finish { session_id, .. } => Some(session_id),
            Self::LoadAfterClear { session_id } => session_id.as_deref(),
        }
    }

    /// Whether the plan sweeps out expired and corrupt records first: on
    /// every `/jot` command and every `/clear`, never on the `Stop` of every
    /// turn.
    fn prunes(&self) -> bool {
        !matches!(self, Self::Ignore | Self::Finish { .. })
    }

    /// The plan for this intent over every record in the store.
    #[must_use]
    pub fn plan(&self, records: &Records, inputs: Inputs<'_>) -> Plan {
        let mut effects = if self.prunes() {
            records.prune(inputs.now)
        } else {
            Vec::new()
        };
        let plan = self.plan_after_prune(records, inputs);
        effects.extend(plan.effects);
        // Not at every `Stop`: one that saves a brief says why it has no recall.
        let notice = records
            .recalls_unread
            .as_deref()
            .filter(|_| self.prunes())
            .map(recall::not_listed);
        let plan = Plan {
            effects,
            output: Plan {
                effects: Vec::new(),
                output: plan.output,
            }
            .output_with(notice),
        };
        warn_once(plan, records, self.session_id(), inputs)
    }

    /// The plan, past any prune: records a prune removes are read as absent.
    fn plan_after_prune(&self, records: &Records, inputs: Inputs<'_>) -> Plan {
        let Inputs { pid, now, .. } = inputs;
        match self {
            Self::Ignore => Plan::default(),
            Self::Write {
                level,
                note,
                prompt_id,
                session_id,
                worktree,
            } => {
                let mut output = Output::context(
                    USER_PROMPT_EXPANSION,
                    brief_instructions(*level, note.as_deref()),
                );
                // The prompt id is what ties this turn to its `Stop`; without
                // it no message can be safely claimed as the brief.
                let Some(prompt_id) = prompt_id else {
                    output.system_message = Some(NO_PROMPT_ID.to_owned());
                    return Plan {
                        effects: Vec::new(),
                        output: Some(output),
                    };
                };
                Plan {
                    effects: vec![Effect::BeginTurn {
                        pid,
                        turn: Turn {
                            prompt_id: prompt_id.clone(),
                            session_id: session_id.clone(),
                            worktree: worktree.clone(),
                            level: *level,
                            created: now,
                        },
                    }],
                    output: Some(output),
                }
            }
            Self::Drop { .. } => match own_waiting(records, inputs) {
                Ok(Some(waiting)) => drop_waiting(records, &waiting.id, pid, now),
                Ok(None) => blocked("jot: no brief is waiting; the next /clear is a normal clear."),
                Err(StartTimeUnknown) => blocked(&format!(
                    "jot: could not drop the waiting brief: {UNKNOWN_START}. `jot drop <id>` \
                     drops a brief by id."
                )),
            },
            Self::Load { id, .. } => load(id, records, inputs),
            Self::LoadWithoutId { .. } => {
                blocked("jot: say which brief, as in `/jot load <id>`; `jot ls` lists them.")
            }
            Self::Finish {
                prompt_id,
                session_id,
                message,
                transcript,
            } => finish(
                records,
                prompt_id.as_deref(),
                session_id,
                message.as_deref(),
                transcript.as_deref(),
                inputs,
            ),
            Self::LoadAfterClear { .. } => load_after_clear(records, inputs),
        }
    }

    /// What the hook says when reading the store or applying the plan failed.
    /// `/jot drop` and `/jot load` still block with a reason, so the command
    /// never reaches the model; anything else stays an error.
    ///
    /// # Errors
    ///
    /// `err` itself, unless the intent answers it with a reason.
    pub fn failure(&self, err: anyhow::Error) -> anyhow::Result<Option<Output>> {
        match self {
            Self::Drop { .. } => Ok(Some(Output::block(format!(
                "jot: could not drop the brief: {err:#}"
            )))),
            Self::Load { id, .. } => Ok(Some(could_not_load(id, &err))),
            _ => Err(err),
        }
    }
}

/// A live waiting pointer for this pid that this process's start time is
/// unknown for, so it may be an earlier process's.
struct StartTimeUnknown;

/// This process's live waiting pointer: `None` when there is none, or when
/// an earlier process with the same pid set it.
///
/// # Errors
///
/// [`StartTimeUnknown`] when there is a live pointer for the pid but this process's
/// start time could not be read.
fn own_waiting<'r>(
    records: &'r Records,
    inputs: Inputs<'_>,
) -> Result<Option<&'r Waiting>, StartTimeUnknown> {
    let Inputs {
        pid,
        process_started,
        now,
        ..
    } = inputs;
    match process_started {
        Some(started) => Ok(records.own_waiting(pid, started, now)),
        None if records.live_waiting(pid, now).is_some() => Err(StartTimeUnknown),
        None => Ok(None),
    }
}

/// No effects; the prompt is blocked with `reason`.
fn blocked(reason: &str) -> Plan {
    Plan {
        effects: Vec::new(),
        output: Some(Output::block(reason)),
    }
}

/// The block when `/jot load <id>` failed with `err`.
fn could_not_load(id: &str, err: &dyn std::fmt::Display) -> Output {
    Output::block(format!("jot: could not load brief `{id}`: {err:#}"))
}

/// `/jot load <id>`: a valid, unexpired brief becomes the waiting one, when
/// this process's start time is known to set the pointer with.
fn load(typed: &str, records: &Records, inputs: Inputs<'_>) -> Plan {
    let Inputs {
        pid,
        process_started,
        now,
        ..
    } = inputs;
    let id = match typed.parse::<BriefId>() {
        Ok(id) => id,
        Err(err) => {
            return Plan {
                effects: Vec::new(),
                output: Some(could_not_load(typed, &err)),
            };
        }
    };
    let Some(process_started) = process_started else {
        return Plan {
            effects: Vec::new(),
            output: Some(could_not_load(typed, &UNKNOWN_START)),
        };
    };
    match records.live_brief(&id, now) {
        Some(brief) => Plan {
            output: Some(Output::block(format!(
                "jot: brief {} ({}, written {} ago) is waiting; /clear to continue from it.",
                brief.id,
                brief.level,
                brief.age(now)
            ))),
            effects: vec![Effect::SetWaiting {
                pid,
                waiting: Waiting {
                    id,
                    process_started,
                    created: now,
                },
            }],
        },
        None => blocked(&format!(
            "jot: no brief `{typed}`; it may have expired. `jot ls` lists this folder's briefs."
        )),
    }
}

/// `/jot drop` with a live pointer to `id`: drop the brief, or, when it is
/// already gone or unreadable, say so and remove only this process's
/// pointer. A prune has removed any expired or corrupt brief record.
fn drop_waiting(records: &Records, id: &BriefId, pid: u32, now: u64) -> Plan {
    if records.live_brief(id, now).is_some() {
        return Plan {
            output: Some(Output::block(format!(
                "jot: dropped brief {id}; the next /clear is a normal clear."
            ))),
            effects: records.drop_brief(id, now),
        };
    }
    let why = match records.brief(id) {
        Some(Err(_)) => "is unreadable, so it was removed",
        Some(Ok(_)) => "has expired, so it was removed",
        None => "is already gone",
    };
    Plan {
        output: Some(Output::block(format!(
            "jot: brief {id} {why}; the next /clear is a normal clear."
        ))),
        effects: vec![Effect::Remove(Key::Waiting(pid))],
    }
}

/// A turn stopped. The pending turn goes either way, so an interrupted `/jot`
/// turn can never claim a later turn's message; it is saved only when it is
/// the turn that stopped (same prompt id) and has not expired. A `Stop`
/// without a prompt id matches nothing. A pending turn that cannot be read
/// stays, and the user is told why, until a `/jot` command prunes it.
fn finish(
    records: &Records,
    prompt_id: Option<&str>,
    session_id: &str,
    message: Option<&str>,
    transcript: Option<&Path>,
    inputs: Inputs<'_>,
) -> Plan {
    let Inputs {
        pid,
        process_started,
        now,
        nanos,
        ..
    } = inputs;
    let turn = match records.pending(pid) {
        None => return Plan::default(),
        Some(Err(why)) => {
            return Plan {
                effects: Vec::new(),
                output: Some(Output::message(format!("jot: {why}"))),
            };
        }
        Some(Ok(turn)) => turn,
    };
    let finish_turn = Effect::Remove(Key::Pending(pid));
    let same_turn = prompt_id == Some(turn.prompt_id.as_str());
    if !same_turn || is_expired(turn.created, now) {
        return Plan {
            effects: vec![finish_turn],
            output: None,
        };
    }
    let text = message.unwrap_or_default().trim();
    if text.is_empty() {
        return Plan {
            effects: vec![finish_turn],
            output: Some(Output::message(
                "jot: the /jot turn ended without a brief, so nothing was saved.",
            )),
        };
    }
    let Some(id) = records.free_id(now, nanos, pid) else {
        return Plan {
            effects: vec![finish_turn],
            output: Some(Output::message(
                "jot: could not find a free brief id, so nothing was saved.",
            )),
        };
    };
    let brief = Brief {
        id: id.clone(),
        worktree: turn.worktree.clone(),
        pid,
        session_id: session_id.to_owned(),
        level: turn.level,
        created: now,
        text: text.to_owned(),
    };
    let mut effects = vec![finish_turn, Effect::SaveBrief(brief)];
    let mut message = if let Some(process_started) = process_started {
        effects.push(Effect::SetWaiting {
            pid,
            waiting: Waiting {
                id: id.clone(),
                process_started,
                created: now,
            },
        });
        format!(
            "jot: saved brief {id}. /clear to continue from it in a fresh session, or /jot drop \
             to discard it."
        )
    } else {
        // A pointer this pid had goes: it points at an older brief, or an
        // earlier process's, which a later `/clear` must not load.
        effects.push(Effect::Remove(Key::Waiting(pid)));
        format!(
            "jot: saved brief {id}, but /clear will not load it: {UNKNOWN_START}. \
             `jot show {id}` prints it."
        )
    };
    // Last: the slowest, and the one the user can do without.
    if let Some(transcript) = transcript {
        effects.push(Effect::SaveRecall {
            id,
            transcript: transcript.to_owned(),
        });
    } else {
        message.push('\n');
        message.push_str(&recall::not_saved(&NO_TRANSCRIPT));
    }
    Plan {
        effects,
        output: Some(Output::message(message)),
    }
}

/// `/clear`: the waiting pointer goes, so one `/clear` loads the brief once;
/// the brief itself stays for `jot ls`. The fresh session is told where the
/// brief's recall is, when there is one, ahead of the brief: Claude Code
/// shows only the start of a context that is too long. A pointer an earlier
/// process with the same pid left goes too, unloaded; when this process's
/// start time is unknown, so does any pointer, and the user is told.
fn load_after_clear(records: &Records, inputs: Inputs<'_>) -> Plan {
    let Inputs { pid, now, .. } = inputs;
    if records.live_waiting(pid, now).is_none() {
        return Plan::default();
    }
    let clear_pointer = vec![Effect::Remove(Key::Waiting(pid))];
    let waiting = match own_waiting(records, inputs) {
        Ok(Some(waiting)) => waiting,
        Ok(None) => {
            return Plan {
                effects: clear_pointer,
                output: None,
            };
        }
        Err(StartTimeUnknown) => {
            return Plan {
                effects: clear_pointer,
                // No id: the pointer may be another session's.
                output: Some(Output::message(format!(
                    "jot: no waiting brief was loaded: {UNKNOWN_START}. `jot ls` lists this \
                     folder's briefs."
                ))),
            };
        }
    };
    let output = records.live_brief(&waiting.id, now).map(|brief| {
        let recall = records
            .recall(&brief.id)
            .map(|recall| format!("{}\n\n", recall::pointer(&recall.path)))
            .unwrap_or_default();
        let context = format!(
            "This session continues work from the session the user just cleared, which ran \
             in {folder}. Its handoff brief follows (jot brief {id}, {level}, written {age} \
             ago). Take it as your starting point: check the state it describes before you \
             rely on it, then carry on from its next steps.\n\n{recall}{text}",
            folder = brief.worktree.display(),
            id = brief.id,
            level = brief.level,
            age = brief.age(now),
            text = brief.text,
        );
        Output {
            system_message: Some(format!("jot: loaded brief {} into this session.", brief.id)),
            ..Output::context(SESSION_START, context)
        }
    });
    Plan {
        effects: clear_pointer,
        output,
    }
}

#[cfg(test)]
mod tests {
    use jot_claude_hooks::{Decision, SessionStart, Stop};

    use super::*;
    use crate::brief::EXPIRY;
    use crate::record::{Recall, Stored};

    const CWD: &str = "/home/user/project";
    const PROMPT_ID: &str = "5040fff0-ae2c-4e21-a7dc-d1140ff1bfc9";
    const SESSION: &str = "bb9ea4b7-b092-4c84-8211-f5f4c83e378e";
    const COMMAND: &str = "jot:jot";
    /// The transcript of `SESSION`.
    const TRANSCRIPT: &str = "/home/user/.claude/projects/project/session.jsonl";
    const BRIEF_TEXT: &str = "BRIEF mid keep the exact error";
    const PID: u32 = 4242;
    const OTHER_PID: u32 = 4343;
    /// When process `PID` started.
    const STARTED: StartTime = StartTime::new(1_700_000_000_000_000);
    /// When an earlier process that had pid `PID` started.
    const EARLIER_STARTED: StartTime = StartTime::new(1_600_000_000_000_000);
    const NOW: u64 = 1_800_000_000;
    const NANOS: u32 = 0;
    const OLDER_BRIEF_ID: &str = "old123";
    /// Why a record could not be read.
    const CORRUPT: &str = "parsing /store/pending/4242.json: EOF while parsing";

    /// `/jot <args>` in `CWD`, as Claude Code sends it.
    fn expansion(args: &str) -> Expansion {
        Expansion {
            session_id: SESSION.to_owned(),
            cwd: PathBuf::from(CWD),
            prompt_id: Some(PROMPT_ID.to_owned()),
            command_name: COMMAND.to_owned(),
            command_args: args.to_owned(),
        }
    }

    /// The `Stop` of the turn `expansion` began.
    fn stop() -> Stop {
        Stop {
            session_id: SESSION.to_owned(),
            prompt_id: Some(PROMPT_ID.to_owned()),
            last_assistant_message: Some(BRIEF_TEXT.to_owned()),
            transcript_path: Some(PathBuf::from(TRANSCRIPT)),
        }
    }

    fn clear() -> Event {
        Event::SessionStart(SessionStart {
            session_id: Some(SESSION.to_owned()),
            source: SessionSource::Clear,
        })
    }

    fn id(id: &str) -> BriefId {
        id.parse().unwrap()
    }

    /// The id a brief saved by `inputs()` in an empty store gets.
    fn new_id() -> BriefId {
        BriefId::candidates(NOW, NANOS, PID).next().unwrap()
    }

    /// Writes the recall of the brief `inputs()` saves.
    fn save_recall() -> Effect {
        Effect::SaveRecall {
            id: new_id(),
            transcript: PathBuf::from(TRANSCRIPT),
        }
    }

    fn context(output: &Output) -> &str {
        &output
            .hook_specific_output
            .as_ref()
            .unwrap()
            .additional_context
    }

    /// The turn `/jot mid keep the exact error` begins at `NOW`.
    fn turn() -> Turn {
        Turn {
            prompt_id: PROMPT_ID.to_owned(),
            session_id: SESSION.to_owned(),
            worktree: PathBuf::from(CWD),
            level: Level::Mid,
            created: NOW,
        }
    }

    /// The version of both the binary and the plugin in `inputs()`.
    const VERSION: &str = "0.1.0";

    /// A run in process `PID`, started at `STARTED`, at `NOW`, in `SESSION`,
    /// with the binary and the plugin at the same version.
    fn inputs() -> Inputs<'static> {
        Inputs {
            pid: PID,
            process_started: Some(STARTED),
            now: NOW,
            nanos: NANOS,
            binary_version: VERSION,
            plugin_version: Some(VERSION),
        }
    }

    fn brief(id_text: &str, created: u64) -> Brief {
        Brief {
            id: id(id_text),
            worktree: PathBuf::from(CWD),
            pid: PID,
            session_id: SESSION.to_owned(),
            level: Level::Mid,
            created,
            text: BRIEF_TEXT.to_owned(),
        }
    }

    /// A pointer process `PID` set to `id_text` at `NOW`.
    fn waiting(id_text: &str) -> Waiting {
        Waiting {
            id: id(id_text),
            process_started: STARTED,
            created: NOW,
        }
    }

    /// `inputs()` in a process whose start time could not be read.
    fn start_unknown() -> Inputs<'static> {
        Inputs {
            process_started: None,
            ..inputs()
        }
    }

    /// A pointer to `id_text` an earlier process with pid `PID` left.
    fn earlier_process_waiting(id_text: &str) -> Waiting {
        Waiting {
            process_started: EARLIER_STARTED,
            ..waiting(id_text)
        }
    }

    fn stored_brief(brief: Brief) -> Stored<Brief> {
        Stored {
            id: brief.id.clone(),
            record: Ok(brief),
        }
    }

    fn pending(turn: Turn) -> Records {
        Records {
            pending: vec![Stored {
                id: PID,
                record: Ok(turn),
            }],
            ..Records::default()
        }
    }

    /// Removes `pid`'s pointer if it still points at `OLDER_BRIEF_ID`.
    fn remove_if_points_at(pid: u32) -> Effect {
        Effect::RemoveWaitingIfPointsAt {
            pid,
            brief: id(OLDER_BRIEF_ID),
        }
    }

    /// `PID` waits on `waiting`, and the store holds `briefs`.
    fn waiting_on(waiting: Waiting, briefs: Vec<Brief>) -> Records {
        Records {
            waiting: vec![Stored {
                id: PID,
                record: Ok(waiting),
            }],
            briefs: briefs.into_iter().map(stored_brief).collect(),
            ..Records::default()
        }
    }

    #[test]
    fn jot_with_level_and_note_begins_a_turn_and_passes_limit_and_note() {
        let jot = Intent::from_event(Event::UserPromptExpansion(expansion(
            "mid keep the exact error",
        )));
        let plan = jot.plan(&Records::default(), inputs());

        assert_eq!(
            plan.effects,
            [Effect::BeginTurn {
                pid: PID,
                turn: turn()
            }]
        );
        assert_eq!(
            plan.output.unwrap(),
            Output::context(
                USER_PROMPT_EXPANSION,
                brief_instructions(Level::Mid, Some("keep the exact error"))
            )
        );
    }

    #[test]
    fn jot_without_a_note_asks_for_a_brief_at_the_level() {
        let light = Intent::from_event(Event::UserPromptExpansion(expansion("light")));
        let output = light.plan(&Records::default(), inputs()).output.unwrap();
        assert_eq!(context(&output), brief_instructions(Level::Light, None));
    }

    #[test]
    fn jot_without_a_prompt_id_warns_and_begins_no_turn() {
        let expansion = Expansion {
            prompt_id: None,
            ..expansion("")
        };
        let plan = Intent::from_event(Event::UserPromptExpansion(expansion))
            .plan(&Records::default(), inputs());
        assert_eq!(plan.effects, []);
        let output = plan.output.unwrap();
        assert_eq!(output.system_message.as_deref(), Some(NO_PROMPT_ID));
        assert!(output.hook_specific_output.is_some());
    }

    #[test]
    fn stop_of_the_jot_turn_saves_its_message_and_sets_it_waiting() {
        let stop = Intent::from_event(Event::Stop(stop()));
        let plan = stop.plan(&pending(turn()), inputs());
        let saved = Brief {
            id: new_id(),
            ..brief(OLDER_BRIEF_ID, NOW)
        };
        assert_eq!(
            plan.effects,
            [
                Effect::Remove(Key::Pending(PID)),
                Effect::SaveBrief(saved),
                Effect::SetWaiting {
                    pid: PID,
                    waiting: Waiting {
                        id: new_id(),
                        process_started: STARTED,
                        created: NOW
                    }
                },
                save_recall(),
            ]
        );
        let message = plan.output.unwrap().system_message.unwrap();
        assert!(
            message.starts_with(&format!("jot: saved brief {}.", new_id())),
            "{message}"
        );
    }

    #[test]
    fn stop_without_a_transcript_saves_the_brief_and_says_there_is_no_recall() {
        let no_transcript = Stop {
            transcript_path: None,
            ..stop()
        };
        let plan = Intent::from_event(Event::Stop(no_transcript)).plan(&pending(turn()), inputs());
        assert!(
            matches!(
                plan.effects.as_slice(),
                [
                    Effect::Remove(_),
                    Effect::SaveBrief(_),
                    Effect::SetWaiting { .. }
                ]
            ),
            "{:?}",
            plan.effects
        );
        let message = plan.output.unwrap().system_message.unwrap();
        assert!(message.contains("saved brief"), "{message}");
        assert!(message.ends_with(NO_TRANSCRIPT), "{message}");
    }

    #[test]
    fn a_notice_follows_the_outputs_message() {
        let notice = || Some("notice".to_owned());
        let plan = |output| Plan {
            effects: Vec::new(),
            output,
        };
        assert_eq!(
            plan(Some(Output::message("saved"))).output_with(notice()),
            Some(Output::message("saved\nnotice"))
        );
        assert_eq!(
            plan(None).output_with(notice()),
            Some(Output::message("notice"))
        );
        assert_eq!(plan(None).output_with(None), None);
    }

    #[test]
    fn a_new_brief_skips_ids_the_store_has_even_corrupt_ones() {
        let mut records = pending(turn());
        let mut candidates = BriefId::candidates(NOW, NANOS, PID);
        let taken = candidates.next().unwrap();
        let corrupt = candidates.next().unwrap();
        let free = candidates.next().unwrap();
        records.briefs = vec![
            stored_brief(Brief {
                id: taken.clone(),
                ..brief(OLDER_BRIEF_ID, NOW)
            }),
            Stored {
                id: corrupt,
                record: Err(CORRUPT.to_owned()),
            },
        ];
        let plan = Intent::from_event(Event::Stop(stop())).plan(&records, inputs());
        let saved = plan.effects.iter().find_map(|effect| match effect {
            Effect::SaveBrief(brief) => Some(brief.id.clone()),
            _ => None,
        });
        assert_eq!(saved, Some(free));
    }

    #[test]
    fn with_every_id_taken_nothing_is_saved_and_the_user_is_told() {
        let mut records = pending(turn());
        records.briefs = BriefId::candidates(NOW, NANOS, PID)
            .map(|id| Stored {
                id,
                record: Err(CORRUPT.to_owned()),
            })
            .collect();
        let plan = Intent::from_event(Event::Stop(stop())).plan(&records, inputs());
        assert_eq!(plan.effects, [Effect::Remove(Key::Pending(PID))]);
        let message = plan.output.unwrap().system_message.unwrap();
        assert!(
            message.contains("could not find a free brief id"),
            "{message}"
        );
    }

    #[test]
    fn stop_without_a_jot_turn_does_nothing() {
        let other_process = Records {
            pending: vec![Stored {
                id: OTHER_PID,
                record: Ok(turn()),
            }],
            ..Records::default()
        };
        for records in [Records::default(), other_process] {
            assert_eq!(
                Intent::from_event(Event::Stop(stop())).plan(&records, inputs()),
                Plan::default()
            );
        }
    }

    #[test]
    fn stop_with_a_corrupt_pending_turn_says_why_and_keeps_it() {
        let records = Records {
            pending: vec![Stored {
                id: PID,
                record: Err(CORRUPT.to_owned()),
            }],
            ..Records::default()
        };
        assert_eq!(
            Intent::from_event(Event::Stop(stop())).plan(&records, inputs()),
            Plan {
                effects: Vec::new(),
                output: Some(Output::message(format!("jot: {CORRUPT}"))),
            }
        );
    }

    #[test]
    fn stop_of_another_turn_forgets_the_jot_turn_and_saves_nothing() {
        let finished_only = Plan {
            effects: vec![Effect::Remove(Key::Pending(PID))],
            output: None,
        };
        let later = Stop {
            prompt_id: Some("another-prompt".to_owned()),
            ..stop()
        };
        assert_eq!(
            Intent::from_event(Event::Stop(later)).plan(&pending(turn()), inputs()),
            finished_only
        );
        let no_prompt_id = Stop {
            prompt_id: None,
            ..stop()
        };
        assert_eq!(
            Intent::from_event(Event::Stop(no_prompt_id)).plan(&pending(turn()), inputs()),
            finished_only,
            "a Stop without a prompt id matches no turn"
        );
    }

    #[test]
    fn expired_jot_turn_saves_nothing() {
        let expired = Turn {
            created: NOW - EXPIRY.as_secs(),
            ..turn()
        };
        let plan = Intent::from_event(Event::Stop(stop())).plan(&pending(expired), inputs());
        assert_eq!(plan.effects, [Effect::Remove(Key::Pending(PID))]);
        assert_eq!(plan.output, None);
    }

    #[test]
    fn empty_final_message_saves_nothing_and_says_so() {
        let empty = Stop {
            last_assistant_message: Some("  ".to_owned()),
            ..stop()
        };
        let plan = Intent::from_event(Event::Stop(empty)).plan(&pending(turn()), inputs());
        assert_eq!(plan.effects, [Effect::Remove(Key::Pending(PID))]);
        let message = plan.output.unwrap().system_message.unwrap();
        assert!(message.contains("nothing was saved"), "{message}");
    }

    #[test]
    fn stop_never_prunes() {
        let mut records = pending(turn());
        records.briefs = vec![stored_brief(brief(OLDER_BRIEF_ID, NOW - EXPIRY.as_secs()))];
        let plan = Intent::from_event(Event::Stop(stop())).plan(&records, inputs());
        assert!(
            !plan
                .effects
                .contains(&Effect::Remove(Key::Brief(id(OLDER_BRIEF_ID)))),
            "not on every turn's Stop: {:?}",
            plan.effects
        );
    }

    #[test]
    fn clear_loads_the_waiting_brief_once() {
        let records = waiting_on(waiting(OLDER_BRIEF_ID), vec![brief(OLDER_BRIEF_ID, NOW)]);
        let plan = Intent::from_event(clear()).plan(&records, inputs());
        assert_eq!(plan.effects, [Effect::Remove(Key::Waiting(PID))]);
        let output = plan.output.unwrap();
        assert_eq!(
            output
                .hook_specific_output
                .as_ref()
                .unwrap()
                .hook_event_name,
            SESSION_START
        );
        let context = context(&output);
        assert!(context.contains(OLDER_BRIEF_ID), "{context}");
        assert!(context.ends_with(BRIEF_TEXT), "{context}");
        assert_eq!(
            output.system_message,
            Some(format!(
                "jot: loaded brief {OLDER_BRIEF_ID} into this session."
            ))
        );
    }

    #[test]
    fn clear_names_the_recall_of_the_brief_ahead_of_its_text() {
        let path = PathBuf::from(format!("/store/recall/{OLDER_BRIEF_ID}.txt"));
        let mut records = waiting_on(waiting(OLDER_BRIEF_ID), vec![brief(OLDER_BRIEF_ID, NOW)]);
        records.recalls = vec![Recall {
            id: id(OLDER_BRIEF_ID),
            path: path.clone(),
        }];
        let plan = Intent::from_event(clear()).plan(&records, inputs());
        assert_eq!(
            plan.effects,
            [Effect::Remove(Key::Waiting(PID))],
            "the recall stays with its brief"
        );
        let output = plan.output.unwrap();
        let with_recall = context(&output);
        assert!(
            with_recall.ends_with(&format!("{}\n\n{BRIEF_TEXT}", recall::pointer(&path))),
            "{with_recall}"
        );

        records.recalls.clear();
        let output = Intent::from_event(clear()).plan(&records, inputs()).output;
        let without = context(output.as_ref().unwrap());
        assert!(!without.contains("conversation behind"), "{without}");
    }

    #[test]
    fn clear_skips_and_removes_a_pointer_an_earlier_process_with_the_pid_left() {
        let records = waiting_on(
            earlier_process_waiting(OLDER_BRIEF_ID),
            vec![brief(OLDER_BRIEF_ID, NOW)],
        );
        assert_eq!(
            Intent::from_event(clear()).plan(&records, inputs()),
            Plan {
                effects: vec![Effect::Remove(Key::Waiting(PID))],
                output: None,
            },
            "a normal clear: the brief is another session's"
        );
    }

    #[test]
    fn clear_with_its_start_time_unknown_loads_nothing_and_says_why() {
        let records = waiting_on(waiting(OLDER_BRIEF_ID), vec![brief(OLDER_BRIEF_ID, NOW)]);
        let plan = Intent::from_event(clear()).plan(&records, start_unknown());
        assert_eq!(plan.effects, [Effect::Remove(Key::Waiting(PID))]);
        let output = plan.output.unwrap();
        assert_eq!(output.hook_specific_output, None, "no brief goes in");
        assert_eq!(
            output.system_message,
            Some(format!(
                "jot: no waiting brief was loaded: {UNKNOWN_START}. `jot ls` lists this folder's \
                 briefs."
            )),
            "no brief id: the pointer may be another session's"
        );
        assert_eq!(
            Intent::from_event(clear()).plan(&Records::default(), start_unknown()),
            Plan::default(),
            "with nothing waiting, nothing to say"
        );
    }

    #[test]
    fn stop_with_its_start_time_unknown_saves_the_brief_and_clears_the_older_pointer() {
        let mut records = pending(turn());
        records.briefs = vec![stored_brief(brief(OLDER_BRIEF_ID, NOW))];
        records.waiting = waiting_on(waiting(OLDER_BRIEF_ID), Vec::new()).waiting;
        let plan = Intent::from_event(Event::Stop(stop())).plan(&records, start_unknown());
        let saved = Brief {
            id: new_id(),
            ..brief(OLDER_BRIEF_ID, NOW)
        };
        assert_eq!(
            plan.effects,
            [
                Effect::Remove(Key::Pending(PID)),
                Effect::SaveBrief(saved),
                Effect::Remove(Key::Waiting(PID)),
                save_recall(),
            ],
            "no pointer to the new brief, and none left to the older one"
        );
        assert_eq!(
            plan.output.unwrap().system_message,
            Some(format!(
                "jot: saved brief {id}, but /clear will not load it: {UNKNOWN_START}. `jot show \
                 {id}` prints it.",
                id = new_id()
            ))
        );
    }

    #[test]
    fn clear_names_the_folder_the_brief_was_written_in() {
        let elsewhere = Brief {
            worktree: PathBuf::from("/home/user/other"),
            ..brief(OLDER_BRIEF_ID, NOW)
        };
        let records = waiting_on(waiting(OLDER_BRIEF_ID), vec![elsewhere]);
        let output = Intent::from_event(clear()).plan(&records, inputs()).output;
        let context = context(output.as_ref().unwrap());
        assert!(
            context.contains("ran in /home/user/other."),
            "the brief's own folder is named: {context}"
        );
    }

    #[test]
    fn clear_with_nothing_waiting_here_is_a_normal_clear() {
        assert_eq!(
            Intent::from_event(clear()).plan(&Records::default(), inputs()),
            Plan::default()
        );
        let other_process = Records {
            waiting: vec![Stored {
                id: OTHER_PID,
                record: Ok(waiting(OLDER_BRIEF_ID)),
            }],
            briefs: vec![stored_brief(brief(OLDER_BRIEF_ID, NOW))],
            ..Records::default()
        };
        assert_eq!(
            Intent::from_event(clear()).plan(&other_process, inputs()),
            Plan::default(),
            "a /clear in another Claude process loads nothing"
        );
    }

    #[test]
    fn clear_with_an_expired_pointer_prunes_it_and_is_a_normal_clear() {
        let expired = Waiting {
            created: NOW - EXPIRY.as_secs(),
            ..waiting(OLDER_BRIEF_ID)
        };
        let records = waiting_on(expired, vec![brief(OLDER_BRIEF_ID, NOW)]);
        assert_eq!(
            Intent::from_event(clear()).plan(&records, inputs()),
            Plan {
                effects: vec![Effect::Remove(Key::Waiting(PID))],
                output: None,
            }
        );
    }

    #[test]
    fn clear_whose_brief_is_corrupt_prunes_it_and_only_clears_the_pointer() {
        let mut records = waiting_on(waiting(OLDER_BRIEF_ID), Vec::new());
        records.briefs = vec![Stored {
            id: id(OLDER_BRIEF_ID),
            record: Err(CORRUPT.to_owned()),
        }];
        assert_eq!(
            Intent::from_event(clear()).plan(&records, inputs()),
            Plan {
                effects: vec![
                    Effect::Remove(Key::Brief(id(OLDER_BRIEF_ID))),
                    Effect::Remove(Key::Waiting(PID)),
                ],
                output: None,
            }
        );
    }

    #[test]
    fn clear_whose_brief_is_gone_only_clears_the_pointer() {
        let records = waiting_on(waiting(OLDER_BRIEF_ID), Vec::new());
        let plan = Intent::from_event(clear()).plan(&records, inputs());
        assert_eq!(plan.effects, [Effect::Remove(Key::Waiting(PID))]);
        assert_eq!(plan.output, None);
    }

    #[test]
    fn session_start_other_than_clear_is_ignored() {
        let startup = Intent::from_event(Event::SessionStart(SessionStart {
            session_id: Some(SESSION.to_owned()),
            source: SessionSource::Startup,
        }));
        assert_eq!(startup, Intent::Ignore);
        let expired = Records {
            briefs: vec![stored_brief(brief(OLDER_BRIEF_ID, NOW - EXPIRY.as_secs()))],
            ..Records::default()
        };
        assert_eq!(
            startup.plan(&expired, inputs()),
            Plan::default(),
            "nothing to do, nothing pruned"
        );
    }

    #[test]
    fn drop_discards_the_waiting_brief() {
        let drop = Intent::from_event(Event::UserPromptExpansion(expansion("drop")));
        let records = waiting_on(waiting(OLDER_BRIEF_ID), vec![brief(OLDER_BRIEF_ID, NOW)]);
        let plan = drop.plan(&records, inputs());
        assert_eq!(
            plan.effects,
            [
                remove_if_points_at(PID),
                Effect::Remove(Key::Recall(id(OLDER_BRIEF_ID))),
                Effect::Remove(Key::Brief(id(OLDER_BRIEF_ID))),
            ]
        );
        assert_eq!(
            plan.output,
            Some(Output::block(format!(
                "jot: dropped brief {OLDER_BRIEF_ID}; the next /clear is a normal clear."
            )))
        );
    }

    #[test]
    fn drop_removes_every_pointer_to_the_brief_and_prunes_expired_ones() {
        let expired_pid = OTHER_PID + 1;
        let mut records = waiting_on(waiting(OLDER_BRIEF_ID), vec![brief(OLDER_BRIEF_ID, NOW)]);
        records.waiting.extend([
            Stored {
                id: OTHER_PID,
                record: Ok(waiting(OLDER_BRIEF_ID)),
            },
            Stored {
                id: expired_pid,
                record: Ok(Waiting {
                    created: NOW - EXPIRY.as_secs(),
                    ..waiting(OLDER_BRIEF_ID)
                }),
            },
        ]);
        let plan = Intent::from_event(Event::UserPromptExpansion(expansion("drop")))
            .plan(&records, inputs());
        assert_eq!(
            plan.effects,
            [
                Effect::Remove(Key::Waiting(expired_pid)),
                remove_if_points_at(PID),
                remove_if_points_at(OTHER_PID),
                Effect::Remove(Key::Recall(id(OLDER_BRIEF_ID))),
                Effect::Remove(Key::Brief(id(OLDER_BRIEF_ID))),
            ],
            "the prune removes the expired pointer once, the drop the live ones"
        );
    }

    #[test]
    fn drop_of_a_brief_gone_or_unreadable_says_which_and_removes_only_its_pointer() {
        let drop = Intent::from_event(Event::UserPromptExpansion(expansion("drop")));
        let brief_goes = Effect::Remove(Key::Brief(id(OLDER_BRIEF_ID)));
        let pointer_goes = Effect::Remove(Key::Waiting(PID));
        let cases = [
            (
                vec![stored_brief(brief(OLDER_BRIEF_ID, NOW - EXPIRY.as_secs()))],
                vec![brief_goes.clone(), pointer_goes.clone()],
                "has expired, so it was removed",
            ),
            (
                vec![Stored {
                    id: id(OLDER_BRIEF_ID),
                    record: Err(CORRUPT.to_owned()),
                }],
                vec![brief_goes, pointer_goes.clone()],
                "is unreadable, so it was removed",
            ),
            (Vec::new(), vec![pointer_goes], "is already gone"),
        ];
        for (briefs, effects, why) in cases {
            let records = Records {
                briefs,
                ..waiting_on(waiting(OLDER_BRIEF_ID), Vec::new())
            };
            let plan = drop.plan(&records, inputs());
            assert_eq!(plan.effects, effects, "{why}");
            assert_eq!(
                plan.output,
                Some(Output::block(format!(
                    "jot: brief {OLDER_BRIEF_ID} {why}; the next /clear is a normal clear."
                ))),
            );
        }
    }

    #[test]
    fn drop_leaves_the_brief_an_earlier_process_with_the_pid_waited_on() {
        let records = waiting_on(
            earlier_process_waiting(OLDER_BRIEF_ID),
            vec![brief(OLDER_BRIEF_ID, NOW)],
        );
        let plan = Intent::from_event(Event::UserPromptExpansion(expansion("drop")))
            .plan(&records, inputs());
        assert_eq!(plan.effects, []);
        assert_eq!(
            plan.output,
            Some(Output::block(
                "jot: no brief is waiting; the next /clear is a normal clear."
            ))
        );
    }

    #[test]
    fn drop_and_load_with_the_start_time_unknown_change_nothing_and_say_why() {
        let records = waiting_on(waiting(OLDER_BRIEF_ID), vec![brief(OLDER_BRIEF_ID, NOW)]);
        let drop = Intent::from_event(Event::UserPromptExpansion(expansion("drop")))
            .plan(&records, start_unknown());
        assert_eq!(drop.effects, []);
        assert_eq!(
            drop.output,
            Some(Output::block(format!(
                "jot: could not drop the waiting brief: {UNKNOWN_START}. `jot drop <id>` drops \
                 a brief by id."
            )))
        );
        let load = Intent::from_event(Event::UserPromptExpansion(expansion(&format!(
            "load {OLDER_BRIEF_ID}"
        ))))
        .plan(&records, start_unknown());
        assert_eq!(load.effects, []);
        assert_eq!(
            load.output,
            Some(could_not_load(OLDER_BRIEF_ID, &UNKNOWN_START))
        );
    }

    #[test]
    fn drop_with_nothing_waiting_says_so() {
        let plan = Intent::from_event(Event::UserPromptExpansion(expansion("drop")))
            .plan(&Records::default(), inputs());
        assert_eq!(plan.effects, []);
        let output = plan.output.unwrap();
        assert_eq!(output.decision, Some(Decision::Block));
        assert!(output.reason.unwrap().contains("no brief is waiting"));
    }

    #[test]
    fn jot_commands_prune_expired_and_corrupt_records_first() {
        let expired_brief = brief(OLDER_BRIEF_ID, NOW - EXPIRY.as_secs());
        let records = Records {
            briefs: vec![stored_brief(expired_brief)],
            pending: vec![Stored {
                id: OTHER_PID,
                record: Err(CORRUPT.to_owned()),
            }],
            ..Records::default()
        };
        let pruned = [
            Effect::Remove(Key::Brief(id(OLDER_BRIEF_ID))),
            Effect::Remove(Key::Pending(OTHER_PID)),
        ];
        for args in ["mid keep the exact error", "drop", "load", "load abc123"] {
            let plan = Intent::from_event(Event::UserPromptExpansion(expansion(args)))
                .plan(&records, inputs());
            assert_eq!(
                plan.effects.get(..pruned.len()),
                Some(&pruned[..]),
                "{args}"
            );
        }
        let plan = Intent::from_event(clear()).plan(&records, inputs());
        assert_eq!(plan.effects, pruned, "/clear prunes too");
    }

    #[test]
    fn load_makes_an_older_brief_the_waiting_one() {
        let load = Intent::from_event(Event::UserPromptExpansion(expansion(&format!(
            "load {OLDER_BRIEF_ID}"
        ))));
        let records = Records {
            briefs: vec![stored_brief(brief(OLDER_BRIEF_ID, NOW - 60))],
            ..Records::default()
        };
        let plan = load.plan(&records, inputs());
        assert_eq!(
            plan.effects,
            [Effect::SetWaiting {
                pid: PID,
                waiting: waiting(OLDER_BRIEF_ID)
            }]
        );
        assert_eq!(
            plan.output,
            Some(Output::block(format!(
                "jot: brief {OLDER_BRIEF_ID} (mid, written 1m ago) is waiting; /clear to \
                 continue from it."
            )))
        );
    }

    #[test]
    fn load_of_an_unknown_expired_or_malformed_brief_or_no_id_blocks_with_a_reason() {
        let expired = Records {
            briefs: vec![stored_brief(brief(OLDER_BRIEF_ID, NOW - EXPIRY.as_secs()))],
            ..Records::default()
        };
        for (args, records, expected) in [
            ("load abc123", Records::default(), "no brief `abc123`"),
            (
                &*format!("load {OLDER_BRIEF_ID}"),
                expired,
                "it may have expired",
            ),
            ("load", Records::default(), "say which brief"),
            (
                "load ../etc",
                Records::default(),
                "jot: could not load brief `../etc`: `../etc` is not a brief id",
            ),
        ] {
            let load = Intent::from_event(Event::UserPromptExpansion(expansion(args)));
            let plan = load.plan(&records, inputs());
            let output = plan.output.unwrap();
            assert!(
                !plan
                    .effects
                    .iter()
                    .any(|effect| matches!(effect, Effect::SetWaiting { .. })),
                "{args}"
            );
            assert_eq!(output.decision, Some(Decision::Block), "{args}");
            let reason = output.reason.unwrap();
            assert!(reason.contains(expected), "{args}: {reason}");
        }
    }

    #[test]
    fn store_failures_block_drop_and_load_and_fail_the_rest() {
        let failed = || anyhow::anyhow!("disk on fire");
        let drop = Intent::Drop {
            session_id: SESSION.to_owned(),
        };
        let drop = drop.failure(failed()).unwrap().unwrap();
        assert_eq!(drop.decision, Some(Decision::Block));
        assert_eq!(
            drop.reason.as_deref(),
            Some("jot: could not drop the brief: disk on fire")
        );
        let load = Intent::Load {
            id: OLDER_BRIEF_ID.to_owned(),
            session_id: SESSION.to_owned(),
        };
        let load = load.failure(failed()).unwrap().unwrap();
        assert_eq!(
            load.reason,
            Some(format!(
                "jot: could not load brief `{OLDER_BRIEF_ID}`: disk on fire"
            ))
        );
        let stop = Intent::from_event(Event::Stop(stop()));
        assert!(stop.failure(failed()).is_err());
    }

    #[test]
    fn other_commands_and_events_are_ignored() {
        let other = Expansion {
            command_name: "review".to_owned(),
            ..expansion("")
        };
        let ignored = Intent::from_event(Event::UserPromptExpansion(other));
        assert_eq!(ignored, Intent::Ignore);
        assert_eq!(ignored.plan(&Records::default(), inputs()), Plan::default());
        assert_eq!(Intent::from_event(Event::Other), Intent::Ignore);
    }

    #[test]
    fn plain_jot_is_a_command_too() {
        let plain = Expansion {
            command_name: "jot".to_owned(),
            ..expansion("drop")
        };
        assert_eq!(
            Intent::from_event(Event::UserPromptExpansion(plain)),
            Intent::Drop {
                session_id: SESSION.to_owned()
            }
        );
    }
}
