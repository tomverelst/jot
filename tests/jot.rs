//! The core loop through the library: captured hook payloads fed to [`Jot`]
//! over a store in a temporary folder, at a fixed time.

use std::path::Path;

use jot::{Clock, Decision, Event, Jot, Level, Output, Store, run_hook};
use serde_json::{Value, json};

const EXPANSION_MID_WITH_NOTE: &str =
    include_str!("fixtures/user_prompt_expansion_mid_with_note.json");
const EXPANSION_DROP: &str = include_str!("fixtures/user_prompt_expansion_drop.json");
const STOP: &str = include_str!("fixtures/stop.json");
const SESSION_START_CLEAR: &str = include_str!("fixtures/session_start_clear.json");

/// The `cwd` in every fixture.
const FIXTURE_CWD: &str = "/home/user/project";
/// The `last_assistant_message` of the stop fixture.
const FIXTURE_BRIEF_TEXT: &str = "BRIEF mid keep the exact error";
const PID: u32 = 4242;
const OTHER_PID: u32 = 4343;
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

/// Run `/jot` and its `Stop` in `jot`'s process; returns the saved brief's id.
fn jot_and_stop(jot: &Jot) -> String {
    jot.hook(event(EXPANSION_MID_WITH_NOTE)).unwrap();
    jot.hook(event(STOP)).unwrap();
    let listing = jot.list(Path::new(FIXTURE_CWD)).unwrap();
    listing.briefs.first().unwrap().brief.id.clone()
}

#[test]
fn full_loop_saves_the_jot_turn_and_loads_it_after_clear() {
    let dir = tempfile::tempdir().unwrap();
    let jot = Jot::new(Store::new(dir.path()), PID, Clock::Fixed(NOW));

    let expansion = jot.hook(event(EXPANSION_MID_WITH_NOTE)).unwrap();
    assert!(context(expansion.as_ref().unwrap()).contains("keep the exact error"));

    let saved = jot.hook(event(STOP)).unwrap().unwrap();
    assert!(saved.system_message.unwrap().contains("saved brief"));
    let listing = jot.list(Path::new(FIXTURE_CWD)).unwrap();
    let [listed] = listing.briefs.as_slice() else {
        panic!("expected one brief, got {listing:?}");
    };
    assert!(listed.waiting);
    assert_eq!(listed.brief.text, FIXTURE_BRIEF_TEXT);
    assert_eq!(listed.brief.level, Level::Mid);
    assert_eq!(listed.brief.pid, PID);
    assert_eq!(jot.show(&listed.brief.id).unwrap(), listed.brief);

    let loaded = jot.hook(event(SESSION_START_CLEAR)).unwrap().unwrap();
    let context = context(&loaded);
    assert!(context.contains(&listed.brief.id), "{context}");
    assert!(context.ends_with(FIXTURE_BRIEF_TEXT), "{context}");

    assert_eq!(
        jot.hook(event(SESSION_START_CLEAR)).unwrap(),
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
    let jot = Jot::new(Store::new(dir.path()), PID, Clock::Fixed(NOW));
    let other = Jot::new(Store::new(dir.path()), OTHER_PID, Clock::Fixed(NOW));
    jot_and_stop(&jot);
    assert_eq!(other.hook(event(SESSION_START_CLEAR)).unwrap(), None);
    assert!(jot.hook(event(SESSION_START_CLEAR)).unwrap().is_some());
}

#[test]
fn stop_without_a_jot_turn_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let jot = Jot::new(Store::new(dir.path()), PID, Clock::Fixed(NOW));
    assert_eq!(jot.hook(event(STOP)).unwrap(), None);
    assert!(!dir.path().join("briefs").exists());
}

#[test]
fn an_interrupted_jot_turn_is_forgotten() {
    let dir = tempfile::tempdir().unwrap();
    let jot = Jot::new(Store::new(dir.path()), PID, Clock::Fixed(NOW));
    jot.hook(event(EXPANSION_MID_WITH_NOTE)).unwrap();
    let later = with(STOP, "prompt_id", json!("another-prompt"));
    assert_eq!(jot.hook(event(&later)).unwrap(), None);
    assert_eq!(
        jot.hook(event(STOP)).unwrap(),
        None,
        "the interrupted /jot turn is gone"
    );
    assert_eq!(jot.list(Path::new(FIXTURE_CWD)).unwrap().briefs, []);
}

