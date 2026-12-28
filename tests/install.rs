//! `jot install` and `jot uninstall` through the binary. `CLAUDE_CONFIG_DIR`
//! and `HOME` point at temporary folders, so the real Claude Code settings
//! are never touched.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use tempfile::TempDir;

/// Someone else's status line command.
const OTHER_COMMAND: &str = "~/.claude/statusline.sh";

/// A Claude Code configuration folder, and a home without one.
struct Sandbox {
    _dir: TempDir,
    config_dir: PathBuf,
    home: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("claude-config");
        let home = dir.path().join("home");
        fs::create_dir_all(&config_dir).unwrap();
        fs::create_dir_all(&home).unwrap();
        Self {
            _dir: dir,
            config_dir,
            home,
        }
    }

    fn settings(&self) -> PathBuf {
        self.config_dir.join("settings.json")
    }

    /// The rule for the store in `home`, which does not exist yet.
    fn rule(&self) -> String {
        let home = self.home.canonicalize().unwrap();
        format!("Read(/{}/jot/recall/**)", home.display())
    }

    fn jot(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_jot"))
            .args(args)
            .env("CLAUDE_CONFIG_DIR", &self.config_dir)
            .env("HOME", &self.home)
            .env("JOT_DIR", self.home.join("jot"))
            .output()
            .unwrap()
    }

    fn stdout(&self, args: &[&str]) -> String {
        let output = self.jot(args);
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn read(&self) -> Value {
        serde_json::from_str(&fs::read_to_string(self.settings()).unwrap()).unwrap()
    }
}

fn meter_status_line() -> Value {
    json!({ "type": "command", "command": "jot meter" })
}

fn shown(path: &Path) -> String {
    path.display().to_string()
}

#[test]
fn install_then_uninstall_in_claude_config_dir() {
    let sandbox = Sandbox::new();
    let settings = shown(&sandbox.settings());

    let installed = sandbox.stdout(&["install"]);
    assert!(
        installed.starts_with(&format!(
            "Set the status line to `jot meter` in {settings}.\n"
        )),
        "{installed}"
    );
    let rule = sandbox.rule();
    assert!(installed.contains(&rule), "{installed}");
    assert_eq!(
        sandbox.read(),
        json!({ "statusLine": meter_status_line(), "permissions": { "allow": [rule] } })
    );
    let again = sandbox.stdout(&["install"]);
    assert!(again.starts_with("The status line is already"), "{again}");

    let removed = sandbox.stdout(&["uninstall"]);
    assert!(
        removed.starts_with(&format!(
            "Removed the `jot meter` status line from {settings}.\n"
        )),
        "{removed}"
    );
    assert_eq!(sandbox.read(), json!({ "permissions": { "allow": [] } }));
    assert!(
        !sandbox.home.join(".claude").exists(),
        "the home's configuration folder is left alone"
    );
}

#[test]
fn someone_elses_status_line_needs_force() {
    let sandbox = Sandbox::new();
    let theirs = json!({ "type": "command", "command": OTHER_COMMAND });
    let before = json!({ "model": "opus", "statusLine": theirs });
    fs::write(sandbox.settings(), before.to_string()).unwrap();

    let refused = sandbox.jot(&["install"]);
    assert!(!refused.status.success());
    let stderr = String::from_utf8(refused.stderr).unwrap();
    assert!(
        stderr.contains("`jot install --force` replaces it"),
        "{stderr}"
    );
    let stdout = String::from_utf8(refused.stdout).unwrap();
    assert!(stdout.contains(&sandbox.rule()), "{stdout}");
    assert_eq!(
        sandbox.read(),
        json!({ "model": "opus", "statusLine": theirs, "permissions": { "allow": [sandbox.rule()] } }),
        "the rule is added all the same"
    );

    let uninstalled = sandbox.stdout(&["uninstall"]);
    assert!(uninstalled.contains("left it as it is"), "{uninstalled}");
    assert_eq!(
        sandbox.read(),
        json!({ "model": "opus", "statusLine": theirs, "permissions": { "allow": [] } })
    );

    let forced = sandbox.stdout(&["install", "--force"]);
    assert!(forced.contains(&theirs.to_string()), "{forced}");
    assert_eq!(
        sandbox.read(),
        json!({ "model": "opus", "statusLine": meter_status_line(), "permissions": { "allow": [sandbox.rule()] } })
    );
}
