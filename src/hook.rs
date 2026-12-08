//! Claude Code hook handling: `UserPromptExpansion`, `Stop` and `SessionStart`.
//!
//! The loop:
//!
//! 1. `/jot [level] [note]` expands: [`Store::begin_turn`] records the turn
//!    under its `prompt_id`, and `additionalContext` gives the model the level,
//!    its word limit and the note to keep.
//! 2. That turn stops: the `Stop` payload carries the same `prompt_id`, so its
//!    `last_assistant_message` is saved as the brief and set waiting for this
//!    Claude process. Every other turn's `Stop` finds no pending turn and does
//!    nothing.
//! 3. `/clear` fires `SessionStart` with `source: clear` in the same process:
//!    the waiting brief goes in as `additionalContext`.
//!
//! `/jot drop` and `/jot load <id>` are answered here: the expansion is
//! blocked and `reason` tells the user the outcome, so no model turn runs.
//!
//! The Claude process is identified by `CLAUDE_PID`, which Claude Code sets
//! for its hooks, falling back to the parent process (the hook's shell execs
//! `jot hook`, so that is Claude Code too).

use std::io::Read;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::level::Level;
use crate::store::{Brief, Draft, Store, Turn, worktree_key};

/// `command_name` of the `/jot` skill. Typed as `/jot` or `/jot:jot`, the
/// plugin skill arrives as `jot:jot` (checked against Claude Code 2.1.339).
const COMMAND_NAMES: &[&str] = &["jot:jot", "jot"];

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

/// `UserPromptExpansion` payload.
#[derive(Debug, Deserialize)]
pub struct Expansion {
    /// The session the command ran in.
    pub session_id: String,
    /// The folder the session runs in.
    pub cwd: PathBuf,
    /// The prompt this expansion belongs to; `Stop` carries the same id.
    pub prompt_id: Option<String>,
    /// The command, e.g. `jot:jot`.
    pub command_name: String,
    /// Everything after the command name.
    #[serde(default)]
    pub command_args: String,
}

/// `Stop` payload.
#[derive(Debug, Deserialize)]
pub struct Stop {
    /// The session that stopped.
    pub session_id: String,
    /// The prompt the turn answered.
    pub prompt_id: Option<String>,
    /// The text of the turn's final assistant message.
    pub last_assistant_message: Option<String>,
}

/// `SessionStart` payload.
#[derive(Debug, Deserialize)]
pub struct SessionStart {
    /// `startup`, `resume`, `clear`, `compact` or `fork`.
    pub source: String,
}

