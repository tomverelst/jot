//! Claude Code's session transcripts as serde types.
//!
//! A transcript is a JSONL file: one [`Entry`] per line, oldest first. Only
//! the entries and fields a caller reads are typed. The format changes from
//! one Claude Code release to the next, so parsing is lenient: an entry of an
//! unknown type parses as [`Entry::Other`], an unknown content block as
//! [`Block::Other`] without losing the blocks beside it, and unknown fields
//! are ignored.
//!
//! One API response is often written as several `assistant` lines that share
//! a `message.id`, each with one content block and the same `usage`; never
//! add usage up across lines.
//!
//! The crate is sans-io: it turns text the caller read into values. It knows
//! nothing about what the caller does with them.

use anyhow::Result;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

/// One line of a transcript, by `type`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Entry {
    /// A prompt, a tool result, or a compaction summary.
    User(UserEntry),
    /// Part or all of one API response.
    Assistant(AssistantEntry),
    /// A note Claude Code wrote, such as a compaction boundary.
    System(SystemEntry),
    /// Any other type: attachments, titles, queue operations and the rest.
    #[serde(other)]
    Other,
}

impl Entry {
    /// Parse one transcript line.
    ///
    /// # Errors
    ///
    /// When the line is not JSON, or an entry of a known type lacks a field
    /// it needs.
    pub fn parse(line: &str) -> Result<Self> {
        Ok(serde_json::from_str(line)?)
    }
}

/// A `user` entry.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserEntry {
    /// Whether a subagent wrote it.
    #[serde(default)]
    pub is_sidechain: bool,
    /// The message.
    pub message: UserMessage,
}

/// The message of a [`UserEntry`].
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct UserMessage {
    /// The content; a plain string parses as one [`Block::Text`].
    #[serde(default, deserialize_with = "blocks")]
    pub content: Vec<Block>,
}

/// An `assistant` entry.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantEntry {
    /// Whether a subagent wrote it.
    #[serde(default)]
    pub is_sidechain: bool,
    /// The message.
    pub message: AssistantMessage,
}

/// The message of an [`AssistantEntry`].
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AssistantMessage {
    /// The API message id, shared by every line of one response.
    pub id: Option<String>,
    /// The model that answered; `<synthetic>` for a message Claude Code made
    /// up itself, such as an API error.
    pub model: Option<String>,
    /// The content blocks this line holds.
    #[serde(default, deserialize_with = "blocks")]
    pub content: Vec<Block>,
    /// The token counts of the response.
    pub usage: Option<Usage>,
}

/// One content block.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    /// Text.
    Text {
        /// The text.
        text: String,
    },
    /// Any other block, or a text block this crate cannot read.
    #[serde(other)]
    Other,
}

/// Content as either a string or an array of blocks, each block parsed on
/// its own so that one it cannot read leaves the others.
fn blocks<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Block>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Content {
        Text(String),
        Blocks(Vec<Value>),
    }
    Ok(match Option::<Content>::deserialize(deserializer)? {
        None => Vec::new(),
        Some(Content::Text(text)) => vec![Block::Text { text }],
        Some(Content::Blocks(values)) => values
            .into_iter()
            .map(|value| Block::deserialize(value).unwrap_or(Block::Other))
            .collect(),
    })
}

/// The token counts of one API response. A count the line lacks is 0.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Usage {
    /// Input tokens neither read from nor written to the cache.
    pub input_tokens: u64,
    /// Input tokens written to the cache.
    pub cache_creation_input_tokens: u64,
    /// Input tokens read from the cache.
    pub cache_read_input_tokens: u64,
    /// Output tokens.
    pub output_tokens: u64,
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

/// A `system` entry.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemEntry {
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

/// What a compaction did. A count the line lacks is `None`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CompactMetadata {
    /// Tokens in the context before.
    pub pre_tokens: Option<u64>,
    /// Tokens in the context after.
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

    /// A redacted session: a response split over two lines, a tool result,
    /// a block of an unknown type, a compaction, one response after it and a
    /// synthetic API error last.
    const SESSION: &str = include_str!("../tests/fixtures/session.jsonl");

    /// The input of the response after the compaction in [`SESSION`].
    const AFTER_COMPACTION: u64 = 5 + 1200 + 4100;
    /// `postTokens` of the compaction in [`SESSION`].
    const COMPACTED_TO: u64 = 4100;
    /// The input of the last response before the compaction in [`SESSION`].
    const BEFORE_COMPACTION: u64 = 2 + 500 + 20_003;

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
        assert_eq!(
            latest_context_tokens(&session_up_to("\"Fix the parser\"}")),
            None
        );
        assert_eq!(latest_context_tokens(""), None);
    }

    #[test]
    fn context_after_a_compaction_without_counts_is_unknown() {
        let boundary = r#"{"type":"system","subtype":"compact_boundary"}"#;
        assert_eq!(
            latest_context_tokens(&format!("{SESSION}\n{boundary}")),
            None
        );
    }

    #[test]
    fn context_skips_subagents_and_unparseable_lines() {
        let subagent =
            r#"{"type":"assistant","isSidechain":true,"message":{"usage":{"input_tokens":99}}}"#;
        let torn = r#"{"type":"assistant","message":{"usa"#;
        let transcript = format!("{SESSION}\n{subagent}\n{torn}");
        assert_eq!(latest_context_tokens(&transcript), Some(AFTER_COMPACTION));
    }

    #[test]
    fn usage_and_compaction_lacking_counts_still_parse() {
        let usage_without_cache = r#"{"type":"assistant","message":{"usage":{"input_tokens":7}}}"#;
        assert_eq!(latest_context_tokens(usage_without_cache), Some(7));
        let metadata_without_counts = r#"{"type":"system","subtype":"compact_boundary","compactMetadata":{"trigger":"auto"}}"#;
        let Entry::System(entry) = Entry::parse(metadata_without_counts).unwrap() else {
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
    fn an_unknown_block_leaves_the_blocks_beside_it() {
        let line = session_up_to("\"msg_0002\"");
        let Entry::Assistant(entry) = Entry::parse(line.lines().last().unwrap()).unwrap() else {
            panic!("not an assistant entry");
        };
        assert_eq!(
            entry.message.content,
            [
                Block::Other,
                Block::Text {
                    text: "The parser is fixed.".to_owned()
                }
            ]
        );
    }

    #[test]
    fn user_content_is_a_string_or_blocks() {
        let entries: Vec<Entry> = SESSION
            .lines()
            .filter_map(|line| Entry::parse(line).ok())
            .collect();
        let contents: Vec<&[Block]> = entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::User(user) => Some(user.message.content.as_slice()),
                _ => None,
            })
            .collect();
        let text = |text: &str| Block::Text {
            text: text.to_owned(),
        };
        assert_eq!(
            contents,
            [
                &[text("Fix the parser")][..],
                &[Block::Other],
                &[text("Summary of the session.")],
                &[text("Now add a test")],
            ]
        );
    }

    #[test]
    fn unknown_entry_types_parse_as_other() {
        let types = [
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
