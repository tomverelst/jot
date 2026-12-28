//! The core loop through the driver: captured hook payloads fed to [`Jot`]
//! over a store in a temporary folder, at a fixed time.

use std::fs::{self, File};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use jot::{ClaudeProcess, Clock, Jot, run_hook};
use jot_claude_hooks::{Decision, Event, Output};
use jot_proto::{Level, StartTime, Waiting};
use jot_store::Store;
use serde_json::{Value, json};

const EXPANSION_MID_WITH_NOTE: &str = include_str!(
    "../crates/jot_claude_hooks/tests/fixtures/user_prompt_expansion_mid_with_note.json"
);
const EXPANSION_DROP: &str =
    include_str!("../crates/jot_claude_hooks/tests/fixtures/user_prompt_expansion_drop.json");
const STOP: &str = include_str!("../crates/jot_claude_hooks/tests/fixtures/stop.json");
const SESSION_START_CLEAR: &str =
    include_str!("../crates/jot_claude_hooks/tests/fixtures/session_start_clear.json");

/// The `cwd` in every fixture.
const FIXTURE_CWD: &str = "/home/user/project";
/// The `last_assistant_message` of the stop fixture.
const FIXTURE_BRIEF_TEXT: &str = "BRIEF mid keep the exact error";
const PID: u32 = 4242;
const OTHER_PID: u32 = 4343;
/// The Claude Code process the hooks run for.
const CLAUDE: ClaudeProcess = ClaudeProcess {
    pid: PID,
    started: Some(StartTime::new(1_700_000_000_000_000)),
};
/// Another Claude Code process, running alongside `CLAUDE`.
const OTHER_CLAUDE: ClaudeProcess = ClaudeProcess {
    pid: OTHER_PID,
    started: Some(StartTime::new(1_700_000_100_000_000)),
};
/// A Claude Code process that got `CLAUDE`'s pid after `CLAUDE` exited.
const LATER_CLAUDE: ClaudeProcess = ClaudeProcess {
    pid: PID,
    started: Some(StartTime::new(1_700_000_200_000_000)),
};
/// `CLAUDE`, when its start time could not be read.
const CLAUDE_START_UNKNOWN: ClaudeProcess = ClaudeProcess {
    pid: PID,
    started: None,
};
const NOW: u64 = 1_800_000_000;
const MINUTE: u64 = 60;

fn event(payload: &str) -> Event {
    Event::parse(payload).unwrap()
}

/// The fixture with one top-level field replaced, or removed for `null`.
fn with(payload: &str, field: &str, value: Value) -> String {
    let mut payload: Value = serde_json::from_str(payload).unwrap();
    if value.is_null() {
        payload.as_object_mut().unwrap().remove(field);
    } else {
        payload[field] = value;
    }
    payload.to_string()
}

fn context(output: &Output) -> &str {
    &output
        .hook_specific_output
        .as_ref()
        .unwrap()
        .additional_context
}

/// Run `/jot` and its `Stop` in the `claude` process; returns the saved
/// brief's id.
fn jot_and_stop(jot: &Jot, claude: ClaudeProcess) -> String {
    jot.hook(claude, event(EXPANSION_MID_WITH_NOTE)).unwrap();
    jot.hook(claude, event(STOP)).unwrap();
    let listing = jot.list(Path::new(FIXTURE_CWD)).unwrap();
    listing.briefs.first().unwrap().brief.id.to_string()
}

#[test]
fn full_loop_saves_the_jot_turn_and_loads_it_after_clear() {
    let dir = tempfile::tempdir().unwrap();
    let jot = Jot::new(Store::new(dir.path()), Clock::Fixed(NOW));

    let expansion = jot.hook(CLAUDE, event(EXPANSION_MID_WITH_NOTE)).unwrap();
    assert!(context(expansion.as_ref().unwrap()).contains("keep the exact error"));

    let saved = jot.hook(CLAUDE, event(STOP)).unwrap().unwrap();
    assert!(saved.system_message.unwrap().contains("saved brief"));
    let listing = jot.list(Path::new(FIXTURE_CWD)).unwrap();
    let [listed] = listing.briefs.as_slice() else {
        panic!("expected one brief, got {listing:?}");
    };
    assert!(listed.waiting);
    assert_eq!(listed.brief.text, FIXTURE_BRIEF_TEXT);
    assert_eq!(listed.brief.level, Level::Mid);
    assert_eq!(listed.brief.pid, PID);
    assert_eq!(jot.show(listed.brief.id.as_str()).unwrap(), listed.brief);

    let loaded = jot
        .hook(CLAUDE, event(SESSION_START_CLEAR))
        .unwrap()
        .unwrap();
    let context = context(&loaded);
    assert!(context.contains(listed.brief.id.as_str()), "{context}");
    assert!(context.ends_with(FIXTURE_BRIEF_TEXT), "{context}");

    assert_eq!(
        jot.hook(CLAUDE, event(SESSION_START_CLEAR)).unwrap(),
        None,
        "a second /clear is a normal clear"
    );
    let listing = jot.list(Path::new(FIXTURE_CWD)).unwrap();
    assert!(
        !listing.briefs.first().unwrap().waiting,
        "the brief stays, no longer waiting"
    );
}

