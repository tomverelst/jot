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

/// More than the meter reads of a transcript's end.
const PAST_THE_TAIL: usize = 512 * 1024;

const GREEN: &str = "\x1b[32m";
const YELLOW: &str = "\x1b[33m";
const RESET: &str = "\x1b[0m";

fn meter(home: &Path, stdin: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_jot"))
        .arg("meter")
        .env("HOME", home)
        .env("JOT_DIR", home.join("jot"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

/// The line `jot meter` prints, after checking it exited 0 without a word
/// on stderr.
fn meter_line(home: &Path, stdin: &str) -> String {
    let output = meter(home, stdin);
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

/// [`BEFORE_FIRST_RESPONSE`], naming `transcript`.
fn without_usage(transcript: &Path) -> String {
    let mut input: Value = serde_json::from_str(BEFORE_FIRST_RESPONSE).unwrap();
    input["transcript_path"] = json!(transcript);
    input.to_string()
}

#[test]
fn meter_shows_the_inputs_usage() {
    let home = tempfile::tempdir().unwrap();
    assert_eq!(
        meter_line(home.path(), MID_SESSION),
        format!("{YELLOW}██████░░░░{RESET} 62% 124k/200k\n")
    );
}

#[test]
fn meter_without_usage_reads_the_transcript() {
    let home = tempfile::tempdir().unwrap();
    let transcript = home.path().join("session.jsonl");
    std::fs::write(&transcript, TRANSCRIPT).unwrap();
    assert_eq!(
        meter_line(home.path(), &without_usage(&transcript)),
        format!("{GREEN}░░░░░░░░░░{RESET} 1% 5k/1M\n")
    );
}

#[test]
fn meter_before_the_transcript_exists_is_the_placeholder() {
    let home = tempfile::tempdir().unwrap();
    let missing = home.path().join("not-yet.jsonl");
    assert_eq!(
        meter_line(home.path(), &without_usage(&missing)),
        PLACEHOLDER
    );
}

#[test]
fn meter_reads_only_the_transcripts_tail() {
    let home = tempfile::tempdir().unwrap();
    let transcript = home.path().join("session.jsonl");
    let filler = format!(
        "{{\"type\":\"attachment\",\"padding\":\"{}\"}}\n",
        "x".repeat(PAST_THE_TAIL)
    );

    std::fs::write(&transcript, format!("{filler}{TRANSCRIPT}")).unwrap();
    assert_eq!(
        meter_line(home.path(), &without_usage(&transcript)),
        format!("{GREEN}░░░░░░░░░░{RESET} 1% 5k/1M\n"),
        "a long history before the newest response is skipped"
    );

    std::fs::write(&transcript, format!("{TRANSCRIPT}\n{filler}")).unwrap();
    assert_eq!(
        meter_line(home.path(), &without_usage(&transcript)),
        PLACEHOLDER,
        "a response further back than the tail is not looked for"
    );
}

#[test]
fn meter_on_bad_input_prints_nothing_and_exits_0() {
    let home = tempfile::tempdir().unwrap();
    let unreadable = home.path().to_owned();
    for (stdin, reason) in [
        ("not json".to_owned(), "parsing the status line input"),
        (without_usage(&unreadable), "reading "),
    ] {
        let output = meter(home.path(), &stdin);
        assert!(output.status.success(), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.starts_with("jot meter: "), "{stderr}");
        assert!(stderr.contains(reason), "{stderr}");
    }
}
