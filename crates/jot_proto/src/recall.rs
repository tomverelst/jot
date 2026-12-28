//! The recall of a brief: the conversation it was written from, as plain
//! text, for the session after `/clear` to search when the brief is not
//! enough.
//!
//! The caller reads the end of the transcript, at most [`TRANSCRIPT_BYTES`],
//! when it applies [`Effect::SaveRecall`](crate::Effect::SaveRecall), and
//! writes what [`text`] makes of it. A recall is an extra: one that cannot be
//! written, listed or deleted never stops a brief from being saved, loaded,
//! listed or dropped, and [`not_saved`], [`not_removed`] and
//! [`Records::recalls_unread`](crate::Records::recalls_unread) tell the user. Where a recall lives and when it goes is described in
//! `record.rs`.

use std::fmt;
use std::path::Path;

use jot_claude_transcript::conversation_text;

/// How much of the transcript's end a recall is made from. Transcripts grow
/// to tens of megabytes, most of it tool results a recall leaves out.
pub const TRANSCRIPT_BYTES: u64 = 64 * 1024 * 1024;

/// The most conversation text a recall holds, the newest; a long session's
/// prompts and replies are well under it.
const TEXT_BYTES: usize = 2 * 1024 * 1024;

/// The recall made from `transcript`, which is only the end of a longer one
/// when `is_tail`; `None` when it holds no conversation.
#[must_use]
pub fn text(transcript: &str, is_tail: bool) -> Option<String> {
    conversation_text(transcript, is_tail, TEXT_BYTES)
}

/// Tells the user that the brief was saved without its recall, and why.
#[must_use]
pub fn not_saved(why: &dyn fmt::Display) -> String {
    format!(
        "jot: the conversation was not copied, so the next session has only the brief to go \
         on: {why:#}"
    )
}

/// Tells the user that the recalls could not be listed, and why. The briefs
/// are not affected.
pub(crate) fn not_listed(why: &str) -> String {
    format!("jot: the recalls could not be read, so no brief comes with one: {why}")
}

/// Tells the user that a recall is still there, and why. What it was removed
/// with is gone all the same.
#[must_use]
pub fn not_removed(why: &dyn fmt::Display) -> String {
    format!("jot: a recall could not be deleted: {why:#}")
}

/// Tells the fresh session where the recall is and how to use it.
pub(crate) fn pointer(path: &Path) -> String {
    format!(
        "The conversation behind the brief is in {path}: the user's prompts, the replies and \
         the names of the tools used, but no tool output. When the brief is not enough, search \
         that file, for example with `grep`, and do not read it whole. Write its full path out in \
         each command: with a shell variable or another spelling of the path, Claude Code may ask \
         the user first.",
        path = path.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROMPT: &str =
        r#"{"type":"user","origin":{"kind":"human"},"message":{"content":"Fix the parser"}}"#;

    #[test]
    fn a_transcript_without_a_conversation_makes_no_recall() {
        assert_eq!(text("", false), None);
        assert_eq!(
            text(PROMPT, false).as_deref(),
            Some("=== user ===\nFix the parser\n")
        );
    }

    #[test]
    fn a_recall_holds_the_newest_text_up_to_the_limit() {
        let lines = TEXT_BYTES / "Fix the parser".len();
        let recall = text(&format!("{PROMPT}\n").repeat(lines), false).unwrap();
        let (notice, conversation) = recall.split_once("\n\n").unwrap();
        assert!(notice.contains("left out"), "{notice}");
        assert!(conversation.len() <= TEXT_BYTES);
        assert!(conversation.len() > TEXT_BYTES - PROMPT.len());
    }
}