#[test]
fn clear_in_another_claude_process_loads_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let jot = Jot::new(Store::new(dir.path()), Clock::Fixed(NOW));
    jot_and_stop(&jot, CLAUDE);
    assert_eq!(
        jot.hook(OTHER_CLAUDE, event(SESSION_START_CLEAR)).unwrap(),
        None
    );
    assert!(
        jot.hook(CLAUDE, event(SESSION_START_CLEAR))
            .unwrap()
            .is_some()
    );
}

#[test]
fn clear_in_a_later_process_with_the_same_pid_loads_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let jot = Jot::new(Store::new(dir.path()), Clock::Fixed(NOW));
    jot_and_stop(&jot, CLAUDE);
    assert_eq!(
        jot.hook(LATER_CLAUDE, event(SESSION_START_CLEAR)).unwrap(),
        None
    );
    assert_eq!(
        Store::new(dir.path()).list::<Waiting>().unwrap(),
        [],
        "the earlier process's pointer is gone"
    );
}

#[test]
fn without_a_start_time_the_brief_is_saved_but_never_loaded() {
    let dir = tempfile::tempdir().unwrap();
    let jot = Jot::new(Store::new(dir.path()), Clock::Fixed(NOW));
    jot.hook(CLAUDE_START_UNKNOWN, event(EXPANSION_MID_WITH_NOTE))
        .unwrap();
    let saved = jot
        .hook(CLAUDE_START_UNKNOWN, event(STOP))
        .unwrap()
        .unwrap();
    let message = saved.system_message.unwrap();
    assert!(message.contains("but /clear will not load it"), "{message}");
    assert_eq!(Store::new(dir.path()).list::<Waiting>().unwrap(), []);
    let listing = jot.list(Path::new(FIXTURE_CWD)).unwrap();
    assert_eq!(listing.briefs.len(), 1, "the brief is kept");
    assert_eq!(
        jot.hook(CLAUDE_START_UNKNOWN, event(SESSION_START_CLEAR))
            .unwrap(),
        None
    );
}

/// A pointer written before pointers held a start time reads as absent, and
/// the `/clear` prunes it; the brief stays for `/jot load <id>`.
#[test]
fn a_pointer_from_before_start_times_is_pruned_unloaded() {
    let dir = tempfile::tempdir().unwrap();
    let jot = Jot::new(Store::new(dir.path()), Clock::Fixed(NOW));
    let id = jot_and_stop(&jot, CLAUDE);
    let pointer = dir.path().join("waiting").join(format!("{PID}.json"));
    let before_start_times = json!({ "id": id, "created": NOW });
    fs::write(&pointer, before_start_times.to_string()).unwrap();

    assert_eq!(jot.hook(CLAUDE, event(SESSION_START_CLEAR)).unwrap(), None);
    assert!(!pointer.exists(), "the /clear prunes it");
    assert_eq!(jot.show(&id).unwrap().id.as_str(), id);
}

#[test]
fn stop_without_a_jot_turn_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let jot = Jot::new(Store::new(dir.path()), Clock::Fixed(NOW));
    assert_eq!(jot.hook(CLAUDE, event(STOP)).unwrap(), None);
    assert!(!dir.path().join("briefs").exists());
}

#[test]
fn an_interrupted_jot_turn_is_forgotten() {
    let dir = tempfile::tempdir().unwrap();
    let jot = Jot::new(Store::new(dir.path()), Clock::Fixed(NOW));
    jot.hook(CLAUDE, event(EXPANSION_MID_WITH_NOTE)).unwrap();
    let later = with(STOP, "prompt_id", json!("another-prompt"));
    assert_eq!(jot.hook(CLAUDE, event(&later)).unwrap(), None);
    assert_eq!(
        jot.hook(CLAUDE, event(STOP)).unwrap(),
        None,
        "the interrupted /jot turn is gone"
    );
    assert_eq!(jot.list(Path::new(FIXTURE_CWD)).unwrap().briefs, []);
}

