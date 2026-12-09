//! What `jot` does on `UserPromptExpansion`, `Stop` and `SessionStart`.
//!
//! The loop:
//!
//! 1. `/jot [level] [note]` expands: the plan begins a turn under its
//!    `prompt_id`, and `additionalContext` gives the model the level, its word
//!    limit and the note to keep.
//! 2. That turn stops: the `Stop` payload carries the same `prompt_id`, so its
//!    `last_assistant_message` is saved as the brief and set waiting for this
//!    Claude process. Every other turn's `Stop` finds no pending turn, or
//!    another one, and saves nothing.
//! 3. `/clear` fires `SessionStart` with `source: clear` in the same process:
//!    the waiting brief goes in as `additionalContext`.
//!
//! `/jot drop` and `/jot load <id>` are answered here: the expansion is
//! blocked and `reason` tells the user the outcome, so no model turn runs.
//!
//! An [`Event`] becomes an [`Intent`]. The intent names the [`Lookup`] it
//! needs; the caller reads that into a [`State`], and [`Intent::plan`] turns
//! it and the run's [`Inputs`] (pid, time, a free brief id) into a [`Plan`]:
//! the [`Effect`]s for the caller to apply and the [`Output`] to print.

use std::path::PathBuf;

use jot_claude_hooks::{
    Event, Expansion, Output, SESSION_START, SessionSource, USER_PROMPT_EXPANSION,
};

use crate::brief::{Brief, BriefId, Turn, Waiting, is_expired};
use crate::level::Level;
use crate::record::{Effect, Key};
use crate::request::{COMMAND_NAMES, Request, brief_instructions};

/// Shown when the expansion carries no `prompt_id` to match its `Stop` by.
const NO_PROMPT_ID: &str = "jot: this Claude Code sends no prompt_id with /jot, so the brief \
     cannot be told apart from other turns and will not be saved.";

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
    Drop,
    /// `/jot load <id>`, the id as typed.
    Load(String),
    /// `/jot load` with no id.
    LoadWithoutId,
    /// A turn stopped: save it if it is the `/jot` turn.
    Finish {
        /// The prompt the turn answered.
        prompt_id: Option<String>,
        /// The session that stopped.
        session_id: String,
        /// The turn's final assistant message.
        message: Option<String>,
    },
    /// `/clear`: load the waiting brief into the fresh session.
    LoadAfterClear,
}

/// What the caller reads from the store, for this Claude process, before the
/// intent plans.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup {
    /// Nothing.
    Nothing,
    /// The pending turn, into [`State::pending`].
    PendingTurn,
    /// The waiting pointer, into [`State::waiting`].
    Waiting,
    /// The waiting pointer and the brief it names, into [`State::waiting`]
    /// and [`State::brief`]. A brief that cannot be read is no error: the
    /// reason goes into [`State::unreadable_brief`].
    WaitingBrief,
    /// The brief with this id, into [`State::brief`].
    Brief(BriefId),
}

/// What the store holds for this Claude process, as far as the [`Lookup`]
/// asked. Records come as stored, expired or not; the plan decides.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct State {
    /// The `/jot` turn in flight.
    pub pending: Option<Turn>,
    /// The pointer to the brief the next `/clear` loads.
    pub waiting: Option<Waiting>,
    /// The brief looked up: by id, or the one `waiting` names.
    pub brief: Option<Brief>,
    /// Why the brief `waiting` names could not be read, if it could not.
    pub unreadable_brief: Option<String>,
}

/// What a hook run brings besides the event and the store's state: the plan
/// decides whether it uses them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inputs {
    /// The Claude Code process the hook runs for.
    pub pid: u32,
    /// The current time, in seconds since the Unix epoch.
    pub now: u64,
    /// An id no brief in the store has, for a brief this run may save.
    pub new_id: BriefId,
}

