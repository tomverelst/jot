//! Claude Code's session transcripts as serde types.
//!
//! A transcript is a JSONL file: one [`Entry`] per line, oldest first. Only
//! the entries and fields a caller reads are typed. The format changes from
//! one Claude Code release to the next, so parsing is lenient: an entry of
//! another type parses as [`Entry::Other`], unknown fields are ignored, and
//! a count that is absent or `null` reads as 0.
//!
//! One API response is often written as several `assistant` lines that share
//! a `message.id`, each with one content block and the same `usage`; never
//! add usage up across lines.
//!
//! [`conversation_text`] turns a transcript into plain text to search.
//!
//! The crate is sans-io: it turns text the caller read into values. It knows
//! nothing about what the caller does with them.

mod conversation;

use anyhow::Result;
use serde::{Deserialize, Deserializer};

pub use crate::conversation::{MAX_LINE_CHARS, conversation_text};

/// One line of a transcript, by `type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Entry {
    /// Part or all of one API response.
    Assistant(AssistantEntry),
    /// A note Claude Code wrote, such as a compaction boundary.
    System(SystemEntry),
    /// Any other type: prompts and tool results, attachments, titles, queue
    /// operations and the rest.
    #[serde(other)]
    Other,
}

impl Entry {
    /// Parse one transcript line.
    ///
    /// # Errors
    ///
    /// When the line is not JSON, or an entry of a typed kind has a field of
    /// another type.
    pub fn parse(line: &str) -> Result<Self> {
        Ok(serde_json::from_str(line)?)
    }
}

/// An `assistant` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantEntry {
    /// Whether a subagent wrote it.
    #[serde(default)]
    pub is_sidechain: bool,
    /// The message.
    pub message: AssistantMessage,
}

/// The message of an [`AssistantEntry`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct AssistantMessage {
    /// The token counts of the response.
    pub usage: Option<Usage>,
}

/// The input token counts of one API response.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub struct Usage {
    /// Input tokens neither read from nor written to the cache.
    #[serde(default, deserialize_with = "count")]
    pub input_tokens: u64,
    /// Input tokens written to the cache.
    #[serde(default, deserialize_with = "count")]
    pub cache_creation_input_tokens: u64,
    /// Input tokens read from the cache.
    #[serde(default, deserialize_with = "count")]
    pub cache_read_input_tokens: u64,
}

impl Usage {
    /// The tokens the request sent, which is how full the context window
    /// was: every input token, cached or not.
    #[must_use]
    pub fn context_tokens(&self) -> u64 {
        self.input_tokens
            .saturating_add(self.cache_creation_input_tokens)
            .saturating_add(self.cache_read_input_tokens)
    }
}

/// A token count, `null` reading as 0.
fn count<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    Ok(Option::<u64>::deserialize(deserializer)?.unwrap_or_default())
}

/// A `system` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemEntry {
    /// Whether a subagent's conversation wrote it.
    #[serde(default)]
    pub is_sidechain: bool,
    /// What kind of note it is.
    #[serde(default)]
    pub subtype: Option<SystemSubtype>,
    /// What a compaction did, on a [`SystemSubtype::CompactBoundary`].
    pub compact_metadata: Option<CompactMetadata>,
}

/// The kind of a [`SystemEntry`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SystemSubtype {
    /// The conversation was compacted; what came before is no longer in the
    /// context window.
    CompactBoundary,
    /// Any other kind.
    #[serde(other)]
    Other,
}

/// What a compaction did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CompactMetadata {
    /// Tokens in the context after; `None` when the line lacks it.
    pub post_tokens: Option<u64>,
}