#[test]
fn jot_without_a_prompt_id_never_saves() {
    let dir = tempfile::tempdir().unwrap();
    let jot = Jot::new(Store::new(dir.path()), Clock::Fixed(NOW));
    let expansion = with(EXPANSION_MID_WITH_NOTE, "prompt_id", Value::Null);
    let warned = jot.hook(CLAUDE, event(&expansion)).unwrap().unwrap();
    assert!(warned.system_message.is_some());
    assert_eq!(jot.hook(CLAUDE, event(STOP)).unwrap(), None);
    assert_eq!(jot.list(Path::new(FIXTURE_CWD)).unwrap().briefs, []);
}

#[test]
fn drop_blocks_and_discards_the_waiting_brief() {
    let dir = tempfile::tempdir().unwrap();
    let jot = Jot::new(Store::new(dir.path()), Clock::Fixed(NOW));
    let id = jot_and_stop(&jot, CLAUDE);

    let dropped = jot.hook(CLAUDE, event(EXPANSION_DROP)).unwrap().unwrap();
    assert_eq!(dropped.decision, Some(Decision::Block));
    assert_eq!(
        dropped.reason,
        Some(format!(
            "jot: dropped brief {id}; the next /clear is a normal clear."
        ))
    );
    assert!(jot.show(&id).is_err());
    assert_eq!(jot.hook(CLAUDE, event(SESSION_START_CLEAR)).unwrap(), None);
}

#[test]
fn cli_drop_removes_the_waiting_pointer_to_the_brief() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    let jot = Jot::new(Store::new(dir.path()), Clock::Fixed(NOW));
    let id = jot_and_stop(&jot, CLAUDE);
    assert_eq!(
        store.list::<Waiting>().unwrap().len(),
        1,
        "the stop points at it"
    );

    jot.discard(&id).unwrap();
    assert_eq!(store.list::<Waiting>().unwrap(), []);
}

#[test]
fn load_makes_an_older_brief_the_waiting_one() {
    let dir = tempfile::tempdir().unwrap();
    let earlier = Jot::new(Store::new(dir.path()), Clock::Fixed(NOW - MINUTE));
    let older = jot_and_stop(&earlier, OTHER_CLAUDE);
    let jot = Jot::new(Store::new(dir.path()), Clock::Fixed(NOW));
    let load = with(
        EXPANSION_DROP,
        "command_args",
        json!(format!("load {older}")),
    );

    let output = jot.hook(CLAUDE, event(&load)).unwrap().unwrap();
    assert_eq!(output.decision, Some(Decision::Block));
    assert!(output.reason.unwrap().contains(&older));

    let loaded = jot
        .hook(CLAUDE, event(SESSION_START_CLEAR))
        .unwrap()
        .unwrap();
    let context = context(&loaded);
    assert!(context.contains(&older), "{context}");
}

#[test]
fn load_of_a_malformed_id_blocks_with_the_reason() {
    let dir = tempfile::tempdir().unwrap();
    let jot = Jot::new(Store::new(dir.path()), Clock::Fixed(NOW));
    let load = with(EXPANSION_DROP, "command_args", json!("load ../etc"));
    let output = jot.hook(CLAUDE, event(&load)).unwrap().unwrap();
    assert_eq!(output.decision, Some(Decision::Block));
    let reason = output.reason.unwrap();
    assert!(reason.contains("is not a brief id"), "{reason}");
}

#[test]
fn other_commands_write_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let jot = Jot::new(Store::new(dir.path()), Clock::Fixed(NOW));
    let other = with(EXPANSION_MID_WITH_NOTE, "command_name", json!("review"));
    assert_eq!(jot.hook(CLAUDE, event(&other)).unwrap(), None);
    assert!(!dir.path().join("pending").exists());
}

#[test]
fn unknown_events_never_build_a_jot() {
    let payload = r#"{"hook_event_name":"PreToolUse","tool_name":"Bash"}"#;
    assert_eq!(
        run_hook(payload.as_bytes(), CLAUDE, || unreachable!()),
        None
    );
}

