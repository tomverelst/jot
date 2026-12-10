//! What Claude Code passes a `statusLine` command on stdin.

use std::path::PathBuf;

use serde::{Deserialize, Deserializer};

/// The JSON a `statusLine` command gets on stdin, as far as `jot` reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct StatusLineInput {
    /// The session's transcript.
    pub transcript_path: Option<PathBuf>,
    /// How full the context window is; absent in older Claude Code releases.
    pub context_window: Option<ContextWindow>,
}

impl StatusLineInput {
    /// Parse the status line's input.
    ///
    /// # Errors
    ///
    /// When the input is not a JSON object or a typed field has another type.
    pub fn parse(input: &str) -> serde_json::Result<Self> {
        serde_json::from_str(input)
    }

    /// How full the context window is, in tokens, when the input says:
    /// `None` when `current_usage` is absent, `null` or all zeros, as before
    /// the first API response and right after `/compact`.
    #[must_use]
    pub fn context_tokens(&self) -> Option<u64> {
        self.context_window
            .as_ref()?
            .current_usage
            .as_ref()
            .map(CurrentUsage::context_tokens)
            .filter(|&tokens| tokens > 0)
    }

    /// The context window's size in tokens, when the input says.
    #[must_use]
    pub fn context_window_size(&self) -> Option<u64> {
        self.context_window.as_ref()?.context_window_size
    }
}

/// `context_window` in a [`StatusLineInput`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct ContextWindow {
    /// The model's context window, in tokens.
    pub context_window_size: Option<u64>,
    /// The token counts of the most recent API response.
    pub current_usage: Option<CurrentUsage>,
}

/// `context_window.current_usage` in a [`StatusLineInput`]. A count that is
/// absent or `null` reads as 0.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub struct CurrentUsage {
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

/// A token count, `null` reading as 0.
fn count<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    Ok(Option::<u64>::deserialize(deserializer)?.unwrap_or_default())
}

impl CurrentUsage {
    /// Every input token, cached or not: how full the context window is.
    #[must_use]
    pub fn context_tokens(&self) -> u64 {
        self.input_tokens
            .saturating_add(self.cache_creation_input_tokens)
            .saturating_add(self.cache_read_input_tokens)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    /// Mid-session, with every field the docs list for the context window.
    const MID_SESSION: &str = include_str!("../tests/fixtures/status_line.json");
    /// The input tokens of the response in [`MID_SESSION`].
    const MID_SESSION_TOKENS: u64 = 8500 + 5000 + 110_500;
    /// The window in [`MID_SESSION`].
    const MID_SESSION_WINDOW: u64 = 200_000;

    /// A new session on a 1M-token model: no usage yet.
    const BEFORE_FIRST_RESPONSE: &str =
        include_str!("../tests/fixtures/status_line_before_first_response.json");
    /// The window in [`BEFORE_FIRST_RESPONSE`].
    const ONE_MILLION_WINDOW: u64 = 1_000_000;

    /// The input tokens of the usage in
    /// [`absent_or_null_counts_read_as_zero`].
    const INPUT_ONLY_TOKENS: u64 = 7;

    const TRANSCRIPT: &str =
        "/home/user/.claude/projects/-work-a/00000000-0000-4000-8000-000000000001.jsonl";

    #[test]
    fn mid_session_gives_tokens_window_and_transcript() {
        let input = StatusLineInput::parse(MID_SESSION).unwrap();
        assert_eq!(input.context_tokens(), Some(MID_SESSION_TOKENS));
        assert_eq!(input.context_window_size(), Some(MID_SESSION_WINDOW));
        assert_eq!(
            input.transcript_path.as_deref(),
            Some(Path::new(TRANSCRIPT))
        );
    }

    #[test]
    fn no_usage_yet_gives_the_window_only() {
        let input = StatusLineInput::parse(BEFORE_FIRST_RESPONSE).unwrap();
        assert_eq!(input.context_tokens(), None);
        assert_eq!(input.context_window_size(), Some(ONE_MILLION_WINDOW));
    }

    #[test]
    fn zero_usage_after_compact_is_no_usage() {
        let zeros = r#"{"context_window":{"current_usage":{"input_tokens":0,"output_tokens":0,
            "cache_creation_input_tokens":0,"cache_read_input_tokens":0}}}"#;
        assert_eq!(
            StatusLineInput::parse(zeros).unwrap().context_tokens(),
            None
        );
    }

    #[test]
    fn absent_or_null_counts_read_as_zero() {
        for usage in [
            r#"{"input_tokens":7}"#,
            r#"{"input_tokens":7,"cache_creation_input_tokens":null,"cache_read_input_tokens":null}"#,
        ] {
            let input = format!(r#"{{"context_window":{{"current_usage":{usage}}}}}"#);
            let parsed = StatusLineInput::parse(&input).unwrap();
            assert_eq!(parsed.context_tokens(), Some(INPUT_ONLY_TOKENS), "{usage}");
        }
    }

    #[test]
    fn an_older_release_without_context_window_parses() {
        let older = r#"{"session_id":"s","transcript_path":"/t.jsonl","model":{"id":"m"}}"#;
        let input = StatusLineInput::parse(older).unwrap();
        assert_eq!(input.context_tokens(), None);
        assert_eq!(input.context_window_size(), None);
        assert_eq!(
            input.transcript_path.as_deref(),
            Some(Path::new("/t.jsonl"))
        );
    }

    #[test]
    fn malformed_input_is_an_error() {
        assert!(StatusLineInput::parse("not json").is_err());
        assert!(
            StatusLineInput::parse(r#"{"context_window":{"context_window_size":"big"}}"#).is_err()
        );
    }
}