#[test]
fn jot_without_a_prompt_id_never_saves() {
    let dir = tempfile::tempdir().unwrap();
    let jot = Jot::new(Store::new(dir.path()), PID, Clock::Fixed(NOW));
    let expansion = with(EXPANSION_MID_WITH_NOTE, "prompt_id", Value::Null);
    let warned = jot.hook(event(&expansion)).unwrap().unwrap();
    assert!(warned.system_message.is_some());
    assert_eq!(jot.hook(event(STOP)).unwrap(), None);
    assert_eq!(jot.list(Path::new(FIXTURE_CWD)).unwrap().briefs, []);
}

#[test]
fn drop_blocks_and_discards_the_waiting_brief() {
    let dir = tempfile::tempdir().unwrap();
    let jot = Jot::new(Store::new(dir.path()), PID, Clock::Fixed(NOW));
    let id = jot_and_stop(&jot);

    let dropped = jot.hook(event(EXPANSION_DROP)).unwrap().unwrap();
    assert_eq!(dropped.decision, Some(Decision::Block));
    assert_eq!(
        dropped.reason,
        Some(format!(
            "jot: dropped brief {id}; the next /clear is a normal clear."
        ))
    );
    assert!(jot.show(&id).is_err());
    assert_eq!(jot.hook(event(SESSION_START_CLEAR)).unwrap(), None);
}

#[test]
fn load_makes_an_older_brief_the_waiting_one() {
    let dir = tempfile::tempdir().unwrap();
    let earlier = Jot::new(
        Store::new(dir.path()),
        OTHER_PID,
        Clock::Fixed(NOW - MINUTE),
    );
    let older = jot_and_stop(&earlier);
    let jot = Jot::new(Store::new(dir.path()), PID, Clock::Fixed(NOW));
    let load = with(
        EXPANSION_DROP,
        "command_args",
        json!(format!("load {older}")),
    );

    let output = jot.hook(event(&load)).unwrap().unwrap();
    assert_eq!(output.decision, Some(Decision::Block));
    assert!(output.reason.unwrap().contains(&older));

    let loaded = jot.hook(event(SESSION_START_CLEAR)).unwrap().unwrap();
    let context = context(&loaded);
    assert!(context.contains(&older), "{context}");
}

#[test]
fn load_of_a_malformed_id_blocks_with_the_reason() {
    let dir = tempfile::tempdir().unwrap();
    let jot = Jot::new(Store::new(dir.path()), PID, Clock::Fixed(NOW));
    let load = with(EXPANSION_DROP, "command_args", json!("load ../etc"));
    let output = jot.hook(event(&load)).unwrap().unwrap();
    assert_eq!(output.decision, Some(Decision::Block));
    let reason = output.reason.unwrap();
    assert!(reason.contains("is not a brief id"), "{reason}");
}

#[test]
fn other_commands_write_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let jot = Jot::new(Store::new(dir.path()), PID, Clock::Fixed(NOW));
    let other = with(EXPANSION_MID_WITH_NOTE, "command_name", json!("review"));
    assert_eq!(jot.hook(event(&other)).unwrap(), None);
    assert!(!dir.path().join("pending").exists());
}

#[test]
fn unknown_events_never_build_a_jot() {
    let payload = r#"{"hook_event_name":"PreToolUse","tool_name":"Bash"}"#;
    assert_eq!(run_hook(payload.as_bytes(), || unreachable!()), None);
}

#[test]
fn malformed_payload_becomes_a_system_message() {
    let output = run_hook("not json".as_bytes(), || unreachable!()).unwrap();
    let message = output.system_message.unwrap();
    assert!(
        message.starts_with("jot: parsing the hook payload"),
        "{message}"
    );
}

#[test]
fn a_jot_that_cannot_be_built_becomes_a_system_message() {
    let output = run_hook(STOP.as_bytes(), || anyhow::bail!("no store")).unwrap();
    assert_eq!(output.system_message.as_deref(), Some("jot: no store"));
}

#[test]
fn show_and_drop_of_an_unknown_brief_fail() {
    let dir = tempfile::tempdir().unwrap();
    let jot = Jot::new(Store::new(dir.path()), PID, Clock::Fixed(NOW));
    let id = jot_and_stop(&jot);
    jot.discard(&id).unwrap();
    for err in [jot.show(&id).unwrap_err(), jot.discard(&id).unwrap_err()] {
        assert!(err.to_string().starts_with("no brief"), "{err}");
    }
}