#[test]
fn malformed_payload_becomes_a_system_message() {
    let output = run_hook("not json".as_bytes(), CLAUDE, || unreachable!()).unwrap();
    let message = output.system_message.unwrap();
    assert!(
        message.starts_with("jot: parsing the hook payload"),
        "{message}"
    );
}

#[test]
fn a_jot_that_cannot_be_built_becomes_a_system_message() {
    let output = run_hook(STOP.as_bytes(), CLAUDE, || anyhow::bail!("no store")).unwrap();
    assert_eq!(output.system_message.as_deref(), Some("jot: no store"));
}

#[test]
fn show_and_drop_of_an_unknown_brief_fail() {
    let dir = tempfile::tempdir().unwrap();
    let jot = Jot::new(Store::new(dir.path()), Clock::Fixed(NOW));
    let id = jot_and_stop(&jot, CLAUDE);
    jot.discard(&id).unwrap();
    for err in [jot.show(&id).unwrap_err(), jot.discard(&id).unwrap_err()] {
        assert!(err.to_string().starts_with("no brief"), "{err}");
    }
}

#[test]
fn clear_whose_brief_is_corrupt_prunes_it_and_is_a_normal_clear() {
    let dir = tempfile::tempdir().unwrap();
    let jot = Jot::new(Store::new(dir.path()), Clock::Fixed(NOW));
    let id = jot_and_stop(&jot, CLAUDE);
    let file = dir.path().join("briefs").join(format!("{id}.json"));
    fs::write(&file, "{not json").unwrap();

    assert_eq!(jot.hook(CLAUDE, event(SESSION_START_CLEAR)).unwrap(), None);
    assert!(!file.exists(), "the /clear prunes the corrupt brief first");
    assert!(
        !dir.path()
            .join("waiting")
            .join(format!("{PID}.json"))
            .exists()
    );
}

#[test]
fn briefs_saved_in_the_same_second_get_their_own_ids() {
    let dir = tempfile::tempdir().unwrap();
    let jot = Jot::new(Store::new(dir.path()), Clock::Fixed(NOW));
    let first = jot_and_stop(&jot, CLAUDE);
    jot_and_stop(&jot, CLAUDE);
    let listing = jot.list(Path::new(FIXTURE_CWD)).unwrap();
    let ids: Vec<String> = listing
        .briefs
        .iter()
        .map(|listed| listed.brief.id.to_string())
        .collect();
    assert_eq!(ids.len(), 2, "{ids:?}");
    assert!(ids.contains(&first), "{ids:?}");
    assert_ne!(ids.first(), ids.get(1));
}

#[test]
fn listing_prunes_expired_and_corrupt_records() {
    let dir = tempfile::tempdir().unwrap();
    let earlier = Jot::new(Store::new(dir.path()), Clock::Fixed(NOW));
    let expired = jot_and_stop(&earlier, CLAUDE);
    let corrupt = dir.path().join("briefs").join("garbage.json");
    fs::write(&corrupt, "{not json").unwrap();

    let two_days = 48 * 60 * MINUTE;
    let later = Jot::new(Store::new(dir.path()), Clock::Fixed(NOW + two_days));
    assert_eq!(later.list(Path::new(FIXTURE_CWD)).unwrap().briefs, []);
    let briefs = dir.path().join("briefs");
    assert!(!briefs.join(format!("{expired}.json")).exists());
    assert!(!corrupt.exists());
    assert!(
        !dir.path()
            .join("waiting")
            .join(format!("{PID}.json"))
            .exists()
    );
}

#[test]
fn show_and_drop_of_a_malformed_id_fail_with_the_reason() {
    let dir = tempfile::tempdir().unwrap();
    let jot = Jot::new(Store::new(dir.path()), Clock::Fixed(NOW));
    for err in [
        jot.show("../etc").unwrap_err(),
        jot.discard("../etc").unwrap_err(),
    ] {
        assert_eq!(
            err.to_string(),
            "`../etc` is not a brief id; `jot ls` lists them"
        );
    }
}

/// A hand-written transcript, and one prompt in it.
const TRANSCRIPT: &str =
    include_str!("../crates/jot_claude_transcript/tests/fixtures/session.jsonl");
const TRANSCRIPT_PROMPT: &str = "Now add a test";