/// What the user asked for with `/jot <args>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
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
    pub fn parse(args: &str) -> Self {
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

/// What a hook run needs besides its payload.
#[derive(Debug)]
pub struct Env {
    /// Where briefs live.
    pub store: Store,
    /// The Claude Code process the hook runs for.
    pub pid: u32,
    /// The current time, in seconds since the Unix epoch.
    pub now: u64,
}

impl Env {
    /// The real environment: the default store, the Claude pid, the clock.
    pub fn from_process() -> Result<Self> {
        Ok(Self {
            store: Store::new(Store::default_root()?),
            pid: claude_pid(),
            now: unix_now(),
        })
    }
}

/// Run one hook: read the payload from `input`, act on it, and return the JSON
/// to print, if any.
///
/// A hook must never break the user's session, so this never fails: an error
/// becomes a `systemMessage` the user sees, and the caller exits 0. Exit 2
/// would block the prompt and any other code is only visible in debug output.
pub fn run(input: impl Read, env: impl FnOnce() -> Result<Env>) -> Option<Value> {
    let outcome = read_event(input).and_then(|event| match event {
        Event::Other => Ok(None),
        event => handle(event, &env()?),
    });
    outcome.unwrap_or_else(|err| Some(json!({ "systemMessage": format!("jot: {err:#}") })))
}

/// Parse a hook payload.
pub fn read_event(mut input: impl Read) -> Result<Event> {
    let mut text = String::new();
    input
        .read_to_string(&mut text)
        .context("reading the hook payload")?;
    serde_json::from_str(&text).context("parsing the hook payload")
}

/// Act on one event and return the JSON to print, if any.
pub fn handle(event: Event, env: &Env) -> Result<Option<Value>> {
    match event {
        Event::UserPromptExpansion(expansion) => on_expansion(expansion, env),
        Event::Stop(stop) => on_stop(stop, env),
        Event::SessionStart(start) => on_session_start(&start, env),
        Event::Other => Ok(None),
    }
}

fn on_expansion(expansion: Expansion, env: &Env) -> Result<Option<Value>> {
    if !COMMAND_NAMES.contains(&expansion.command_name.as_str()) {
        return Ok(None);
    }
    env.store.prune(env.now)?;
    match Request::parse(&expansion.command_args) {
        Request::Write { level, note } => {
            let mut output = json!({
                "hookSpecificOutput": {
                    "hookEventName": "UserPromptExpansion",
                    "additionalContext": brief_instructions(level, note.as_deref()),
                }
            });
            // The prompt id is what ties this turn to its `Stop`; without it
            // no message can be safely claimed as the brief.
            match expansion.prompt_id {
                Some(prompt_id) => {
                    let turn = Turn {
                        prompt_id,
                        session_id: expansion.session_id,
                        worktree: worktree_key(&expansion.cwd),
                        level,
                        created: env.now,
                    };
                    env.store.begin_turn(env.pid, &turn)?;
                }
                None => {
                    if let Some(fields) = output.as_object_mut() {
                        fields.insert("systemMessage".to_owned(), json!(NO_PROMPT_ID));
                    }
                }
            }
            Ok(Some(output))
        }
        Request::Drop => {
            let reason = match env.store.drop_waiting(env.pid, env.now) {
                Ok(Some(id)) => {
                    format!("jot: dropped brief {id}; the next /clear is a normal clear.")
                }
                Ok(None) => {
                    "jot: no brief is waiting; the next /clear is a normal clear.".to_owned()
                }
                Err(err) => format!("jot: could not drop the brief: {err:#}"),
            };
            Ok(Some(block(&reason)))
        }
        Request::Load(id) => {
            let reason = match load(&id, env) {
                Ok(Some(brief)) => format!(
                    "jot: brief {} ({}, written {} ago) is waiting; /clear to continue from it.",
                    brief.id,
                    brief.level,
                    age(brief.created, env.now)
                ),
                Ok(None) => format!(
                    "jot: no brief `{id}`; it may have expired. `jot ls` lists this folder's briefs."
                ),
                Err(err) => format!("jot: could not load brief `{id}`: {err:#}"),
            };
            Ok(Some(block(&reason)))
        }
        Request::LoadWithoutId => Ok(Some(block(
            "jot: say which brief, as in `/jot load <id>`; `jot ls` lists them.",
        ))),
    }
}

fn load(id: &str, env: &Env) -> Result<Option<Brief>> {
    let Some(brief) = env.store.get(id, env.now)? else {
        return Ok(None);
    };
    env.store.set_waiting(env.pid, &brief, env.now)?;
    Ok(Some(brief))
}

fn on_stop(stop: Stop, env: &Env) -> Result<Option<Value>> {
    let Some(turn) = env
        .store
        .finish_turn(env.pid, stop.prompt_id.as_deref(), env.now)?
    else {
        return Ok(None);
    };
    let text = stop.last_assistant_message.unwrap_or_default();
    let text = text.trim();
    if text.is_empty() {
        return Ok(Some(json!({
            "systemMessage": "jot: the /jot turn ended without a brief, so nothing was saved."
        })));
    }
    let draft = Draft {
        worktree: turn.worktree,
        pid: env.pid,
        session_id: stop.session_id,
        level: turn.level,
        text: text.to_owned(),
    };
    let brief = env.store.save(draft, env.now)?;
    env.store.set_waiting(env.pid, &brief, env.now)?;
    Ok(Some(json!({
        "systemMessage": format!(
            "jot: saved brief {}. /clear to continue from it in a fresh session, or /jot drop to discard it.",
            brief.id
        )
    })))
}

fn on_session_start(start: &SessionStart, env: &Env) -> Result<Option<Value>> {
    if start.source != "clear" {
        return Ok(None);
    }
    env.store.prune(env.now)?;
    let Some(brief) = env.store.take_waiting(env.pid, env.now)? else {
        return Ok(None);
    };
    let context = format!(
        "This session continues work from the session the user just cleared, which ran in \
         {folder}. Its handoff brief follows (jot brief {id}, {level}, written {age} ago). Take it \
         as your starting point: check the state it describes before you rely on it, then carry \
         on from its next steps.\n\n{text}",
        folder = brief.worktree.display(),
        id = brief.id,
        level = brief.level,
        age = age(brief.created, env.now),
        text = brief.text,
    );
    Ok(Some(json!({
        "systemMessage": format!("jot: loaded brief {} into this session.", brief.id),
        "hookSpecificOutput": {
            "hookEventName": "SessionStart",
            "additionalContext": context,
        }
    })))
}

/// The `additionalContext` for a `/jot` turn: level, limit and note. The
/// skill holds the format and rules; this says which part of them applies.
pub fn brief_instructions(level: Level, note: Option<&str>) -> String {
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

/// Short age for messages and `jot ls`: `<1m`, `42m`, `5h`, `2d`.
pub fn age(created: u64, now: u64) -> String {
    let secs = now.saturating_sub(created);
    match secs {
        0..60 => "<1m".to_owned(),
        60..3_600 => format!("{}m", secs / 60),
        3_600..86_400 => format!("{}h", secs / 3_600),
        _ => format!("{}d", secs / 86_400),
    }
}

fn block(reason: &str) -> Value {
    json!({ "decision": "block", "reason": reason })
}

/// The Claude Code process this hook runs for.
fn claude_pid() -> u32 {
    std::env::var("CLAUDE_PID")
        .ok()
        .and_then(|pid| pid.trim().parse().ok())
        .unwrap_or_else(std::os::unix::process::parent_id)
}

/// Seconds since the Unix epoch.
pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    const EXPANSION_MID_WITH_NOTE: &str =
        include_str!("../tests/fixtures/user_prompt_expansion_mid_with_note.json");
    const EXPANSION_DROP: &str = include_str!("../tests/fixtures/user_prompt_expansion_drop.json");
    const STOP: &str = include_str!("../tests/fixtures/stop.json");
    const SESSION_START_CLEAR: &str = include_str!("../tests/fixtures/session_start_clear.json");
    const SESSION_START_STARTUP: &str =
        include_str!("../tests/fixtures/session_start_startup.json");

    /// The `cwd` in every fixture.
    const FIXTURE_CWD: &str = "/home/user/project";
    const PID: u32 = 4242;
    const NOW: u64 = 1_800_000_000;

    fn env() -> (tempfile::TempDir, Env) {
        let dir = tempfile::tempdir().unwrap();
        let env = Env {
            store: Store::new(dir.path()),
            pid: PID,
            now: NOW,
        };
        (dir, env)
    }

    fn fire(payload: &str, env: &Env) -> Option<Value> {
        handle(read_event(payload.as_bytes()).unwrap(), env).unwrap()
    }

    /// The fixture with one top-level field replaced.
    fn with(payload: &str, field: &str, value: Value) -> String {
        let mut payload: Value = serde_json::from_str(payload).unwrap();
        payload[field] = value;
        payload.to_string()
    }

    fn worktree() -> PathBuf {
        worktree_key(Path::new(FIXTURE_CWD))
    }

    #[test]
    fn jot_with_level_and_note_passes_limit_and_note_to_the_model() {
        let (_dir, env) = env();
        let output = fire(EXPANSION_MID_WITH_NOTE, &env).unwrap();
        let context = output["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap();
        assert_eq!(
            output["hookSpecificOutput"]["hookEventName"],
            "UserPromptExpansion"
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
        assert!(output.get("decision").is_none());
        assert!(output.get("systemMessage").is_none());
    }

    #[test]
    fn jot_without_a_note_asks_for_no_kept_section() {
        let (_dir, env) = env();
        let light = with(EXPANSION_MID_WITH_NOTE, "command_args", json!("light"));
        let output = fire(&light, &env).unwrap();
        let context = output["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap();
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
    fn jot_without_a_prompt_id_warns_and_never_saves() {
        let (_dir, env) = env();
        let mut expansion: Value = serde_json::from_str(EXPANSION_MID_WITH_NOTE).unwrap();
        expansion.as_object_mut().unwrap().remove("prompt_id");
        let output = fire(&expansion.to_string(), &env).unwrap();
        assert_eq!(output["systemMessage"], NO_PROMPT_ID);
        assert!(output["hookSpecificOutput"]["additionalContext"].is_string());

        let mut stop: Value = serde_json::from_str(STOP).unwrap();
        stop.as_object_mut().unwrap().remove("prompt_id");
        assert_eq!(fire(&stop.to_string(), &env), None);
        assert_eq!(fire(STOP, &env), None);
        assert_eq!(env.store.list(&worktree(), NOW).unwrap(), []);
    }

    #[test]
    fn full_loop_saves_the_jot_turn_and_loads_it_after_clear() {
        let (_dir, env) = env();
        fire(EXPANSION_MID_WITH_NOTE, &env);

        let saved = fire(STOP, &env).unwrap();
        assert!(
            saved["systemMessage"]
                .as_str()
                .unwrap()
                .contains("saved brief")
        );
        let briefs = env.store.list(&worktree(), NOW).unwrap();
        let [brief] = briefs.as_slice() else {
            panic!("expected one brief, got {briefs:?}");
        };
        assert_eq!(brief.text, "BRIEF mid keep the exact error");
        assert_eq!(brief.level, Level::Mid);

        let loaded = fire(SESSION_START_CLEAR, &env).unwrap();
        let context = loaded["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap();
        assert_eq!(
            loaded["hookSpecificOutput"]["hookEventName"],
            "SessionStart"
        );
        assert!(context.contains(&brief.id));
        assert!(context.ends_with("BRIEF mid keep the exact error"));

        assert_eq!(
            fire(SESSION_START_CLEAR, &env),
            None,
            "a second /clear is a normal clear"
        );
    }

    #[test]
    fn stop_without_a_jot_turn_does_nothing() {
        let (dir, env) = env();
        assert_eq!(fire(STOP, &env), None);
        assert!(!dir.path().join("briefs").exists());
    }

    #[test]
    fn stop_of_a_later_turn_does_not_save_it() {
        let (_dir, env) = env();
        fire(EXPANSION_MID_WITH_NOTE, &env);
        let later = with(STOP, "prompt_id", json!("another-prompt"));
        assert_eq!(fire(&later, &env), None);
        assert_eq!(
            fire(STOP, &env),
            None,
            "the interrupted /jot turn is forgotten"
        );
        assert_eq!(env.store.list(&worktree(), NOW).unwrap(), []);
    }

    #[test]
    fn empty_final_message_saves_nothing_and_says_so() {
        let (_dir, env) = env();
        fire(EXPANSION_MID_WITH_NOTE, &env);
        let empty = with(STOP, "last_assistant_message", json!("  "));
        let output = fire(&empty, &env).unwrap();
        assert!(
            output["systemMessage"]
                .as_str()
                .unwrap()
                .contains("nothing was saved")
        );
        assert_eq!(env.store.list(&worktree(), NOW).unwrap(), []);
    }

    #[test]
    fn clear_loads_the_brief_even_after_the_folder_changed() {
        let (_dir, env) = env();
        fire(EXPANSION_MID_WITH_NOTE, &env);
        fire(STOP, &env);
        let elsewhere = with(SESSION_START_CLEAR, "cwd", json!("/home/user/project/sub"));
        let loaded = fire(&elsewhere, &env).unwrap();
        let context = loaded["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap();
        assert!(
            context.contains(&format!("ran in {}.", worktree().display())),
            "the brief's own folder is named: {context}"
        );
        assert!(context.ends_with("BRIEF mid keep the exact error"));
    }

    #[test]
    fn clear_in_another_claude_process_loads_nothing() {
        let (_dir, env) = env();
        fire(EXPANSION_MID_WITH_NOTE, &env);
        fire(STOP, &env);
        let other = Env {
            store: env.store.clone(),
            pid: PID + 1,
            now: NOW,
        };
        assert_eq!(fire(SESSION_START_CLEAR, &other), None);
    }

    #[test]
    fn session_start_other_than_clear_loads_nothing() {
        let (_dir, env) = env();
        fire(EXPANSION_MID_WITH_NOTE, &env);
        fire(STOP, &env);
        assert_eq!(fire(SESSION_START_STARTUP, &env), None);
        assert!(
            fire(SESSION_START_CLEAR, &env).is_some(),
            "still waiting for /clear"
        );
    }

    #[test]
    fn drop_blocks_and_discards_the_waiting_brief() {
        let (_dir, env) = env();
        fire(EXPANSION_MID_WITH_NOTE, &env);
        fire(STOP, &env);
        let id = env.store.list(&worktree(), NOW).unwrap()[0].id.clone();

        let output = fire(EXPANSION_DROP, &env).unwrap();
        assert_eq!(output["decision"], "block");
        assert_eq!(
            output["reason"],
            format!("jot: dropped brief {id}; the next /clear is a normal clear.")
        );
        assert_eq!(env.store.get(&id, NOW).unwrap(), None);
        assert_eq!(fire(SESSION_START_CLEAR, &env), None);
    }

    #[test]
    fn drop_with_nothing_waiting_says_so() {
        let (_dir, env) = env();
        let output = fire(EXPANSION_DROP, &env).unwrap();
        assert_eq!(output["decision"], "block");
        assert!(
            output["reason"]
                .as_str()
                .unwrap()
                .contains("no brief is waiting")
        );
    }

    #[test]
    fn load_makes_an_older_brief_the_waiting_one() {
        let (_dir, env) = env();
        let older = env
            .store
            .save(
                Draft {
                    worktree: worktree(),
                    pid: 1,
                    session_id: "earlier-session".to_owned(),
                    level: Level::Light,
                    text: "older brief".to_owned(),
                },
                NOW - 60,
            )
            .unwrap();
        let load = with(
            EXPANSION_DROP,
            "command_args",
            json!(format!("load {}", older.id)),
        );

        let output = fire(&load, &env).unwrap();
        assert_eq!(output["decision"], "block");
        assert!(output["reason"].as_str().unwrap().contains(&older.id));

        let loaded = fire(SESSION_START_CLEAR, &env).unwrap();
        let context = loaded["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap();
        assert!(context.ends_with("older brief"));
    }

    #[test]
    fn load_of_an_unknown_or_malformed_id_blocks_with_a_reason() {
        let (_dir, env) = env();
        for (args, expected) in [
            ("load abc123", "no brief `abc123`"),
            ("load ../etc", "is not a brief id"),
            ("load", "say which brief"),
        ] {
            let output = fire(&with(EXPANSION_DROP, "command_args", json!(args)), &env).unwrap();
            assert_eq!(output["decision"], "block", "{args}");
            let reason = output["reason"].as_str().unwrap();
            assert!(reason.contains(expected), "{args}: {reason}");
        }
    }

    #[test]
    fn other_commands_are_ignored() {
        let (dir, env) = env();
        let other = with(EXPANSION_MID_WITH_NOTE, "command_name", json!("review"));
        assert_eq!(fire(&other, &env), None);
        assert!(!dir.path().join("pending").exists());
    }

    #[test]
    fn unknown_events_are_ignored() {
        let payload = r#"{"hook_event_name":"PreToolUse","tool_name":"Bash"}"#;
        assert!(matches!(
            read_event(payload.as_bytes()).unwrap(),
            Event::Other
        ));
        assert_eq!(run(payload.as_bytes(), || unreachable!()), None);
    }

    #[test]
    fn malformed_payload_becomes_a_system_message() {
        let output = run("not json".as_bytes(), || unreachable!()).unwrap();
        assert!(
            output["systemMessage"]
                .as_str()
                .unwrap()
                .starts_with("jot: parsing the hook payload")
        );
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

    #[test]
    fn ages_are_short() {
        assert_eq!(age(NOW, NOW + 59), "<1m");
        assert_eq!(age(NOW, NOW + 42 * 60), "42m");
        assert_eq!(age(NOW, NOW + 5 * 3_600), "5h");
        assert_eq!(age(NOW, NOW + 2 * 86_400), "2d");
        assert_eq!(
            age(NOW, NOW - 10),
            "<1m",
            "a clock step back is not negative"
        );
    }
}
