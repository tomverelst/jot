//! The hook core, sans-io: what `jot` does on `UserPromptExpansion`, `Stop`
//! and `SessionStart`, without touching files, the environment or the clock.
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
//! needs; the edge reads that into a [`State`], and [`Intent::plan`] turns it
//! and the run's [`Inputs`] (pid, time, a free brief id) into a [`Plan`]: the
//! [`Effect`]s for the edge to apply and the [`Output`] to print.

use std::fmt;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::brief::{Brief, Turn, Waiting, is_expired};
use crate::format::age;
use crate::level::Level;

/// `command_name` of the `/jot` skill. Typed as `/jot` or `/jot:jot`, the
/// plugin skill arrives as `jot:jot` (checked against Claude Code 2.1.339).
const COMMAND_NAMES: &[&str] = &["jot:jot", "jot"];

/// The `SessionStart` source of a `/clear`.
const SOURCE_CLEAR: &str = "clear";

/// `hookEventName` of the output to a `UserPromptExpansion`.
const EXPANSION_EVENT: &str = "UserPromptExpansion";

/// `hookEventName` of the output to a `SessionStart`.
const SESSION_START_EVENT: &str = "SessionStart";

/// Shown when the expansion carries no `prompt_id` to match its `Stop` by.
const NO_PROMPT_ID: &str = "jot: this Claude Code sends no prompt_id with /jot, so the brief \
     cannot be told apart from other turns and will not be saved.";

/// A hook payload, by `hook_event_name`. Only the fields `jot` reads.
#[derive(Debug, Deserialize)]
#[serde(tag = "hook_event_name")]
pub enum Event {
    /// A slash command expanded into a prompt.
    UserPromptExpansion(Expansion),
    /// The main agent finished its turn.
    Stop(Stop),
    /// A session started, resumed, or was cleared.
    SessionStart(SessionStart),
    /// Any other event; `jot` ignores it.
    #[serde(other)]
    Other,
}

impl Event {
    /// Parse a hook payload.
    ///
    /// # Errors
    ///
    /// When the payload is not JSON or lacks a field its event needs.
    pub fn parse(payload: &str) -> Result<Self> {
        serde_json::from_str(payload).context("parsing the hook payload")
    }
}

/// `UserPromptExpansion` payload.
#[derive(Debug, Deserialize)]
pub struct Expansion {
    /// The session the command ran in.
    session_id: String,
    /// The folder the session runs in.
    cwd: PathBuf,
    /// The prompt this expansion belongs to; `Stop` carries the same id.
    prompt_id: Option<String>,
    /// The command, e.g. `jot:jot`.
    command_name: String,
    /// Everything after the command name.
    #[serde(default)]
    command_args: String,
}

/// `Stop` payload.
#[derive(Debug, Deserialize)]
pub struct Stop {
    /// The session that stopped.
    session_id: String,
    /// The prompt the turn answered.
    prompt_id: Option<String>,
    /// The text of the turn's final assistant message.
    last_assistant_message: Option<String>,
}

/// `SessionStart` payload.
#[derive(Debug, Deserialize)]
pub struct SessionStart {
    /// `startup`, `resume`, `clear`, `compact` or `fork`.
    source: String,
}

/// What the user asked for with `/jot <args>`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Request {
    /// Write a brief at `level`, keeping `note` verbatim.
    Write {
        /// How much the brief holds.
        level: Level,
        /// What the user named to keep, never trimmed.
        note: Option<String>,
    },
    /// `/jot drop`: discard the waiting brief.
    Drop,
    /// `/jot load <id>`: make that brief the waiting one.
    Load(String),
    /// `/jot load` with no id.
    LoadWithoutId,
}