/// Run `/jot` and its `Stop`, with [`TRANSCRIPT`] as the session's, over a
/// store in `store`; returns the brief's id and its recall's path.
fn jot_with_recall(jot: &Jot, store: &Path) -> (String, PathBuf) {
    let folder = tempfile::tempdir().unwrap();
    let transcript = folder.path().join("session.jsonl");
    fs::write(&transcript, TRANSCRIPT).unwrap();
    jot.hook(CLAUDE, event(EXPANSION_MID_WITH_NOTE)).unwrap();
    let stop = with(STOP, "transcript_path", json!(transcript));
    let saved = jot.hook(CLAUDE, event(&stop)).unwrap().unwrap();
    let message = saved.system_message.unwrap();
    assert!(!message.contains("not copied"), "{message}");
    let listing = jot.list(Path::new(FIXTURE_CWD)).unwrap();
    let id = listing.briefs.first().unwrap().brief.id.to_string();
    // Resolved, as the `/clear` names it and `jot install` allows it.
    let store = store.canonicalize().unwrap();
    let recall = store.join("recall").join(format!("{id}.txt"));
    assert!(recall.is_file(), "{}", recall.display());
    (id, recall)
}

#[test]
fn the_stop_copies_the_conversation_and_clear_says_where_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let jot = Jot::new(Store::new(dir.path()), Clock::Fixed(NOW));
    let (_, recall) = jot_with_recall(&jot, dir.path());
    let text = fs::read_to_string(&recall).unwrap();
    assert!(text.contains(TRANSCRIPT_PROMPT), "{text}");

    let loaded = jot
        .hook(CLAUDE, event(SESSION_START_CLEAR))
        .unwrap()
        .unwrap();
    let context = context(&loaded);
    assert!(context.contains(recall.to_str().unwrap()), "{context}");
    assert!(recall.exists(), "it stays for the session to search");
}

#[test]
fn a_recall_that_cannot_be_made_costs_only_the_recall() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("none.jsonl");
    let empty = dir.path().join("empty.jsonl");
    fs::write(&empty, "").unwrap();
    for (transcript, why) in [(missing, "there is no "), (empty, "found no conversation")] {
        let store = tempfile::tempdir().unwrap();
        let jot = Jot::new(Store::new(store.path()), Clock::Fixed(NOW));
        jot.hook(CLAUDE, event(EXPANSION_MID_WITH_NOTE)).unwrap();
        let stop = with(STOP, "transcript_path", json!(transcript));
        let saved = jot.hook(CLAUDE, event(&stop)).unwrap().unwrap();
        let message = saved.system_message.unwrap();
        assert!(message.starts_with("jot: saved brief"), "{message}");
        assert!(message.contains("was not copied"), "{message}");
        assert!(message.contains(why), "{message}");

        let loaded = jot
            .hook(CLAUDE, event(SESSION_START_CLEAR))
            .unwrap()
            .unwrap();
        let context = context(&loaded);
        assert!(context.ends_with(FIXTURE_BRIEF_TEXT), "{context}");
        assert!(!context.contains("/recall/"), "{context}");
    }
}

#[test]
fn both_drops_and_a_prune_remove_the_recall() {
    let dir = tempfile::tempdir().unwrap();
    let jot = Jot::new(Store::new(dir.path()), Clock::Fixed(NOW));

    let (_, recall) = jot_with_recall(&jot, dir.path());
    jot.hook(CLAUDE, event(EXPANSION_DROP)).unwrap();
    assert!(!recall.exists(), "/jot drop");

    let (id, recall) = jot_with_recall(&jot, dir.path());
    jot.discard(&id).unwrap();
    assert!(!recall.exists(), "jot drop <id>");

    let (_, recall) = jot_with_recall(&jot, dir.path());
    let two_days = 48 * 60 * MINUTE;
    let later = Jot::new(Store::new(dir.path()), Clock::Fixed(NOW + two_days));
    later.list(Path::new(FIXTURE_CWD)).unwrap();
    assert!(!recall.exists(), "jot ls prunes it with its brief");
}

#[test]
fn both_drops_remove_at_once_what_a_killed_write_left_of_the_recall() {
    /// The `jot` process that was killed.
    const KILLED_PID: u32 = 77;
    let dir = tempfile::tempdir().unwrap();
    let jot = Jot::new(Store::new(dir.path()), Clock::Fixed(NOW));
    let leave = |id: &str| {
        let path = dir.path().join(format!("recall/{id}.tmp-{KILLED_PID}"));
        let written = SystemTime::UNIX_EPOCH + Duration::from_secs(NOW);
        File::create(&path).unwrap().set_modified(written).unwrap();
        path
    };

    let (id, _) = jot_with_recall(&jot, dir.path());
    let left = leave(&id);
    let of_another_brief = leave("other1");
    jot.hook(CLAUDE, event(EXPANSION_DROP)).unwrap();
    assert!(!left.exists(), "/jot drop");

    let (id, _) = jot_with_recall(&jot, dir.path());
    let left = leave(&id);
    jot.discard(&id).unwrap();
    assert!(!left.exists(), "jot drop <id>");
    assert!(of_another_brief.exists());
}

