//! The `/jot` command: what the user asked for, and the instructions the
//! model gets for a brief.

use crate::level::{CORE_WORDS, Level};

/// `command_name` of the `/jot` skill. Typed as `/jot` or `/jot:jot`, the
/// plugin skill arrives as `jot:jot` (checked against Claude Code 2.1.339).
pub(crate) const COMMAND_NAMES: &[&str] = &["jot:jot", "jot"];

/// What the user asked for with `/jot <args>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Request {
    /// Write a brief at `level`, keeping `note` verbatim.
    Write {
        /// How much the brief holds.
        level: Level,
        /// What the user named to keep, never trimmed.
        note: Option<String>,
    },
    /// `/jot drop`: discard the waiting brief.
    Drop,
    /// `/jot load <id>`: make that brief the waiting one. The id is as typed,
    /// lowercased; it may not be a valid id.
    Load(String),
    /// `/jot load` with no id.
    LoadWithoutId,
}

impl Request {
    /// Parse the text after `/jot`. A leading level name sets the level and
    /// the rest is the note; `drop` alone and `load <id>` are commands;
    /// anything else is a `mid` brief with the whole text as the note, so
    /// `/jot drop the debug noise` keeps a note rather than dropping a brief.
    pub(crate) fn parse(args: &str) -> Self {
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

/// The `additionalContext` for a `/jot` turn: level, limit and note. The
/// skill holds the format and rules; this says which part of them applies.
pub(crate) fn brief_instructions(level: Level, note: Option<&str>) -> String {
    let mut text = format!(
        "jot: write a `{level}` brief. Keep it under {limit} words, not counting the \
         \"Kept on request\" section. The limit is a ceiling, not a target: write the smallest \
         brief that lets a fresh session continue, stop when it is complete, and never pad. \
         Keep Core (goal, current state, next steps) under {CORE_WORDS} words, so a session \
         that reads only Core still starts in the right place.",
        limit = level.word_limit(),
    );
    match note {
        Some(note) => {
            text.push_str(
                " The request below names what the user wants kept. Under \"Kept on \
                 request\", give the thing it names, not the request itself: the actual \
                 error, command, value or wording, complete and exact. Never trim it to meet \
                 the limit. If it asks for something this conversation does not contain, say \
                 so in one line there instead of guessing. Secrets stay out even when it asks \
                 for them. The request:\n\n",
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
    use super::*;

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
            ("load ../etc", Request::Load("../etc".to_owned())),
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
    fn instructions_name_level_limit_and_note() {
        let text = brief_instructions(Level::Mid, Some("keep the exact error"));
        assert!(text.starts_with("jot: write a `mid` brief."), "{text}");
        assert!(text.contains("under 500 words"), "{text}");
        assert!(
            text.contains("\n\nkeep the exact error\n\n"),
            "the note is passed verbatim on its own: {text}"
        );
        assert!(text.contains("Never trim it"), "{text}");
        assert!(text.contains("not the request itself"), "{text}");
        assert!(
            text.contains("does not contain, say so in one line there instead of guessing"),
            "{text}"
        );
        assert!(
            text.contains("Secrets stay out even when it asks for them"),
            "{text}"
        );
        assert!(text.ends_with("so it must hold only the brief."), "{text}");
    }

    #[test]
    fn instructions_without_a_note_ask_for_no_kept_section() {
        let text = brief_instructions(Level::Light, None);
        assert!(text.starts_with("jot: write a `light` brief."), "{text}");
        assert!(text.contains("under 200 words"), "{text}");
        assert!(text.contains("leave out \"Kept on request\""), "{text}");
    }

    /// The skill the model reads alongside these instructions.
    const SKILL: &str = include_str!("../../../plugin/skills/jot/SKILL.md");

    #[test]
    fn skill_states_the_same_ceiling_and_core_cap() {
        assert!(SKILL.contains("The limit is a ceiling, not a target."));
        assert!(SKILL.contains("Keep Core under 150 words at every level."));
        assert!(SKILL.contains("does not contain, say so in one line here instead of guessing"));
        assert!(SKILL.contains("Secrets stay out even when the note asks for them"));
        assert!(SKILL.contains("Leave out what the fresh session gets anyway"));
    }

    #[test]
    fn instructions_treat_the_limit_as_a_ceiling_and_cap_core() {
        for level in [Level::Light, Level::Mid, Level::Detailed] {
            let text = brief_instructions(level, None);
            assert!(text.contains("a ceiling, not a target"), "{text}");
            assert!(text.contains("the smallest brief"), "{text}");
            assert!(text.contains("never pad"), "{text}");
            assert!(
                text.contains("Keep Core (goal, current state, next steps) under 150 words"),
                "{text}"
            );
        }
    }
}
