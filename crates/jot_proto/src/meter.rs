//! `jot meter`: how full the context window is, for the status line.
//!
//! The status line's input says it directly, except before the first API
//! response and right after `/compact`, when it holds no usage; then the
//! transcript does. The caller reads the input, asks [`transcript_to_read`]
//! whether to read the transcript too, and passes both to [`measure`].

use std::path::Path;

use jot_claude_hooks::StatusLineInput;

/// The window assumed when the input does not give one, as in Claude Code
/// releases before `context_window`: every current model has at least this
/// many tokens. A 1M-token session past it shows a full bar over 100%.
pub const DEFAULT_CONTEXT_WINDOW: u64 = 200_000;

/// How full the context window is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextUse {
    /// Tokens in the context.
    pub tokens: u64,
    /// The context window's size in tokens; never zero.
    pub window: u64,
}

impl ContextUse {
    /// [`Self::tokens`] as a whole percentage of [`Self::window`], rounded
    /// down like [`Self::filled`], so both read full only at 100%; over 100
    /// when the context overflows the window assumed.
    #[must_use]
    pub fn percent(&self) -> u64 {
        self.share_of(100)
    }

    /// How many of `cells` a bar fills, rounded down so that the bar is full
    /// only at 100%, and at most `cells`.
    #[must_use]
    pub fn filled(&self, cells: u64) -> u64 {
        self.share_of(cells).min(cells)
    }

    /// `whole * tokens / window`, rounded down.
    fn share_of(&self, whole: u64) -> u64 {
        let window = u128::from(self.window.max(1));
        let share = u128::from(self.tokens) * u128::from(whole) / window;
        u64::try_from(share).unwrap_or(u64::MAX)
    }
}

/// The transcript to read, when `input` does not say how full the context is.
#[must_use]
pub fn transcript_to_read(input: &StatusLineInput) -> Option<&Path> {
    match input.context_tokens() {
        Some(_) => None,
        None => input.transcript_path.as_deref(),
    }
}