/// Something in the way of the `recall` folder of the store at `store`.
fn block_recalls(store: &Path, with: &str) {
    let recall = store.join("recall");
    match with {
        "a file" => fs::write(&recall, "").unwrap(),
        "a symlink" => {
            let elsewhere = store.join("elsewhere");
            fs::create_dir(&elsewhere).unwrap();
            symlink(&elsewhere, &recall).unwrap();
        }
        // A folder in the place of a recall, whose brief does not exist.
        "a recall that cannot be deleted" => {
            fs::create_dir_all(recall.join("gone12.txt")).unwrap();
        }
        other => panic!("{other}"),
    }
}

const BLOCKS: &[&str] = &["a file", "a symlink", "a recall that cannot be deleted"];

#[test]
fn no_problem_with_the_recalls_stops_a_brief() {
    for block in BLOCKS {
        let dir = tempfile::tempdir().unwrap();
        block_recalls(dir.path(), block);
        let jot = Jot::new(Store::new(dir.path()), Clock::Fixed(NOW));

        let id = jot_and_stop(&jot, CLAUDE);
        assert_eq!(jot.show(&id).unwrap().text, FIXTURE_BRIEF_TEXT, "{block}");
        let loaded = jot
            .hook(CLAUDE, event(SESSION_START_CLEAR))
            .unwrap()
            .unwrap();
        assert!(context(&loaded).ends_with(FIXTURE_BRIEF_TEXT), "{block}");
        let message = loaded.system_message.unwrap();
        assert!(message.contains("recall"), "{block}: {message}");

        let listing = jot.list(Path::new(FIXTURE_CWD)).unwrap();
        assert_eq!(listing.briefs.len(), 1, "{block}");
        assert!(listing.notice.unwrap().contains("recall"), "{block}");

        jot.discard(&id).unwrap();
        assert!(jot.show(&id).is_err(), "{block}: jot drop");

        let id = jot_and_stop(&jot, CLAUDE);
        jot.hook(CLAUDE, event(EXPANSION_DROP)).unwrap();
        assert!(jot.show(&id).is_err(), "{block}: /jot drop");
    }
}

#[test]
fn a_problem_with_the_recalls_is_not_repeated_after_every_turn() {
    let dir = tempfile::tempdir().unwrap();
    block_recalls(dir.path(), "a file");
    let jot = Jot::new(Store::new(dir.path()), Clock::Fixed(NOW));
    assert_eq!(jot.hook(CLAUDE, event(STOP)).unwrap(), None);
}

#[test]
fn a_symlinked_recall_folder_is_neither_written_through_nor_pruned() {
    let dir = tempfile::tempdir().unwrap();
    block_recalls(dir.path(), "a symlink");
    let theirs = dir.path().join("elsewhere").join("notes.txt");
    fs::write(&theirs, "").unwrap();
    let jot = Jot::new(Store::new(dir.path()), Clock::Fixed(NOW));
    let _id = jot_and_stop(&jot, CLAUDE);
    let kept: Vec<_> = fs::read_dir(dir.path().join("elsewhere"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(kept, [theirs]);
}

#[test]
fn a_prune_removes_what_a_killed_write_left_but_not_a_write_under_way() {
    let dir = tempfile::tempdir().unwrap();
    let recall = dir.path().join("recall");
    fs::create_dir(&recall).unwrap();
    let file = |name: &str, written: u64| {
        let path = recall.join(name);
        let written = SystemTime::UNIX_EPOCH + Duration::from_secs(written);
        File::create(&path).unwrap().set_modified(written).unwrap();
        path
    };
    let hour = 60 * MINUTE;
    let left = file("abc123.tmp-77", NOW - hour);
    let under_way = file("abc123.tmp-78", NOW - 10);
    let not_ours = file("abc123.tmp-notes", NOW - hour);
    let jot = Jot::new(Store::new(dir.path()), Clock::Fixed(NOW));
    jot.hook(CLAUDE, event(SESSION_START_CLEAR)).unwrap();
    assert!(!left.exists());
    assert!(under_way.exists());
    assert!(not_ours.exists());
}