impl Request {
    /// Parse the text after `/jot`. A leading level name sets the level and
    /// the rest is the note; `drop` alone and `load <id>` are commands;
    /// anything else is a `mid` brief with the whole text as the note, so
    /// `/jot drop the debug noise` keeps a note rather than dropping a brief.
    fn parse(args: &str) -> Self {
        let args = args.trim();
        let (first, rest) = args
            .split_once(char::is_whitespace)
            .map_or((args, ""), |(first, rest)| (first, rest.trim()));
        if first.eq_ignore_ascii_case("drop") && rest.is_empty() {
            return Self::Drop;
        }
        if first.eq_ignore_ascii_case("load") {
            if rest.is_empty() {
                return Self::LoadWithoutId;
            }
            if !rest.contains(char::is_whitespace) {
                return Self::Load(rest.to_ascii_lowercase());
            }
        }
        let (level, note) = match first.parse::<Level>() {
            Ok(level) => (level, rest),
            Err(_) => (Level::default(), args),
        };
        Self::Write {
            level,
            note: (!note.is_empty()).then(|| note.to_owned()),
        }
    }
}

/// What an event asks `jot` to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Intent {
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
        /// The folder the session runs in, as the store keys it; the edge
        /// resolves it.
        worktree: PathBuf,
    },
    /// `/jot drop`.
    Drop,
    /// `/jot load <id>`.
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

/// What the edge reads from the store before the core plans.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Lookup {
    /// Nothing.
    Nothing,
    /// This process's pending turn.
    PendingTurn,
    /// This process's waiting pointer.
    Waiting,
    /// This process's waiting pointer and the brief it names.
    WaitingBrief,
    /// The brief with this id.
    Brief(String),
}

/// What the store holds for this Claude process, as far as the [`Lookup`]
/// asked. Records come as stored, expired or not; the core decides.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct State {
    /// The `/jot` turn in flight.
    pub pending: Option<Turn>,
    /// The pointer to the brief the next `/clear` loads.
    pub waiting: Option<Waiting>,
    /// The brief looked up: by id, or the one `waiting` names.
    pub brief: Option<Brief>,
    /// Why the brief `waiting` names could not be read, if it could not.
    pub unreadable_brief: Option<String>,
}

/// What a hook run brings besides the event and the store's state, like the
/// time: the core decides whether it uses them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Inputs {
    /// The Claude Code process the hook runs for.
    pub pid: u32,
    /// The current time, in seconds since the Unix epoch.
    pub now: u64,
    /// An id no brief in the store has, for a brief this run may save.
    pub new_id: String,
}

/// A change to this Claude process's records in the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Effect {
    /// Record the `/jot` turn in flight.
    BeginTurn(Turn),
    /// Forget the turn in flight.
    FinishTurn,
    /// Write a brief.
    SaveBrief(Brief),
    /// Point the next `/clear` at a brief.
    SetWaiting(Waiting),
    /// Remove the waiting pointer.
    ClearWaiting,
    /// Delete the brief with this id.
    RemoveBrief(String),
}

/// What to do for one event: apply `effects` in order, then print `output`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Plan {
    /// Changes to the store.
    pub effects: Vec<Effect>,
    /// The hook's JSON output, if any.
    pub output: Option<Output>,
}

/// A hook's JSON output, as Claude Code reads it on stdout.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Output {
    /// `block` stops the prompt from reaching the model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<Decision>,
    /// Why the prompt was blocked; shown to the user.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// A message shown to the user.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_message: Option<String>,
    /// Context for the model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hook_specific_output: Option<HookSpecificOutput>,
}

/// A hook's verdict on the prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    /// The prompt does not reach the model.
    Block,
}

/// The part of [`Output`] specific to one event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HookSpecificOutput {
    /// The event this answers, e.g. `SessionStart`.
    pub hook_event_name: String,
    /// Text added to the model's context.
    pub additional_context: String,
}

impl Output {
    /// Block the prompt, telling the user why.
    fn block(reason: impl Into<String>) -> Self {
        Self {
            decision: Some(Decision::Block),
            reason: Some(reason.into()),
            ..Self::default()
        }
    }

    /// Show the user a message.
    pub(crate) fn message(text: impl Into<String>) -> Self {
        Self {
            system_message: Some(text.into()),
            ..Self::default()
        }
    }

    /// Add context for the model on `event`.
    fn context(event: &str, context: String) -> Self {
        Self {
            hook_specific_output: Some(HookSpecificOutput {
                hook_event_name: event.to_owned(),
                additional_context: context,
            }),
            ..Self::default()
        }
    }
}

/// Compact JSON on one line, as Claude Code reads it.
impl fmt::Display for Output {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let json = serde_json::to_string(self).map_err(|_| fmt::Error)?;
        f.write_str(&json)
    }
}

