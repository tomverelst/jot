//! The core loop through the `jot` binary, as Claude Code drives it: captured
//! hook payloads on stdin, then the CLI over the same store. The store lives in
//! a temporary `JOT_DIR` and `HOME`, so the real home is never touched, and
//! `CLAUDE_PLUGIN_ROOT` names a temporary plugin folder.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

const EXPANSION_MID_WITH_NOTE: &str = include_str!(
    "../crates/jot_claude_hooks/tests/fixtures/user_prompt_expansion_mid_with_note.json"
);
const EXPANSION_DROP: &str =
    include_str!("../crates/jot_claude_hooks/tests/fixtures/user_prompt_expansion_drop.json");
const STOP: &str = include_str!("../crates/jot_claude_hooks/tests/fixtures/stop.json");
const SESSION_START_CLEAR: &str =
    include_str!("../crates/jot_claude_hooks/tests/fixtures/session_start_clear.json");

/// The binary's version, which the plugin's should equal.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// A plugin version older than any `jot` release.
const OLDER_PLUGIN: &str = "0.0.1";

struct Sandbox {
    _dir: tempfile::TempDir,
    store: PathBuf,
    home: PathBuf,
    project: PathBuf,
    plugin: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("store");
        let home = dir.path().join("home");
        let project = dir.path().join("project");
        let plugin = dir.path().join("plugin");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        let project = project.canonicalize().unwrap();
        Self {
            _dir: dir,
            store,
            home,
            project,
            plugin,
        }
    }

    /// Give the plugin folder a manifest at `version`; without one, the hook
    /// has no plugin version to compare.
    fn plugin_at(&self, version: &str) {
        let manifest = self.plugin.join(".claude-plugin");
        std::fs::create_dir_all(&manifest).unwrap();
        let json = json!({ "name": "jot", "version": version });
        std::fs::write(manifest.join("plugin.json"), json.to_string()).unwrap();
    }

    fn jot(&self, args: &[&str], stdin: &str) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_jot"))
            .args(args)
            .current_dir(&self.project)
            .env("JOT_DIR", &self.store)
            .env("HOME", &self.home)
            // A live process, so `jot` can read when it started: this test.
            .env("CLAUDE_PID", std::process::id().to_string())
            .env("CLAUDE_PLUGIN_ROOT", &self.plugin)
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

    /// Run `jot hook` on a fixture moved into the sandbox's project folder;
    /// the hook must succeed, and its stdout is parsed when there is any.
    fn hook(&self, fixture: &str) -> Option<Value> {
        let mut payload: Value = serde_json::from_str(fixture).unwrap();
        payload["cwd"] = json!(self.project);
        let output = self.jot(&["hook"], &payload.to_string());
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        (!stdout.trim().is_empty()).then(|| serde_json::from_str(&stdout).unwrap())
    }

    fn stdout(&self, args: &[&str]) -> String {
        let output = self.jot(args, "");
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn brief_id(&self) -> String {
        let ls = self.stdout(&["ls"]);
        ls.split_whitespace()
            .find(|word| word.len() == 6 && word.chars().all(|c| c.is_ascii_alphanumeric()))
            .unwrap_or_else(|| panic!("no brief id in {ls:?}"))
            .to_owned()
    }
}

fn str_at<'a>(value: &'a Value, pointer: &str) -> &'a str {
    value.pointer(pointer).and_then(Value::as_str).unwrap()
}

#[test]
fn a_plugin_at_another_version_is_reported_once_per_session() {
    let sandbox = Sandbox::new();
    sandbox.plugin_at(OLDER_PLUGIN);
    let expected = format!(
        "jot: the jot binary is {VERSION} but the plugin is {OLDER_PLUGIN}; they ship together. \
         Update the plugin to {VERSION}: run `claude plugin marketplace update jot` and \
         `claude plugin update jot@jot`, then restart Claude Code."
    );

    let first = sandbox.hook(STOP).unwrap();
    assert_eq!(str_at(&first, "/systemMessage"), expected);
    assert_eq!(sandbox.hook(STOP), None, "once per session");

    let cleared = sandbox.hook(SESSION_START_CLEAR).unwrap();
    assert_eq!(
        str_at(&cleared, "/systemMessage"),
        expected,
        "the session after /clear is told again"
    );
}

#[test]
fn a_plugin_at_the_same_version_is_not_reported() {
    let sandbox = Sandbox::new();
    sandbox.plugin_at(VERSION);
    assert_eq!(sandbox.hook(STOP), None);
}

#[test]
fn jot_stop_clear_loads_the_brief_into_the_fresh_session() {
    let sandbox = Sandbox::new();

    let expansion = sandbox.hook(EXPANSION_MID_WITH_NOTE).unwrap();
    assert!(
        str_at(&expansion, "/hookSpecificOutput/additionalContext")
            .contains("keep the exact error")
    );

    let stop = sandbox.hook(STOP).unwrap();
    assert!(str_at(&stop, "/systemMessage").contains("saved brief"));

    let id = sandbox.brief_id();
    assert_eq!(
        sandbox.stdout(&["show", &id]),
        "BRIEF mid keep the exact error\n"
    );

    let clear = sandbox.hook(SESSION_START_CLEAR).unwrap();
    assert!(
        str_at(&clear, "/hookSpecificOutput/additionalContext")
            .ends_with("BRIEF mid keep the exact error")
    );
    assert_eq!(sandbox.hook(SESSION_START_CLEAR), None);
}

#[test]
fn stop_outside_a_jot_turn_prints_nothing() {
    let sandbox = Sandbox::new();
    assert_eq!(sandbox.hook(STOP), None);
    assert!(sandbox.stdout(&["ls"]).starts_with("No briefs for "));
}

#[test]
fn jot_drop_blocks_and_the_next_clear_is_normal() {
    let sandbox = Sandbox::new();
    sandbox.hook(EXPANSION_MID_WITH_NOTE);
    sandbox.hook(STOP);

    let drop = sandbox.hook(EXPANSION_DROP).unwrap();
    assert_eq!(drop["decision"], "block");
    assert!(str_at(&drop, "/reason").starts_with("jot: dropped brief "));
    assert_eq!(sandbox.hook(SESSION_START_CLEAR), None);
}

#[test]
fn cli_ls_marks_the_waiting_brief_and_drop_removes_it() {
    let sandbox = Sandbox::new();
    sandbox.hook(EXPANSION_MID_WITH_NOTE);
    sandbox.hook(STOP);
    let id = sandbox.brief_id();

    let ls = sandbox.stdout(&["ls"]);
    assert!(ls.starts_with(&format!("* {id}")), "{ls}");
    assert!(ls.contains("mid"), "{ls}");

    assert_eq!(
        sandbox.stdout(&["drop", &id]),
        format!("Dropped brief {id}.\n")
    );
    let again = sandbox.jot(&["drop", &id], "");
    assert!(!again.status.success());
    assert!(
        String::from_utf8(again.stderr)
            .unwrap()
            .contains("no brief")
    );
}

#[test]
fn malformed_payload_never_fails_the_hook() {
    let sandbox = Sandbox::new();
    let output = sandbox.jot(&["hook"], "{ truncated");
    assert!(output.status.success());
    let message: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(str_at(&message, "/systemMessage").starts_with("jot: "));
    assert!(!Path::new(&sandbox.store).exists());
}

#[test]
fn unimplemented_commands_fail_and_say_so() {
    let sandbox = Sandbox::new();
    let output = sandbox.jot(&["install"], "");
    assert!(!output.status.success());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("`jot install` is not implemented yet")
    );
}
