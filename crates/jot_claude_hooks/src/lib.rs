//! Claude Code's hook payloads and replies, and its status line input, as
//! serde types.
//!
//! A command hook gets one JSON [`Event`] on stdin and may print one JSON
//! [`Output`] on stdout. Only the events and fields a caller reads are typed;
//! every other event parses as [`Event::Other`] and unknown fields are
//! ignored. A `statusLine` command gets one JSON [`StatusLineInput`] on stdin
//! and prints plain text.
//!
//! The crate is sans-io: it turns text into values and values into text, and
//! leaves reading stdin and printing to the caller. It knows nothing about
//! what a hook does with an event.

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

mod status_line;

pub use crate::status_line::{ContextWindow, CurrentUsage, StatusLineInput};

/// `hookEventName` of a reply to a [`Event::UserPromptExpansion`].
pub const USER_PROMPT_EXPANSION: &str = "UserPromptExpansion";

/// `hookEventName` of a reply to a [`Event::SessionStart`].
pub const SESSION_START: &str = "SessionStart";

/// A hook payload, by `hook_event_name`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "hook_event_name")]
pub enum Event {
    /// A slash command expanded into a prompt.
    UserPromptExpansion(Expansion),
    /// The main agent finished its turn.
    Stop(Stop),
    /// A session started, resumed, or was cleared.
    SessionStart(SessionStart),
    /// Any other event.
    #[serde(other)]
    Other,
}

impl Event {
    /// Parse a hook payload.
    ///
    /// # Errors
    ///
    /// When the payload is not JSON or lacks a field its event needs.
    pub fn parse(payload: &str) -> serde_json::Result<Self> {
        serde_json::from_str(payload)
    }
}

/// `UserPromptExpansion` payload.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Expansion {
    /// The session the command ran in.
    pub session_id: String,
    /// The folder the session runs in.
    pub cwd: PathBuf,
    /// The prompt this expansion belongs to; its `Stop` carries the same id.
    pub prompt_id: Option<String>,
    /// The command, e.g. `jot:jot` for a plugin skill.
    pub command_name: String,
    /// Everything after the command name.
    #[serde(default)]
    pub command_args: String,
}

/// `Stop` payload.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Stop {
    /// The session that stopped.
    pub session_id: String,
    /// The prompt the turn answered.
    pub prompt_id: Option<String>,
    /// The text of the turn's final assistant message.
    pub last_assistant_message: Option<String>,
    /// The session's transcript, a JSONL file.
    pub transcript_path: Option<PathBuf>,
}

/// `SessionStart` payload.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SessionStart {
    /// The session that started.
    pub session_id: Option<String>,
    /// Why the session started.
    pub source: SessionSource,
}

/// Why a session started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionSource {
    /// A new `claude`.
    Startup,
    /// `--resume` or `/resume`.
    Resume,
    /// `/clear`.
    Clear,
    /// After a compaction.
    Compact,
    /// A forked session.
    Fork,
    /// Any other source.
    #[serde(other)]
    Other,
}

/// Where a plugin's manifest sits under its root, the folder Claude Code
/// names in `CLAUDE_PLUGIN_ROOT` for the plugin's hooks.
pub const PLUGIN_MANIFEST: &str = ".claude-plugin/plugin.json";

/// A plugin's `.claude-plugin/plugin.json`, as far as `jot` reads it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PluginManifest {
    /// The plugin's version, when it declares one.
    pub version: Option<String>,
}

impl PluginManifest {
    /// Parse a plugin manifest.
    ///
    /// # Errors
    ///
    /// When the text is not a JSON object or `version` is not a string.
    pub fn parse(text: &str) -> serde_json::Result<Self> {
        serde_json::from_str(text)
    }
}

/// A hook's JSON reply, as Claude Code reads it on stdout.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Output {
    /// [`Decision::Block`] stops the prompt from reaching the model.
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
    /// The event this answers, e.g. [`SESSION_START`].
    pub hook_event_name: String,
    /// Text added to the model's context.
    pub additional_context: String,
}

impl Output {
    /// Block the prompt, telling the user why.
    #[must_use]
    pub fn block(reason: impl Into<String>) -> Self {
        Self {
            decision: Some(Decision::Block),
            reason: Some(reason.into()),
            ..Self::default()
        }
    }

    /// Show the user a message.
    #[must_use]
    pub fn message(text: impl Into<String>) -> Self {
        Self {
            system_message: Some(text.into()),
            ..Self::default()
        }
    }

    /// Show the user `text` too, on a line after any message already there.
    pub fn add_message(&mut self, text: &str) {
        let shown = self.system_message.get_or_insert_default();
        if !shown.is_empty() {
            shown.push('\n');
        }
        shown.push_str(text);
    }

