//! `jot meter` through the binary, as Claude Code runs a `statusLine`
//! command: the status line input on stdin, one line on stdout, and exit 0
//! whatever happens. `HOME` and `JOT_DIR` point at a temporary folder, so the
//! real home is never touched.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

/// Mid-session: 124k of a 200k window in use.
const MID_SESSION: &str =
    include_str!("../crates/jot_claude_hooks/tests/fixtures/status_line.json");

/// A new 1M-token session with no usage yet.
const BEFORE_FIRST_RESPONSE: &str = include_str!(
    "../crates/jot_claude_hooks/tests/fixtures/status_line_before_first_response.json"
);

/// A transcript whose newest response sent about 5k tokens.
const TRANSCRIPT: &str =
    include_str!("../crates/jot_claude_transcript/tests/fixtures/session.jsonl");

/// What `jot meter` prints when nothing says how full the context is.
const PLACEHOLDER: &str = "░░░░░░░░░░ --\n";

/// What `jot meter` prints for [`MID_SESSION`].
const MID_SESSION_LINE: &str = "\x1b[33m██████░░░░\x1b[0m 62% 124k/200k\n";

/// What `jot meter` prints for [`MID_SESSION`] under `NO_COLOR`.
const MID_SESSION_PLAIN: &str = "██████░░░░ 62% 124k/200k\n";

/// What `jot meter` prints for [`TRANSCRIPT`] in the 1M window of
/// [`BEFORE_FIRST_RESPONSE`].
const TRANSCRIPT_LINE: &str = "\x1b[32m░░░░░░░░░░\x1b[0m 0% 5k/1M\n";

/// More than the meter reads of a transcript's end.
const PAST_THE_TAIL: usize = 512 * 1024;

/// Bytes that are not UTF-8.
const NOT_UTF8: &[u8] = &[0xff, 0xfe];

/// Run `jot meter` on `stdin`, with `NO_COLOR` set to `no_color` or unset.
fn meter(home: &Path, stdin: &str, no_color: Option<&str>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_jot"));
    command
        .arg("meter")
        .env("HOME", home)
        .env("JOT_DIR", home.join("jot"))
        .env_remove("NO_COLOR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(value) = no_color {
        command.env("NO_COLOR", value);
    }
    let mut child = command.spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

/// [`BEFORE_FIRST_RESPONSE`], naming `transcript`.
fn without_usage(transcript: &Path) -> String {
    let mut input: Value = serde_json::from_str(BEFORE_FIRST_RESPONSE).unwrap();
    input["transcript_path"] = json!(transcript);
    input.to_string()
}

/// A long line of a type the meter skips.
fn filler() -> String {
    format!(
        "{{\"type\":\"attachment\",\"padding\":\"{}\"}}\n",
        "x".repeat(PAST_THE_TAIL)
    )
}

#[test]
fn meter_shows_the_inputs_usage() {
    let home = tempfile::tempdir().unwrap();
    let output = meter(home.path(), MID_SESSION, None);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout), MID_SESSION_LINE);
    assert!(output.stderr.is_empty(), "{output:?}");
}

#[test]
fn meter_under_no_color_prints_no_escape_codes() {
    let home = tempfile::tempdir().unwrap();
    let plain = meter(home.path(), MID_SESSION, Some("1"));
    assert!(plain.status.success(), "{plain:?}");
    assert_eq!(String::from_utf8_lossy(&plain.stdout), MID_SESSION_PLAIN);
    let empty = meter(home.path(), MID_SESSION, Some(""));
    assert_eq!(
        String::from_utf8_lossy(&empty.stdout),
        MID_SESSION_LINE,
        "an empty NO_COLOR leaves colour on"
    );
}

#[test]
fn meter_without_usage_reads_the_transcript() {
    let home = tempfile::tempdir().unwrap();
    let transcript = home.path().join("session.jsonl");
    std::fs::write(&transcript, TRANSCRIPT).unwrap();
    let output = meter(home.path(), &without_usage(&transcript), None);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout), TRANSCRIPT_LINE);
    assert!(output.stderr.is_empty(), "{output:?}");
}

#[test]
fn meter_reads_a_transcript_with_bytes_that_are_not_utf8() {
    let home = tempfile::tempdir().unwrap();
    let transcript = home.path().join("session.jsonl");
    std::fs::write(
        &transcript,
        [NOT_UTF8, b"\n", TRANSCRIPT.as_bytes()].concat(),
    )
    .unwrap();
    let output = meter(home.path(), &without_usage(&transcript), None);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout), TRANSCRIPT_LINE);
}

#[test]
fn meter_on_a_missing_or_empty_transcript_is_the_placeholder() {
    let home = tempfile::tempdir().unwrap();
    let missing = home.path().join("not-yet.jsonl");
    let empty = home.path().join("empty.jsonl");
    std::fs::write(&empty, "").unwrap();
    for transcript in [missing, empty] {
        let output = meter(home.path(), &without_usage(&transcript), None);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(String::from_utf8_lossy(&output.stdout), PLACEHOLDER);
        assert!(output.stderr.is_empty(), "{output:?}");
    }
}

#[test]
fn meter_reads_only_the_transcripts_tail() {
    let home = tempfile::tempdir().unwrap();
    let transcript = home.path().join("session.jsonl");

    std::fs::write(&transcript, format!("{}{TRANSCRIPT}", filler())).unwrap();
    let output = meter(home.path(), &without_usage(&transcript), None);
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        TRANSCRIPT_LINE,
        "a long history before the newest response is skipped"
    );

    std::fs::write(&transcript, format!("{TRANSCRIPT}\n{}", filler())).unwrap();
    let output = meter(home.path(), &without_usage(&transcript), None);
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        PLACEHOLDER,
        "a response further back than the tail is not looked for"
    );
}

#[test]
fn meter_with_stdout_and_stderr_closed_still_exits_0() {
    let home = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_jot"))
        .arg("meter")
        .env("HOME", home.path())
        .env("JOT_DIR", home.path().join("jot"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Close both read ends before the meter, still waiting on stdin, writes.
    drop(child.stdout.take());
    drop(child.stderr.take());
    child
        .stdin
        .take()
        .unwrap()
        .write_all(MID_SESSION.as_bytes())
        .unwrap();
    let status = child.wait().unwrap();
    assert!(status.success(), "{status:?}");
}

#[test]
fn meter_on_bad_input_prints_nothing_and_exits_0() {
    let home = tempfile::tempdir().unwrap();
    let unreadable = home.path().to_owned();
    for (stdin, reason) in [
        ("not json".to_owned(), "parsing the status line input"),
        (without_usage(&unreadable), "reading "),
    ] {
        let output = meter(home.path(), &stdin, None);
        assert!(output.status.success(), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.starts_with("jot meter: "), "{stderr}");
        assert!(stderr.contains(reason), "{stderr}");
    }
}
