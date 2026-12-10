//! `jot meter`: read the status line's input, and the transcript when the
//! input does not say how full the context is, and measure it.

use std::fs;
use std::io::{ErrorKind, Read};
use std::path::Path;

use anyhow::{Context, Result};
use jot_claude_hooks::StatusLineInput;
use jot_proto::meter::{self, ContextUse};

/// How full the context window is, from the status line input in `input`.
///
/// # Errors
///
/// When the input cannot be read or parsed, or the transcript it names
/// exists but cannot be read.
pub fn read_context_use(mut input: impl Read) -> Result<ContextUse> {
    let mut payload = String::new();
    input
        .read_to_string(&mut payload)
        .context("reading the status line input")?;
    let status = StatusLineInput::parse(&payload).context("parsing the status line input")?;
    let transcript = match meter::transcript_to_read(&status) {
        Some(path) => read_transcript(path)?,
        None => None,
    };
    Ok(meter::measure(&status, transcript.as_deref()))
}

/// The transcript's text, or `None` when it does not exist yet, as at the
/// start of a session. A line torn mid-character reads as replacement
/// characters rather than failing the whole read.
fn read_transcript(path: &Path) -> Result<Option<String>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err).with_context(|| format!("reading {}", path.display())),
    }
}
