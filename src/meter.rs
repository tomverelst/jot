//! `jot meter`: read the status line's input, and the transcript's tail when
//! the input does not say how full the context is, and measure it.

use std::io::Read;

use anyhow::{Context, Result};
use jot_claude_hooks::StatusLineInput;
use jot_proto::meter::{self, ContextUse};

use crate::tail::read_tail;

/// How much of the transcript's end `jot meter` reads. The status line runs
/// after every response and transcripts grow to many megabytes, while the
/// newest response or compaction sits near the end. When a larger tool
/// result follows it, the meter shows nothing rather than read further.
const TRANSCRIPT_TAIL_BYTES: u64 = 256 * 1024;

/// How full the context window is, from the status line input in `input`;
/// `None` when neither it nor the transcript says.
///
/// # Errors
///
/// When the input cannot be read or parsed, or the transcript it names
/// exists but cannot be read.
pub fn read_context_use(mut input: impl Read) -> Result<Option<ContextUse>> {
    let mut payload = String::new();
    input
        .read_to_string(&mut payload)
        .context("reading the status line input")?;
    let status = StatusLineInput::parse(&payload).context("parsing the status line input")?;
    let transcript = match meter::transcript_to_read(&status) {
        Some(path) => read_tail(path, TRANSCRIPT_TAIL_BYTES)
            .with_context(|| format!("reading {}", path.display()))?,
        None => None,
    };
    Ok(meter::measure(
        &status,
        transcript.as_ref().map(|tail| tail.text.as_str()),
    ))
}