/// How full the context window of the main conversation in `transcript` is,
/// in tokens: the input of the newest API response, or what the newest
/// compaction left when no response came after it. `None` when the
/// transcript does not say, as before the first response.
///
/// Reads from the end and stops at the first line that tells, skipping lines
/// it cannot parse, subagents' lines and responses without input tokens
/// (the ones Claude Code makes up itself). `transcript` may be the file's
/// tail only: the answer is near the end.
#[must_use]
pub fn latest_context_tokens(transcript: &str) -> Option<u64> {
    transcript
        .lines()
        .rev()
        .filter_map(|line| Entry::parse(line).ok())
        .find_map(|entry| match entry {
            Entry::Assistant(AssistantEntry {
                is_sidechain: false,
                message,
            }) => message
                .usage
                .map(|usage| usage.context_tokens())
                .filter(|&tokens| tokens > 0)
                .map(Some),
            Entry::System(SystemEntry {
                is_sidechain: false,
                subtype: Some(SystemSubtype::CompactBoundary),
                compact_metadata,
            }) => Some(compact_metadata.and_then(|metadata| metadata.post_tokens)),
            _ => None,
        })
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A hand-written session in the current format: a response split over
    /// two lines, a tool result, a block of an unknown type, a compaction,
    /// one response after it and a synthetic API error last.
    const SESSION: &str = include_str!("../tests/fixtures/session.jsonl");

    /// The input of the response after the compaction in [`SESSION`].
    const AFTER_COMPACTION: u64 = 5 + 1200 + 4100;
    /// `postTokens` of the compaction in [`SESSION`].
    const COMPACTED_TO: u64 = 4100;
    /// The input of the last response before the compaction in [`SESSION`].
    const BEFORE_COMPACTION: u64 = 2 + 500 + 20_003;

    /// The input of [`MAIN_RESPONSE`].
    const MAIN_RESPONSE_TOKENS: u64 = 99;
    const MAIN_RESPONSE: &str = r#"{"type":"assistant","message":{"usage":{"input_tokens":99}}}"#;
    const SUBAGENT_RESPONSE: &str =
        r#"{"type":"assistant","isSidechain":true,"message":{"usage":{"input_tokens":77}}}"#;
    const SUBAGENT_COMPACTION: &str = r#"{"type":"system","isSidechain":true,"subtype":"compact_boundary","compactMetadata":{"postTokens":77}}"#;
    /// What Claude Code writes for an API error.
    const ZERO_USAGE_RESPONSE: &str = r#"{"type":"assistant","message":{"model":"<synthetic>","usage":{"input_tokens":0,"cache_creation_input_tokens":0,"cache_read_input_tokens":0}}}"#;
    const TORN_LINE: &str = r#"{"type":"assistant","message":{"usa"#;
    const COMPACTION_WITHOUT_COUNTS: &str =
        r#"{"type":"system","subtype":"compact_boundary","compactMetadata":{"trigger":"auto"}}"#;
    /// Usage with the cache counts `null`.
    const USAGE_WITH_NULLS: &str = r#"{"type":"assistant","message":{"usage":{"input_tokens":7,"cache_creation_input_tokens":null,"cache_read_input_tokens":null}}}"#;
    /// The input of [`USAGE_WITH_NULLS`] and [`USAGE_WITHOUT_CACHE`].
    const INPUT_ONLY_TOKENS: u64 = 7;
    /// Usage with the cache counts absent.
    const USAGE_WITHOUT_CACHE: &str =
        r#"{"type":"assistant","message":{"usage":{"input_tokens":7}}}"#;

    /// [`SESSION`] up to and including the line holding `marker`.
    fn session_up_to(marker: &str) -> String {
        let mut lines = Vec::new();
        for line in SESSION.lines() {
            lines.push(line);
            if line.contains(marker) {
                return lines.join("\n");
            }
        }
        panic!("no line holds {marker}");
    }

    #[test]
    fn context_is_the_newest_real_responses_input() {
        assert_eq!(latest_context_tokens(SESSION), Some(AFTER_COMPACTION));
    }

    #[test]
    fn context_right_after_a_compaction_is_what_it_left() {
        let compacted = session_up_to("\"Now add a test\"");
        assert_eq!(latest_context_tokens(&compacted), Some(COMPACTED_TO));
    }

    #[test]
    fn context_before_a_compaction_ignores_later_lines_of_other_types() {
        let before = session_up_to("\"permission-mode\"");
        assert_eq!(latest_context_tokens(&before), Some(BEFORE_COMPACTION));
    }

    #[test]
    fn context_is_unknown_before_the_first_response() {
        let first_prompt = session_up_to("\"Fix the parser\"}");
        assert_eq!(latest_context_tokens(&first_prompt), None);
        assert_eq!(latest_context_tokens(""), None);
    }

    #[test]
    fn context_after_a_compaction_without_counts_is_unknown() {
        let transcript = format!("{SESSION}\n{COMPACTION_WITHOUT_COUNTS}");
        assert_eq!(latest_context_tokens(&transcript), None);
    }

    #[test]
    fn a_newest_subagent_response_or_compaction_is_skipped() {
        for newest in [SUBAGENT_RESPONSE, SUBAGENT_COMPACTION] {
            let transcript = format!("{MAIN_RESPONSE}\n{newest}");
            assert_eq!(
                latest_context_tokens(&transcript),
                Some(MAIN_RESPONSE_TOKENS),
                "{newest}"
            );
        }
    }

    #[test]
    fn a_newest_zero_usage_response_is_skipped() {
        let transcript = format!("{MAIN_RESPONSE}\n{ZERO_USAGE_RESPONSE}");
        assert_eq!(
            latest_context_tokens(&transcript),
            Some(MAIN_RESPONSE_TOKENS)
        );
    }

    #[test]
    fn a_newest_unparseable_line_is_skipped() {
        let transcript = format!("{MAIN_RESPONSE}\n{TORN_LINE}");
        assert_eq!(
            latest_context_tokens(&transcript),
            Some(MAIN_RESPONSE_TOKENS)
        );
    }

    #[test]
    fn absent_or_null_counts_read_as_zero() {
        for line in [USAGE_WITHOUT_CACHE, USAGE_WITH_NULLS] {
            assert_eq!(
                latest_context_tokens(line),
                Some(INPUT_ONLY_TOKENS),
                "{line}"
            );
        }
    }

    #[test]
    fn a_compaction_lacking_counts_still_parses() {
        let Entry::System(entry) = Entry::parse(COMPACTION_WITHOUT_COUNTS).unwrap() else {
            panic!("not a system entry");
        };
        assert_eq!(entry.compact_metadata, Some(CompactMetadata::default()));
    }

    #[test]
    fn every_fixture_line_parses() {
        for line in SESSION.lines() {
            Entry::parse(line).unwrap();
        }
    }

    #[test]
    fn other_entry_types_parse_as_other() {
        let types = [
            "user",
            "queue-operation",
            "attachment",
            "permission-mode",
            "ai-title",
        ];
        for kind in types {
            let line = format!(r#"{{"type":"{kind}","sessionId":"s"}}"#);
            assert_eq!(Entry::parse(&line).unwrap(), Entry::Other, "{kind}");
        }
    }
}