/// How full the context window is: from `input`, else from `transcript` (the
/// text of [`transcript_to_read`], or its tail). `None` when neither says,
/// as in a fresh session. The window is the input's, else
/// [`DEFAULT_CONTEXT_WINDOW`].
#[must_use]
pub fn measure(input: &StatusLineInput, transcript: Option<&str>) -> Option<ContextUse> {
    let tokens = input
        .context_tokens()
        .or_else(|| transcript.and_then(jot_claude_transcript::latest_context_tokens))?;
    let window = input
        .context_window_size()
        .filter(|&size| size > 0)
        .unwrap_or(DEFAULT_CONTEXT_WINDOW);
    Some(ContextUse { tokens, window })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use jot_claude_hooks::{ContextWindow, CurrentUsage};

    use super::*;

    const TRANSCRIPT_PATH: &str = "/projects/-work-a/session.jsonl";
    /// Tokens the status line input reports.
    const INPUT_TOKENS: u64 = 124_000;
    /// Tokens the transcript's newest response sent.
    const TRANSCRIPT_TOKENS: u64 = 5_305;
    /// A transcript whose newest response sent [`TRANSCRIPT_TOKENS`].
    const TRANSCRIPT: &str = r#"{"type":"assistant","message":{"usage":{"input_tokens":5,"cache_creation_input_tokens":1200,"cache_read_input_tokens":4100}}}"#;
    const ONE_MILLION: u64 = 1_000_000;

    fn input(tokens: Option<u64>, window: Option<u64>) -> StatusLineInput {
        StatusLineInput {
            transcript_path: Some(PathBuf::from(TRANSCRIPT_PATH)),
            context_window: Some(ContextWindow {
                context_window_size: window,
                current_usage: tokens.map(|tokens| CurrentUsage {
                    cache_read_input_tokens: tokens,
                    ..CurrentUsage::default()
                }),
            }),
        }
    }

    #[test]
    fn the_inputs_usage_wins_and_needs_no_transcript() {
        let input = input(Some(INPUT_TOKENS), Some(ONE_MILLION));
        assert_eq!(transcript_to_read(&input), None);
        assert_eq!(
            measure(&input, Some(TRANSCRIPT)),
            Some(ContextUse {
                tokens: INPUT_TOKENS,
                window: ONE_MILLION
            })
        );
    }

    #[test]
    fn without_usage_the_transcript_tells() {
        let input = input(None, Some(ONE_MILLION));
        assert_eq!(transcript_to_read(&input), Some(Path::new(TRANSCRIPT_PATH)));
        assert_eq!(
            measure(&input, Some(TRANSCRIPT)),
            Some(ContextUse {
                tokens: TRANSCRIPT_TOKENS,
                window: ONE_MILLION
            })
        );
    }

    #[test]
    fn without_either_nothing_is_known() {
        let older = StatusLineInput::default();
        assert_eq!(transcript_to_read(&older), None);
        assert_eq!(measure(&older, None), None);
        let fresh = input(None, Some(ONE_MILLION));
        assert_eq!(measure(&fresh, Some("")), None);
    }

    #[test]
    fn without_a_window_the_default_is_assumed() {
        for window in [None, Some(0)] {
            assert_eq!(
                measure(&input(Some(INPUT_TOKENS), window), None),
                Some(ContextUse {
                    tokens: INPUT_TOKENS,
                    window: DEFAULT_CONTEXT_WINDOW
                })
            );
        }
    }

    /// Cells in a bar, as `jot meter` draws it.
    const CELLS: u64 = 10;

    /// 62% of the default window: 6.2 cells.
    const SIXTY_TWO_PERCENT: u64 = DEFAULT_CONTEXT_WINDOW * 62 / 100;

    /// 69.9% of the default window: 6.99 cells, which round down.
    const NEARLY_SEVEN_CELLS: u64 = DEFAULT_CONTEXT_WINDOW * 699 / 1000;

    /// 99.5% of the default window: 99% and a bar one cell short of full.
    const NINETY_NINE_AND_A_HALF_PERCENT: u64 = DEFAULT_CONTEXT_WINDOW * 995 / 1000;

    /// Half again as large as the default window.
    const ONE_AND_A_HALF_WINDOWS: u64 = DEFAULT_CONTEXT_WINDOW * 3 / 2;

    #[test]
    fn percent_and_bar_round_down() {
        let at = |tokens| ContextUse {
            tokens,
            window: DEFAULT_CONTEXT_WINDOW,
        };
        assert_eq!(at(0).percent(), 0);
        assert_eq!(at(SIXTY_TWO_PERCENT).percent(), 62);
        assert_eq!(at(SIXTY_TWO_PERCENT).filled(CELLS), 6);
        assert_eq!(at(NEARLY_SEVEN_CELLS).percent(), 69);
        assert_eq!(at(NEARLY_SEVEN_CELLS).filled(CELLS), 6);
        let nearly_full = at(NINETY_NINE_AND_A_HALF_PERCENT);
        assert_eq!(nearly_full.percent(), 99);
        assert_eq!(nearly_full.filled(CELLS), CELLS - 1);
        assert_eq!(at(DEFAULT_CONTEXT_WINDOW).percent(), 100);
        assert_eq!(at(DEFAULT_CONTEXT_WINDOW).filled(CELLS), CELLS);
    }

    #[test]
    fn an_overflowing_context_fills_the_bar_and_passes_100_percent() {
        let over = ContextUse {
            tokens: ONE_AND_A_HALF_WINDOWS,
            window: DEFAULT_CONTEXT_WINDOW,
        };
        assert_eq!(over.percent(), 150);
        assert_eq!(over.filled(CELLS), CELLS);
        let absurd = ContextUse {
            tokens: u64::MAX,
            window: 1,
        };
        assert_eq!(absurd.percent(), u64::MAX);
    }
}
