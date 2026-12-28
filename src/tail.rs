//! The end of a file: transcripts grow to tens of megabytes, and what
//! `jot` needs is near the end.

use std::fs::File;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::Result;

/// The last whole lines of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tail {
    /// The lines.
    pub text: String,
    /// Whether the file has more before them.
    pub is_cut: bool,
}

/// The last `limit` bytes of the file at `path` as it was when opened, from
/// the first line that starts in them, or `None` when it does not exist
/// yet, as at the start of a session. The last line may be half-written,
/// which the transcript parser skips; a line torn mid-character reads as
/// replacement characters rather than failing.
pub fn read_tail(path: &Path, limit: u64) -> Result<Option<Tail>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    let len = file.metadata()?.len();
    let start = len.saturating_sub(limit);
    // From the byte before `start`, so that a line starting at `start` is
    // kept: everything up to the first newline is a partial line.
    let from = start.saturating_sub(1);
    file.seek(SeekFrom::Start(from))?;
    // Up to the length measured above: what Claude Code appends meanwhile
    // is left for the next run.
    let mut bytes = Vec::new();
    file.take(len - from).read_to_end(&mut bytes)?;
    let whole_lines = if start == 0 {
        bytes.as_slice()
    } else {
        bytes
            .iter()
            .position(|&byte| byte == b'\n')
            .and_then(|newline| bytes.get(newline + 1..))
            .unwrap_or_default()
    };
    Ok(Some(Tail {
        text: String::from_utf8_lossy(whole_lines).into_owned(),
        is_cut: start > 0,
    }))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use tempfile::TempDir;

    use super::*;

    const FIRST: &str = "first line\n";
    const SECOND: &str = "second\n";
    const THIRD: &str = "third\n";

    /// More than any file here holds.
    const NO_LIMIT: u64 = 1024;

    /// A limit that ends inside [`THIRD`], before its newline.
    const INSIDE_THIRD: u64 = 3;

    /// Bytes that are not UTF-8.
    const NOT_UTF8: &[u8] = &[0xff, 0xfe];

    /// A temporary transcript holding `bytes`, and the folder that holds it.
    fn transcript(bytes: &[u8]) -> (TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transcript.jsonl");
        std::fs::write(&path, bytes).unwrap();
        (dir, path)
    }

    /// The text of the file's tail.
    fn text(path: &Path, limit: u64) -> Option<String> {
        read_tail(path, limit).unwrap().map(|tail| tail.text)
    }

    fn len(text: &str) -> u64 {
        u64::try_from(text.len()).unwrap()
    }

    #[test]
    fn a_tail_holds_whole_lines_only() {
        let lines = format!("{FIRST}{SECOND}{THIRD}");
        let (_dir, path) = transcript(lines.as_bytes());
        let tail = |limit| text(&path, limit);
        assert_eq!(
            tail(len(THIRD) + 2).as_deref(),
            Some(THIRD),
            "a partial line is dropped"
        );
        assert_eq!(
            tail(len(THIRD)).as_deref(),
            Some(THIRD),
            "a line starting at the limit is kept"
        );
        assert_eq!(
            tail(len(SECOND) + len(THIRD)).as_deref(),
            Some(format!("{SECOND}{THIRD}").as_str())
        );
        assert_eq!(tail(INSIDE_THIRD).as_deref(), Some(""));
        assert_eq!(tail(NO_LIMIT), Some(lines), "a short file is read whole");
    }

    #[test]
    fn a_tail_says_whether_it_is_cut() {
        let (_dir, path) = transcript(THIRD.as_bytes());
        let is_cut = |limit| read_tail(&path, limit).unwrap().unwrap().is_cut;
        assert!(!is_cut(len(THIRD)));
        assert!(is_cut(len(THIRD) - 1));
    }

    #[test]
    fn an_empty_file_has_an_empty_tail() {
        let (_dir, path) = transcript(b"");
        assert_eq!(text(&path, NO_LIMIT).as_deref(), Some(""));
    }

    #[test]
    fn bytes_that_are_not_utf8_do_not_fail_the_read() {
        let bytes = [FIRST.as_bytes(), NOT_UTF8, b"\n", THIRD.as_bytes()].concat();
        let (_dir, path) = transcript(&bytes);
        let tail = text(&path, NO_LIMIT).unwrap();
        assert!(tail.starts_with(FIRST), "{tail:?}");
        let replaced = char::REPLACEMENT_CHARACTER
            .to_string()
            .repeat(NOT_UTF8.len());
        assert!(tail.ends_with(&format!("{replaced}\n{THIRD}")), "{tail:?}");
    }

    #[test]
    fn a_missing_file_has_no_tail() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("none.jsonl");
        assert_eq!(read_tail(&missing, NO_LIMIT).unwrap(), None);
    }
}