impl Intent {
    /// What the event asks for.
    pub(crate) fn from_event(event: Event) -> Self {
        match event {
            Event::UserPromptExpansion(expansion) => Self::from_expansion(expansion),
            Event::Stop(stop) => Self::Finish {
                prompt_id: stop.prompt_id,
                session_id: stop.session_id,
                message: stop.last_assistant_message,
            },
            Event::SessionStart(start) if start.source == SOURCE_CLEAR => Self::LoadAfterClear,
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

    /// Whether the store sweeps out expired records first: on every `/jot`
    /// command and every `/clear`, never on the `Stop` of every turn.
    pub(crate) fn prunes(&self) -> bool {
        !matches!(self, Self::Ignore | Self::Finish { .. })
    }

    /// What the plan needs from the store.
    pub(crate) fn lookup(&self) -> Lookup {
        match self {
            Self::Ignore | Self::Write { .. } | Self::LoadWithoutId => Lookup::Nothing,
            Self::Drop => Lookup::Waiting,
            Self::Load(id) => Lookup::Brief(id.clone()),
            Self::Finish { .. } => Lookup::PendingTurn,
            Self::LoadAfterClear => Lookup::WaitingBrief,
        }
    }

    /// The plan for this intent, given the [`State`] its [`Lookup`] found
    /// and this run's [`Inputs`].
    pub(crate) fn plan(&self, state: State, inputs: Inputs) -> Plan {
        let now = inputs.now;
        match self {
            Self::Ignore => Plan::default(),
            Self::Write {
                level,
                note,
                prompt_id,
                session_id,
                worktree,
            } => {
                let mut output =
                    Output::context(EXPANSION_EVENT, brief_instructions(*level, note.as_deref()));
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
                    effects: vec![Effect::BeginTurn(Turn {
                        prompt_id: prompt_id.clone(),
                        session_id: session_id.clone(),
                        worktree: worktree.clone(),
                        level: *level,
                        created: now,
                    })],
                    output: Some(output),
                }
            }
            Self::Drop => match state.waiting.filter(|w| !is_expired(w.created, now)) {
                Some(waiting) => Plan {
                    output: Some(Output::block(format!(
                        "jot: dropped brief {}; the next /clear is a normal clear.",
                        waiting.id
                    ))),
                    effects: vec![Effect::ClearWaiting, Effect::RemoveBrief(waiting.id)],
                },
                None => blocked("jot: no brief is waiting; the next /clear is a normal clear."),
            },
            Self::Load(id) => match state.brief.filter(|b| !is_expired(b.created, now)) {
                Some(brief) => Plan {
                    output: Some(Output::block(format!(
                        "jot: brief {} ({}, written {} ago) is waiting; /clear to continue from it.",
                        brief.id,
                        brief.level,
                        age(brief.created, now)
                    ))),
                    effects: vec![Effect::SetWaiting(Waiting {
                        id: brief.id,
                        created: now,
                    })],
                },
                None => blocked(&format!(
                    "jot: no brief `{id}`; it may have expired. `jot ls` lists this folder's briefs."
                )),
            },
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
            Self::LoadAfterClear => load_after_clear(state, now),
        }
    }

    /// What the hook says when reading the store or applying the plan failed.
    /// `/jot drop` and `/jot load` still block with a reason, so the command
    /// never reaches the model; anything else stays an error.
    ///
    /// # Errors
    ///
    /// `err` itself, unless the intent answers it with a reason.
    pub(crate) fn failure(&self, err: anyhow::Error) -> Result<Option<Output>> {
        match self {
            Self::Drop => Ok(Some(Output::block(format!(
                "jot: could not drop the brief: {err:#}"
            )))),
            Self::Load(id) => Ok(Some(Output::block(format!(
                "jot: could not load brief `{id}`: {err:#}"
            )))),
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
    let same_turn = prompt_id == Some(turn.prompt_id.as_str());
    if !same_turn || is_expired(turn.created, now) {
        return Plan {
            effects: vec![Effect::FinishTurn],
            output: None,
        };
    }
    let text = message.unwrap_or_default().trim();
    if text.is_empty() {
        return Plan {
            effects: vec![Effect::FinishTurn],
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
            Effect::FinishTurn,
            Effect::SaveBrief(brief),
            Effect::SetWaiting(waiting),
        ],
        output: Some(output),
    }
}

/// `/clear`: the waiting pointer goes, so one `/clear` loads the brief once;
/// the brief itself stays for `jot ls`.
fn load_after_clear(state: State, now: u64) -> Plan {
    if state
        .waiting
        .is_none_or(|waiting| is_expired(waiting.created, now))
    {
        return Plan::default();
    }
    if let Some(err) = state.unreadable_brief {
        return Plan {
            effects: vec![Effect::ClearWaiting],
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
                age = age(brief.created, now),
                text = brief.text,
            );
            Output {
                system_message: Some(format!("jot: loaded brief {} into this session.", brief.id)),
                ..Output::context(SESSION_START_EVENT, context)
            }
        });
    Plan {
        effects: vec![Effect::ClearWaiting],
        output,
    }
}

/// The `additionalContext` for a `/jot` turn: level, limit and note. The
/// skill holds the format and rules; this says which part of them applies.
fn brief_instructions(level: Level, note: Option<&str>) -> String {
    let mut text = format!(
        "jot: write a `{level}` brief. Keep it under {limit} words, not counting the \
         \"Kept on request\" section.",
        limit = level.word_limit(),
    );
    match note {
        Some(note) => {
            text.push_str(
                " The request below names what the user wants kept. Under \"Kept on \
                 request\", give the thing it names, not the request itself: the actual \
                 error, command, value or wording, complete and exact. Never trim it to meet \
                 the limit. The request:\n\n",
            );
            text.push_str(note);
        }
        None => text.push_str(" The user named nothing to keep; leave out \"Kept on request\"."),
    }
    text.push_str(
        "\n\nYour final message in this turn is saved as the brief, so it must hold only the \
         brief.",
    );
    text
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::brief::EXPIRY;

    const EXPANSION_MID_WITH_NOTE: &str =
        include_str!("../tests/fixtures/user_prompt_expansion_mid_with_note.json");
    const EXPANSION_DROP: &str = include_str!("../tests/fixtures/user_prompt_expansion_drop.json");
    const STOP: &str = include_str!("../tests/fixtures/stop.json");
    const SESSION_START_CLEAR: &str = include_str!("../tests/fixtures/session_start_clear.json");
    const SESSION_START_STARTUP: &str =
        include_str!("../tests/fixtures/session_start_startup.json");

    /// The `cwd` in every fixture.
    const FIXTURE_CWD: &str = "/home/user/project";
    /// The `prompt_id` the expansion and stop fixtures share.
    const FIXTURE_PROMPT_ID: &str = "5040fff0-ae2c-4e21-a7dc-d1140ff1bfc9";
    /// The `session_id` of the stop fixture.
    const FIXTURE_STOP_SESSION: &str = "bb9ea4b7-b092-4c84-8211-f5f4c83e378e";
    /// The `last_assistant_message` of the stop fixture.
    const FIXTURE_BRIEF_TEXT: &str = "BRIEF mid keep the exact error";
    const PID: u32 = 4242;
    const NOW: u64 = 1_800_000_000;
    const BRIEF_ID: &str = "abc123";
    const OLDER_BRIEF_ID: &str = "old123";
    /// Why a brief file could not be read.
    const UNREADABLE: &str = "parsing /store/briefs/abc123.json: EOF while parsing";

    fn intent(payload: &str) -> Intent {
        Intent::from_event(Event::parse(payload).unwrap())
    }

    /// The fixture with one top-level field replaced, or removed for `null`.
    fn with(payload: &str, field: &str, value: Value) -> String {
        let mut payload: Value = serde_json::from_str(payload).unwrap();
        if value.is_null() {
            payload.as_object_mut().unwrap().remove(field);
        } else {
            payload[field] = value;
        }
        payload.to_string()
    }

    fn context(output: &Output) -> &str {
        &output
            .hook_specific_output
            .as_ref()
            .unwrap()
            .additional_context
    }

    /// The turn the mid-with-note fixture begins at `NOW`.
    fn turn() -> Turn {
        Turn {
            prompt_id: FIXTURE_PROMPT_ID.to_owned(),
            session_id: FIXTURE_STOP_SESSION.to_owned(),
            worktree: PathBuf::from(FIXTURE_CWD),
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
            new_id: BRIEF_ID.to_owned(),
        }
    }

    fn brief(id: &str, created: u64) -> Brief {
        Brief {
            id: id.to_owned(),
            worktree: PathBuf::from(FIXTURE_CWD),
            pid: PID,
            session_id: FIXTURE_STOP_SESSION.to_owned(),
            level: Level::Mid,
            created,
            text: FIXTURE_BRIEF_TEXT.to_owned(),
        }
    }

    fn waiting(id: &str) -> Waiting {
        Waiting {
            id: id.to_owned(),
            created: NOW,
        }
    }

    #[test]
    fn jot_with_level_and_note_begins_a_turn_and_passes_limit_and_note() {
        let jot = intent(EXPANSION_MID_WITH_NOTE);
        assert_eq!(jot.lookup(), Lookup::Nothing);
        let plan = jot.plan(State::default(), inputs());

        assert_eq!(plan.effects, [Effect::BeginTurn(turn())]);
        let output = plan.output.unwrap();
        let context = context(&output);
        assert_eq!(
            output
                .hook_specific_output
                .as_ref()
                .unwrap()
                .hook_event_name,
            EXPANSION_EVENT
        );
        assert!(
            context.starts_with("jot: write a `mid` brief."),
            "{context}"
        );
        assert!(context.contains("under 500 words"), "{context}");
        assert!(
            context.contains("\n\nkeep the exact error\n\n"),
            "the note is passed verbatim on its own: {context}"
        );
        assert!(context.contains("Never trim it"), "{context}");
        assert!(context.contains("not the request itself"), "{context}");
        assert!(
            context.ends_with("so it must hold only the brief."),
            "{context}"
        );
        assert_eq!(output.decision, None);
        assert_eq!(output.system_message, None);
    }

    #[test]
    fn jot_without_a_note_asks_for_no_kept_section() {
        let light = with(EXPANSION_MID_WITH_NOTE, "command_args", json!("light"));
        let output = intent(&light).plan(State::default(), inputs()).output;
        let context = context(output.as_ref().unwrap());
        assert!(
            context.starts_with("jot: write a `light` brief."),
            "{context}"
        );
        assert!(context.contains("under 200 words"), "{context}");
        assert!(
            context.contains("leave out \"Kept on request\""),
            "{context}"
        );
    }

    #[test]
    fn jot_without_a_prompt_id_warns_and_begins_no_turn() {
        let expansion = with(EXPANSION_MID_WITH_NOTE, "prompt_id", Value::Null);
        let plan = intent(&expansion).plan(State::default(), inputs());
        assert_eq!(plan.effects, []);
        let output = plan.output.unwrap();
        assert_eq!(output.system_message.as_deref(), Some(NO_PROMPT_ID));
        assert!(output.hook_specific_output.is_some());
    }

    #[test]
    fn stop_of_the_jot_turn_saves_its_message_and_sets_it_waiting() {
        let stop = intent(STOP);
        assert_eq!(stop.lookup(), Lookup::PendingTurn);
        let plan = stop.plan(pending(turn()), inputs());
        assert_eq!(
            plan.effects,
            [
                Effect::FinishTurn,
                Effect::SaveBrief(brief(BRIEF_ID, NOW)),
                Effect::SetWaiting(waiting(BRIEF_ID)),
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
            intent(STOP).plan(State::default(), inputs()),
            Plan::default()
        );
    }

    #[test]
    fn stop_of_another_turn_forgets_the_jot_turn_and_saves_nothing() {
        let finished_only = Plan {
            effects: vec![Effect::FinishTurn],
            output: None,
        };
        let later = with(STOP, "prompt_id", json!("another-prompt"));
        assert_eq!(
            intent(&later).plan(pending(turn()), inputs()),
            finished_only
        );
        let no_prompt_id = with(STOP, "prompt_id", Value::Null);
        assert_eq!(
            intent(&no_prompt_id).plan(pending(turn()), inputs()),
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
        let plan = intent(STOP).plan(pending(expired), inputs());
        assert_eq!(plan.effects, [Effect::FinishTurn]);
        assert_eq!(plan.output, None);
    }

    #[test]
    fn empty_final_message_saves_nothing_and_says_so() {
        let empty = with(STOP, "last_assistant_message", json!("  "));
        let plan = intent(&empty).plan(pending(turn()), inputs());
        assert_eq!(plan.effects, [Effect::FinishTurn]);
        let message = plan.output.unwrap().system_message.unwrap();
        assert!(message.contains("nothing was saved"), "{message}");
    }

    #[test]
    fn clear_loads_the_waiting_brief_once() {
        let clear = intent(SESSION_START_CLEAR);
        assert_eq!(clear.lookup(), Lookup::WaitingBrief);
        let state = State {
            waiting: Some(waiting(BRIEF_ID)),
            brief: Some(brief(BRIEF_ID, NOW)),
            ..State::default()
        };
        let plan = clear.plan(state, inputs());
        assert_eq!(plan.effects, [Effect::ClearWaiting]);
        let output = plan.output.unwrap();
        assert_eq!(
            output
                .hook_specific_output
                .as_ref()
                .unwrap()
                .hook_event_name,
            SESSION_START_EVENT
        );
        let context = context(&output);
        assert!(context.contains(BRIEF_ID), "{context}");
        assert!(context.ends_with(FIXTURE_BRIEF_TEXT), "{context}");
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
        let output = intent(SESSION_START_CLEAR).plan(state, inputs()).output;
        let context = context(output.as_ref().unwrap());
        assert!(
            context.contains("ran in /home/user/other."),
            "the brief's own folder is named: {context}"
        );
    }

    #[test]
    fn clear_with_nothing_waiting_is_a_normal_clear() {
        assert_eq!(
            intent(SESSION_START_CLEAR).plan(State::default(), inputs()),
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
            intent(SESSION_START_CLEAR).plan(expired, inputs()),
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
        let plan = intent(SESSION_START_CLEAR).plan(state, inputs());
        assert_eq!(plan.effects, [Effect::ClearWaiting]);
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
        let plan = intent(SESSION_START_CLEAR).plan(state, inputs());
        assert_eq!(plan.effects, [Effect::ClearWaiting]);
        assert_eq!(plan.output, None);
    }

    #[test]
    fn session_start_other_than_clear_is_ignored() {
        let startup = intent(SESSION_START_STARTUP);
        assert_eq!(startup, Intent::Ignore);
        assert!(!startup.prunes());
        assert_eq!(startup.lookup(), Lookup::Nothing);
    }

    #[test]
    fn drop_discards_the_waiting_brief() {
        let drop = intent(EXPANSION_DROP);
        assert_eq!(drop.lookup(), Lookup::Waiting);
        let state = State {
            waiting: Some(waiting(BRIEF_ID)),
            ..State::default()
        };
        let plan = drop.plan(state, inputs());
        assert_eq!(
            plan.effects,
            [
                Effect::ClearWaiting,
                Effect::RemoveBrief(BRIEF_ID.to_owned())
            ]
        );
        let output = plan.output.unwrap();
        assert_eq!(output.decision, Some(Decision::Block));
        assert_eq!(
            output.reason,
            Some(format!(
                "jot: dropped brief {BRIEF_ID}; the next /clear is a normal clear."
            ))
        );
    }

    #[test]
    fn drop_with_nothing_waiting_says_so() {
        let plan = intent(EXPANSION_DROP).plan(State::default(), inputs());
        assert_eq!(plan.effects, []);
        let output = plan.output.unwrap();
        assert_eq!(output.decision, Some(Decision::Block));
        assert!(output.reason.unwrap().contains("no brief is waiting"));
    }

    #[test]
    fn load_makes_an_older_brief_the_waiting_one() {
        let args = json!(format!("load {OLDER_BRIEF_ID}"));
        let load = intent(&with(EXPANSION_DROP, "command_args", args));
        assert_eq!(load.lookup(), Lookup::Brief(OLDER_BRIEF_ID.to_owned()));
        let state = State {
            brief: Some(brief(OLDER_BRIEF_ID, NOW - 60)),
            ..State::default()
        };
        let plan = load.plan(state, inputs());
        assert_eq!(plan.effects, [Effect::SetWaiting(waiting(OLDER_BRIEF_ID))]);
        let output = plan.output.unwrap();
        assert_eq!(output.decision, Some(Decision::Block));
        assert_eq!(
            output.reason,
            Some(format!(
                "jot: brief {OLDER_BRIEF_ID} (mid, written 1m ago) is waiting; /clear to \
                 continue from it."
            ))
        );
    }

    #[test]
    fn load_of_an_unknown_or_expired_brief_or_no_id_blocks_with_a_reason() {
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
        ] {
            let load = intent(&with(EXPANSION_DROP, "command_args", json!(args)));
            let plan = load.plan(state, inputs());
            assert_eq!(plan.effects, [], "{args}");
            let output = plan.output.unwrap();
            assert_eq!(output.decision, Some(Decision::Block), "{args}");
            let reason = output.reason.unwrap();
            assert!(reason.contains(expected), "{args}: {reason}");
        }
    }

    #[test]
    fn store_failures_block_drop_and_load_and_fail_the_rest() {
        let failed = || anyhow::anyhow!("disk on fire");
        let drop = intent(EXPANSION_DROP).failure(failed()).unwrap().unwrap();
        assert_eq!(drop.decision, Some(Decision::Block));
        assert_eq!(
            drop.reason.as_deref(),
            Some("jot: could not drop the brief: disk on fire")
        );
        let load = intent(&with(EXPANSION_DROP, "command_args", json!("load ../etc")));
        let load = load.failure(failed()).unwrap().unwrap();
        assert_eq!(
            load.reason.as_deref(),
            Some("jot: could not load brief `../etc`: disk on fire")
        );
        assert!(intent(STOP).failure(failed()).is_err());
    }

    #[test]
    fn only_jot_commands_and_clear_prune_first() {
        assert!(intent(EXPANSION_MID_WITH_NOTE).prunes());
        assert!(intent(EXPANSION_DROP).prunes());
        assert!(intent(SESSION_START_CLEAR).prunes());
        assert!(!intent(STOP).prunes(), "not on every turn's Stop");
    }

    #[test]
    fn other_commands_are_ignored() {
        let other = with(EXPANSION_MID_WITH_NOTE, "command_name", json!("review"));
        let ignored = intent(&other);
        assert_eq!(ignored, Intent::Ignore);
        assert_eq!(ignored.plan(State::default(), inputs()), Plan::default());
    }

    #[test]
    fn unknown_events_parse_as_other() {
        let payload = r#"{"hook_event_name":"PreToolUse","tool_name":"Bash"}"#;
        assert!(matches!(Event::parse(payload).unwrap(), Event::Other));
    }

    #[test]
    fn malformed_payload_is_an_error() {
        let err = Event::parse("not json").unwrap_err();
        assert!(
            format!("{err:#}").starts_with("parsing the hook payload"),
            "{err:#}"
        );
    }

    #[test]
    fn output_prints_as_compact_json_without_empty_fields() {
        let output = Output::block("why");
        assert_eq!(output.to_string(), r#"{"decision":"block","reason":"why"}"#);
    }

    #[test]
    fn requests_parse() {
        let write = |level, note: Option<&str>| Request::Write {
            level,
            note: note.map(str::to_owned),
        };
        for (args, expected) in [
            ("", write(Level::Mid, None)),
            ("light", write(Level::Light, None)),
            ("  detailed  ", write(Level::Detailed, None)),
            (
                "mid keep the error",
                write(Level::Mid, Some("keep the error")),
            ),
            (
                "keep the exact error",
                write(Level::Mid, Some("keep the exact error")),
            ),
            ("drop", Request::Drop),
            ("DROP", Request::Drop),
            (
                "drop the debug noise",
                write(Level::Mid, Some("drop the debug noise")),
            ),
            ("load Abc123", Request::Load("abc123".to_owned())),
            ("load", Request::LoadWithoutId),
            (
                "load the config notes",
                write(Level::Mid, Some("load the config notes")),
            ),
        ] {
            assert_eq!(Request::parse(args), expected, "{args:?}");
        }
    }
}