/// What to do for one event: apply `effects` in order, then print `output`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    /// Changes to the store.
    pub effects: Vec<Effect>,
    /// The hook's JSON output, if any.
    pub output: Option<Output>,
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
            },
            Event::SessionStart(start) if start.source == SessionSource::Clear => {
                Self::LoadAfterClear
            }
            Event::SessionStart(_) | Event::Other => Self::Ignore,
        }
    }

    fn from_expansion(expansion: Expansion) -> Self {
        if !COMMAND_NAMES.contains(&expansion.command_name.as_str()) {
            return Self::Ignore;
        }
        match Request::parse(&expansion.command_args) {
            Request::Write { level, note } => Self::Write {
                level,
                note,
                prompt_id: expansion.prompt_id,
                session_id: expansion.session_id,
                worktree: expansion.cwd,
            },
            Request::Drop => Self::Drop,
            Request::Load(id) => Self::Load(id),
            Request::LoadWithoutId => Self::LoadWithoutId,
        }
    }

    /// Whether the caller sweeps out expired records first (see
    /// [`Snapshot::prune`](crate::Snapshot::prune)): on every `/jot` command
    /// and every `/clear`, never on the `Stop` of every turn.
    #[must_use]
    pub fn prunes(&self) -> bool {
        !matches!(self, Self::Ignore | Self::Finish { .. })
    }

    /// What the plan needs from the store.
    #[must_use]
    pub fn lookup(&self) -> Lookup {
        match self {
            Self::Ignore | Self::Write { .. } | Self::LoadWithoutId => Lookup::Nothing,
            Self::Drop => Lookup::Waiting,
            Self::Load(id) => id.parse().map_or(Lookup::Nothing, Lookup::Brief),
            Self::Finish { .. } => Lookup::PendingTurn,
            Self::LoadAfterClear => Lookup::WaitingBrief,
        }
    }

    /// The plan for this intent, given the [`State`] its [`Lookup`] found
    /// and this run's [`Inputs`].
    #[must_use]
    pub fn plan(&self, state: State, inputs: Inputs) -> Plan {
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
            Self::Drop => match state.waiting.filter(|w| !is_expired(w.created, now)) {
                Some(waiting) => Plan {
                    output: Some(Output::block(format!(
                        "jot: dropped brief {}; the next /clear is a normal clear.",
                        waiting.id
                    ))),
                    effects: vec![
                        Effect::Remove(Key::Waiting(pid)),
                        Effect::Remove(Key::Brief(waiting.id)),
                    ],
                },
                None => blocked("jot: no brief is waiting; the next /clear is a normal clear."),
            },
            Self::Load(id) => load(id, state, pid, now),
            Self::LoadWithoutId => {
                blocked("jot: say which brief, as in `/jot load <id>`; `jot ls` lists them.")
            }
            Self::Finish {
                prompt_id,
                session_id,
                message,
            } => finish(
                state,
                prompt_id.as_deref(),
                session_id,
                message.as_deref(),
                inputs,
            ),
            Self::LoadAfterClear => load_after_clear(state, pid, now),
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
            Self::Drop => Ok(Some(Output::block(format!(
                "jot: could not drop the brief: {err:#}"
            )))),
            Self::Load(id) => Ok(Some(could_not_load(id, &err))),
            _ => Err(err),
        }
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

/// `/jot load <id>`: a valid, unexpired brief becomes the waiting one.
fn load(typed: &str, state: State, pid: u32, now: u64) -> Plan {
    if let Err(err) = typed.parse::<BriefId>() {
        return Plan {
            effects: Vec::new(),
            output: Some(could_not_load(typed, &err)),
        };
    }
    match state.brief.filter(|b| !is_expired(b.created, now)) {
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
                    id: brief.id,
                    created: now,
                },
            }],
        },
        None => blocked(&format!(
            "jot: no brief `{typed}`; it may have expired. `jot ls` lists this folder's briefs."
        )),
    }
}

