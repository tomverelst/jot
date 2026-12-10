//! `jot meter`: read the status line's input, and the transcript's tail when
//! the input does not say how full the context is, and measure it.

use std::fs::File;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::{Context, Result};
use jot_claude_hooks::StatusLineInput;
use jot_proto::meter::{self, ContextUse};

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
    Ok(meter::measure(&status, transcript.as_deref()))
}

/// The whole lines in the last `limit` bytes of the file at `path`, or
/// `None` when it does not exist yet, as at the start of a session. A line
/// torn mid-character reads as replacement characters rather than failing.
fn read_tail(path: &Path, limit: u64) -> Result<Option<String>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    let start = file.metadata()?.len().saturating_sub(limit);
    // From the byte before `start`, so that a line starting at `start` is
    // kept: everything up to the first newline is a partial line.
    file.seek(SeekFrom::Start(start.saturating_sub(1)))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let whole_lines = if start == 0 {
        bytes.as_slice()
    } else {
        bytes
            .iter()
            .position(|&byte| byte == b'\n')
            .and_then(|newline| bytes.get(newline + 1..))
            .unwrap_or_default()
    };
    Ok(Some(String::from_utf8_lossy(whole_lines).into_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINES: &str = "first line\nsecond\nthird\n";

    fn tail_of(text: &str, limit: u64) -> Option<String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transcript.jsonl");
        std::fs::write(&path, text).unwrap();
        read_tail(&path, limit).unwrap()
    }

    #[test]
    fn a_tail_holds_whole_lines_only() {
        let third = "third\n".len() as u64;
        let second_and_third = "second\nthird\n".len() as u64;
        assert_eq!(tail_of(LINES, third + 2).as_deref(), Some("third\n"));
        assert_eq!(tail_of(LINES, third).as_deref(), Some("third\n"));
        assert_eq!(
            tail_of(LINES, second_and_third).as_deref(),
            Some("second\nthird\n")
        );
        assert_eq!(tail_of(LINES, 3).as_deref(), Some(""));
    }

    #[test]
    fn a_file_shorter_than_the_limit_is_read_whole() {
        assert_eq!(
            tail_of(LINES, TRANSCRIPT_TAIL_BYTES).as_deref(),
            Some(LINES)
        );
    }

    #[test]
    fn a_missing_file_has_no_tail() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_tail(&dir.path().join("none.jsonl"), 1).unwrap(), None);
    }
}