    /// Add `context` for the model, answering `hook_event_name`.
    #[must_use]
    pub fn context(hook_event_name: &str, context: impl Into<String>) -> Self {
        Self {
            hook_specific_output: Some(HookSpecificOutput {
                hook_event_name: hook_event_name.to_owned(),
                additional_context: context.into(),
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

#[cfg(test)]
mod tests {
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
    /// The `prompt_id` the mid-with-note expansion and the stop share.
    const FIXTURE_PROMPT_ID: &str = "5040fff0-ae2c-4e21-a7dc-d1140ff1bfc9";
    /// The `session_id` of the mid-with-note expansion and the stop.
    const FIXTURE_SESSION: &str = "bb9ea4b7-b092-4c84-8211-f5f4c83e378e";
    /// The `session_id` of the clear fixture: the fresh session.
    const FIXTURE_CLEARED_SESSION: &str = "b7e328a0-1170-45a9-8afb-85703e72b91d";

    #[test]
    fn expansion_parses_command_and_arguments() {
        assert_eq!(
            Event::parse(EXPANSION_MID_WITH_NOTE).unwrap(),
            Event::UserPromptExpansion(Expansion {
                session_id: FIXTURE_SESSION.to_owned(),
                cwd: PathBuf::from(FIXTURE_CWD),
                prompt_id: Some(FIXTURE_PROMPT_ID.to_owned()),
                command_name: "jot:jot".to_owned(),
                command_args: "mid keep the exact error".to_owned(),
            })
        );
        let Event::UserPromptExpansion(drop) = Event::parse(EXPANSION_DROP).unwrap() else {
            panic!("not an expansion");
        };
        assert_eq!(drop.command_args, "drop");
    }

    #[test]
    fn expansion_without_arguments_or_prompt_id_parses() {
        let payload = r#"{"hook_event_name":"UserPromptExpansion","session_id":"s","cwd":"/w",
            "command_name":"jot"}"#;
        let Event::UserPromptExpansion(expansion) = Event::parse(payload).unwrap() else {
            panic!("not an expansion");
        };
        assert_eq!(expansion.command_args, "");
        assert_eq!(expansion.prompt_id, None);
    }

    #[test]
    fn stop_parses_the_final_message() {
        assert_eq!(
            Event::parse(STOP).unwrap(),
            Event::Stop(Stop {
                session_id: FIXTURE_SESSION.to_owned(),
                prompt_id: Some(FIXTURE_PROMPT_ID.to_owned()),
                last_assistant_message: Some("BRIEF mid keep the exact error".to_owned()),
                transcript_path: Some(PathBuf::from(
                    "/home/user/.claude/projects/-home-user-project/\
                     bb9ea4b7-b092-4c84-8211-f5f4c83e378e.jsonl"
                )),
            })
        );
    }

    #[test]
    fn session_start_parses_its_source() {
        assert_eq!(
            Event::parse(SESSION_START_CLEAR).unwrap(),
            Event::SessionStart(SessionStart {
                session_id: Some(FIXTURE_CLEARED_SESSION.to_owned()),
                source: SessionSource::Clear
            })
        );
        assert_eq!(
            Event::parse(SESSION_START_STARTUP).unwrap(),
            Event::SessionStart(SessionStart {
                session_id: Some(FIXTURE_SESSION.to_owned()),
                source: SessionSource::Startup
            })
        );
        let future = r#"{"hook_event_name":"SessionStart","source":"teleport"}"#;
        assert_eq!(
            Event::parse(future).unwrap(),
            Event::SessionStart(SessionStart {
                session_id: None,
                source: SessionSource::Other
            })
        );
    }

    /// The plugin's own manifest, which Claude Code reads too.
    const PLUGIN_JSON: &str = include_str!("../../../plugin/.claude-plugin/plugin.json");

    #[test]
    fn plugin_manifest_gives_its_version() {
        let manifest = PluginManifest::parse(PLUGIN_JSON).unwrap();
        assert_eq!(manifest.version.as_deref(), Some(env!("CARGO_PKG_VERSION")));
        let versionless = PluginManifest::parse(r#"{"name":"jot"}"#).unwrap();
        assert_eq!(versionless.version, None);
        assert!(PluginManifest::parse(r#"{"version":1}"#).is_err());
    }

    #[test]
    fn unknown_events_parse_as_other() {
        let payload = r#"{"hook_event_name":"PreToolUse","tool_name":"Bash"}"#;
        assert_eq!(Event::parse(payload).unwrap(), Event::Other);
    }

    #[test]
    fn malformed_payload_is_an_error() {
        assert!(Event::parse("not json").is_err());
        let stop_without_session = r#"{"hook_event_name":"Stop"}"#;
        assert!(Event::parse(stop_without_session).is_err());
    }

    #[test]
    fn output_prints_as_compact_json_without_empty_fields() {
        assert_eq!(
            Output::block("why").to_string(),
            r#"{"decision":"block","reason":"why"}"#
        );
        assert_eq!(
            Output::message("hi").to_string(),
            r#"{"systemMessage":"hi"}"#
        );
        assert_eq!(
            Output::context(SESSION_START, "brief").to_string(),
            r#"{"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":"brief"}}"#
        );
    }
}