/// A turn stopped. The pending turn goes either way, so an interrupted `/jot`
/// turn can never claim a later turn's message; it is saved only when it is
/// the turn that stopped (same prompt id) and has not expired. A `Stop`
/// without a prompt id matches nothing.
fn finish(
    state: State,
    prompt_id: Option<&str>,
    session_id: &str,
    message: Option<&str>,
    inputs: Inputs,
) -> Plan {
    let Inputs { pid, now, new_id } = inputs;
    let Some(turn) = state.pending else {
        return Plan::default();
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
    let output = Output::message(format!(
        "jot: saved brief {new_id}. /clear to continue from it in a fresh session, or /jot drop \
         to discard it."
    ));
    let waiting = Waiting {
        id: new_id.clone(),
        created: now,
    };
    let brief = Brief {
        id: new_id,
        worktree: turn.worktree,
        pid,
        session_id: session_id.to_owned(),
        level: turn.level,
        created: now,
        text: text.to_owned(),
    };
    Plan {
        effects: vec![
            finish_turn,
            Effect::SaveBrief(brief),
            Effect::SetWaiting { pid, waiting },
        ],
        output: Some(output),
    }
}

/// `/clear`: the waiting pointer goes, so one `/clear` loads the brief once;
/// the brief itself stays for `jot ls`.
fn load_after_clear(state: State, pid: u32, now: u64) -> Plan {
    if state
        .waiting
        .is_none_or(|waiting| is_expired(waiting.created, now))
    {
        return Plan::default();
    }
    let clear_waiting = Effect::Remove(Key::Waiting(pid));
    if let Some(err) = state.unreadable_brief {
        return Plan {
            effects: vec![clear_waiting],
            output: Some(Output::message(format!("jot: {err}"))),
        };
    }
    let output = state
        .brief
        .filter(|brief| !is_expired(brief.created, now))
        .map(|brief| {
            let context = format!(
                "This session continues work from the session the user just cleared, which ran \
                 in {folder}. Its handoff brief follows (jot brief {id}, {level}, written {age} \
                 ago). Take it as your starting point: check the state it describes before you \
                 rely on it, then carry on from its next steps.\n\n{text}",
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
        effects: vec![clear_waiting],
        output,
    }
}

#[cfg(test)]
mod tests {
    use jot_claude_hooks::{Decision, SessionStart, Stop};

    use super::*;
    use crate::brief::EXPIRY;

    const CWD: &str = "/home/user/project";
    const PROMPT_ID: &str = "5040fff0-ae2c-4e21-a7dc-d1140ff1bfc9";
    const SESSION: &str = "bb9ea4b7-b092-4c84-8211-f5f4c83e378e";
    const COMMAND: &str = "jot:jot";
    const BRIEF_TEXT: &str = "BRIEF mid keep the exact error";
    const PID: u32 = 4242;
    const NOW: u64 = 1_800_000_000;
    const BRIEF_ID: &str = "abc123";
    const OLDER_BRIEF_ID: &str = "old123";
    /// Why a brief file could not be read.
    const UNREADABLE: &str = "parsing /store/briefs/abc123.json: EOF while parsing";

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
        }
    }

    fn clear() -> Event {
        Event::SessionStart(SessionStart {
            source: SessionSource::Clear,
        })
    }

    fn id(id: &str) -> BriefId {
        id.parse().unwrap()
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

    fn pending(turn: Turn) -> State {
        State {
            pending: Some(turn),
            ..State::default()
        }
    }

    /// A run in process `PID` at `NOW`, with `BRIEF_ID` free for a new brief.
    fn inputs() -> Inputs {
        Inputs {
            pid: PID,
            now: NOW,
            new_id: id(BRIEF_ID),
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

    fn waiting(id_text: &str) -> Waiting {
        Waiting {
            id: id(id_text),
            created: NOW,
        }
    }

    #[test]
    fn jot_with_level_and_note_begins_a_turn_and_passes_limit_and_note() {
        let jot = Intent::from_event(Event::UserPromptExpansion(expansion(
            "mid keep the exact error",
        )));
        assert_eq!(jot.lookup(), Lookup::Nothing);
        let plan = jot.plan(State::default(), inputs());

        assert_eq!(
            plan.effects,
            [Effect::BeginTurn {
                pid: PID,
                turn: turn()
            }]
        );
        let output = plan.output.unwrap();
        assert_eq!(
            output,
            Output::context(
                USER_PROMPT_EXPANSION,
                brief_instructions(Level::Mid, Some("keep the exact error"))
            )
        );
    }

    #[test]
    fn jot_without_a_note_asks_for_a_brief_at_the_level() {
        let light = Intent::from_event(Event::UserPromptExpansion(expansion("light")));
        let output = light.plan(State::default(), inputs()).output.unwrap();
        assert_eq!(context(&output), brief_instructions(Level::Light, None));
    }

    #[test]
    fn jot_without_a_prompt_id_warns_and_begins_no_turn() {
        let expansion = Expansion {
            prompt_id: None,
            ..expansion("")
        };
        let plan = Intent::from_event(Event::UserPromptExpansion(expansion))
            .plan(State::default(), inputs());
        assert_eq!(plan.effects, []);
        let output = plan.output.unwrap();
        assert_eq!(output.system_message.as_deref(), Some(NO_PROMPT_ID));
        assert!(output.hook_specific_output.is_some());
    }

    #[test]
    fn stop_of_the_jot_turn_saves_its_message_and_sets_it_waiting() {
        let stop = Intent::from_event(Event::Stop(stop()));
        assert_eq!(stop.lookup(), Lookup::PendingTurn);
        let plan = stop.plan(pending(turn()), inputs());
        assert_eq!(
            plan.effects,
            [
                Effect::Remove(Key::Pending(PID)),
                Effect::SaveBrief(brief(BRIEF_ID, NOW)),
                Effect::SetWaiting {
                    pid: PID,
                    waiting: waiting(BRIEF_ID)
                },
            ]
        );
        let message = plan.output.unwrap().system_message.unwrap();
        assert!(
            message.starts_with(&format!("jot: saved brief {BRIEF_ID}.")),
            "{message}"
        );
    }

    #[test]
    fn stop_without_a_jot_turn_does_nothing() {
        assert_eq!(
            Intent::from_event(Event::Stop(stop())).plan(State::default(), inputs()),
            Plan::default()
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
            Intent::from_event(Event::Stop(later)).plan(pending(turn()), inputs()),
            finished_only
        );
        let no_prompt_id = Stop {
            prompt_id: None,
            ..stop()
        };
        assert_eq!(
            Intent::from_event(Event::Stop(no_prompt_id)).plan(pending(turn()), inputs()),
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
        let plan = Intent::from_event(Event::Stop(stop())).plan(pending(expired), inputs());
        assert_eq!(plan.effects, [Effect::Remove(Key::Pending(PID))]);
        assert_eq!(plan.output, None);
    }

    #[test]
    fn empty_final_message_saves_nothing_and_says_so() {
        let empty = Stop {
            last_assistant_message: Some("  ".to_owned()),
            ..stop()
        };
        let plan = Intent::from_event(Event::Stop(empty)).plan(pending(turn()), inputs());
        assert_eq!(plan.effects, [Effect::Remove(Key::Pending(PID))]);
        let message = plan.output.unwrap().system_message.unwrap();
        assert!(message.contains("nothing was saved"), "{message}");
    }

    #[test]
    fn clear_loads_the_waiting_brief_once() {
        let clear = Intent::from_event(clear());
        assert_eq!(clear.lookup(), Lookup::WaitingBrief);
        let state = State {
            waiting: Some(waiting(BRIEF_ID)),
            brief: Some(brief(BRIEF_ID, NOW)),
            ..State::default()
        };
        let plan = clear.plan(state, inputs());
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
        assert!(context.contains(BRIEF_ID), "{context}");
        assert!(context.ends_with(BRIEF_TEXT), "{context}");
        assert_eq!(
            output.system_message,
            Some(format!("jot: loaded brief {BRIEF_ID} into this session."))
        );
    }

    #[test]
    fn clear_names_the_folder_the_brief_was_written_in() {
        let elsewhere = Brief {
            worktree: PathBuf::from("/home/user/other"),
            ..brief(BRIEF_ID, NOW)
        };
        let state = State {
            waiting: Some(waiting(BRIEF_ID)),
            brief: Some(elsewhere),
            ..State::default()
        };
        let output = Intent::from_event(clear()).plan(state, inputs()).output;
        let context = context(output.as_ref().unwrap());
        assert!(
            context.contains("ran in /home/user/other."),
            "the brief's own folder is named: {context}"
        );
    }

    #[test]
    fn clear_with_nothing_waiting_is_a_normal_clear() {
        assert_eq!(
            Intent::from_event(clear()).plan(State::default(), inputs()),
            Plan::default()
        );
        let expired = State {
            waiting: Some(Waiting {
                created: NOW - EXPIRY.as_secs(),
                ..waiting(BRIEF_ID)
            }),
            brief: Some(brief(BRIEF_ID, NOW)),
            ..State::default()
        };
        assert_eq!(
            Intent::from_event(clear()).plan(expired, inputs()),
            Plan::default()
        );
    }

    #[test]
    fn clear_whose_brief_is_unreadable_clears_the_pointer_and_says_why() {
        let state = State {
            waiting: Some(waiting(BRIEF_ID)),
            unreadable_brief: Some(UNREADABLE.to_owned()),
            ..State::default()
        };
        let plan = Intent::from_event(clear()).plan(state, inputs());
        assert_eq!(plan.effects, [Effect::Remove(Key::Waiting(PID))]);
        assert_eq!(
            plan.output,
            Some(Output::message(format!("jot: {UNREADABLE}")))
        );
    }

    #[test]
    fn clear_whose_brief_is_gone_only_clears_the_pointer() {
        let state = State {
            waiting: Some(waiting(BRIEF_ID)),
            ..State::default()
        };
        let plan = Intent::from_event(clear()).plan(state, inputs());
        assert_eq!(plan.effects, [Effect::Remove(Key::Waiting(PID))]);
        assert_eq!(plan.output, None);
    }

    #[test]
    fn session_start_other_than_clear_is_ignored() {
        let startup = Intent::from_event(Event::SessionStart(SessionStart {
            source: SessionSource::Startup,
        }));
        assert_eq!(startup, Intent::Ignore);
        assert!(!startup.prunes());
        assert_eq!(startup.lookup(), Lookup::Nothing);
    }

    #[test]
    fn drop_discards_the_waiting_brief() {
        let drop = Intent::from_event(Event::UserPromptExpansion(expansion("drop")));
        assert_eq!(drop.lookup(), Lookup::Waiting);
        let state = State {
            waiting: Some(waiting(BRIEF_ID)),
            ..State::default()
        };
        let plan = drop.plan(state, inputs());
        assert_eq!(
            plan.effects,
            [
                Effect::Remove(Key::Waiting(PID)),
                Effect::Remove(Key::Brief(id(BRIEF_ID))),
            ]
        );
        assert_eq!(
            plan.output,
            Some(Output::block(format!(
                "jot: dropped brief {BRIEF_ID}; the next /clear is a normal clear."
            )))
        );
    }

    #[test]
    fn drop_with_nothing_waiting_says_so() {
        let plan = Intent::from_event(Event::UserPromptExpansion(expansion("drop")))
            .plan(State::default(), inputs());
        assert_eq!(plan.effects, []);
        let output = plan.output.unwrap();
        assert_eq!(output.decision, Some(Decision::Block));
        assert!(output.reason.unwrap().contains("no brief is waiting"));
    }

    #[test]
    fn load_makes_an_older_brief_the_waiting_one() {
        let load = Intent::from_event(Event::UserPromptExpansion(expansion(&format!(
            "load {OLDER_BRIEF_ID}"
        ))));
        assert_eq!(load.lookup(), Lookup::Brief(id(OLDER_BRIEF_ID)));
        let state = State {
            brief: Some(brief(OLDER_BRIEF_ID, NOW - 60)),
            ..State::default()
        };
        let plan = load.plan(state, inputs());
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
        let expired = State {
            brief: Some(brief(OLDER_BRIEF_ID, NOW - EXPIRY.as_secs())),
            ..State::default()
        };
        for (args, state, expected) in [
            ("load abc123", State::default(), "no brief `abc123`"),
            (
                &*format!("load {OLDER_BRIEF_ID}"),
                expired,
                "it may have expired",
            ),
            ("load", State::default(), "say which brief"),
            (
                "load ../etc",
                State::default(),
                "jot: could not load brief `../etc`: `../etc` is not a brief id",
            ),
        ] {
            let load = Intent::from_event(Event::UserPromptExpansion(expansion(args)));
            let plan = load.plan(state, inputs());
            assert_eq!(plan.effects, [], "{args}");
            let output = plan.output.unwrap();
            assert_eq!(output.decision, Some(Decision::Block), "{args}");
            let reason = output.reason.unwrap();
            assert!(reason.contains(expected), "{args}: {reason}");
        }
    }

    #[test]
    fn malformed_load_id_reads_nothing() {
        let load = Intent::from_event(Event::UserPromptExpansion(expansion("load ../etc")));
        assert_eq!(load.lookup(), Lookup::Nothing);
    }

    #[test]
    fn store_failures_block_drop_and_load_and_fail_the_rest() {
        let failed = || anyhow::anyhow!("disk on fire");
        let drop = Intent::Drop.failure(failed()).unwrap().unwrap();
        assert_eq!(drop.decision, Some(Decision::Block));
        assert_eq!(
            drop.reason.as_deref(),
            Some("jot: could not drop the brief: disk on fire")
        );
        let load = Intent::Load(BRIEF_ID.to_owned());
        let load = load.failure(failed()).unwrap().unwrap();
        assert_eq!(
            load.reason,
            Some(format!(
                "jot: could not load brief `{BRIEF_ID}`: disk on fire"
            ))
        );
        let stop = Intent::from_event(Event::Stop(stop()));
        assert!(stop.failure(failed()).is_err());
    }

    #[test]
    fn only_jot_commands_and_clear_prune_first() {
        let expansion = |args| Intent::from_event(Event::UserPromptExpansion(expansion(args)));
        assert!(expansion("mid keep the exact error").prunes());
        assert!(expansion("drop").prunes());
        assert!(Intent::from_event(clear()).prunes());
        assert!(
            !Intent::from_event(Event::Stop(stop())).prunes(),
            "not on every turn's Stop"
        );
    }

    #[test]
    fn other_commands_and_events_are_ignored() {
        let other = Expansion {
            command_name: "review".to_owned(),
            ..expansion("")
        };
        let ignored = Intent::from_event(Event::UserPromptExpansion(other));
        assert_eq!(ignored, Intent::Ignore);
        assert_eq!(ignored.plan(State::default(), inputs()), Plan::default());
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
            Intent::Drop
        );
    }
}
