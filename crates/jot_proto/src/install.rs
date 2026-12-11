//! `jot install` and `jot uninstall`: set or remove `jot meter` as the
//! status line in Claude Code's user settings.
//!
//! The caller reads the settings file (`None` when it does not exist), calls
//! [`install`] or [`uninstall`], writes [`SettingsPlan::settings`] when it is
//! there, and prints [`SettingsPlan::message`]. Nothing here touches the file.
//!
//! The settings are JSON. The rest of the file is kept, in its key order, and
//! written back with two-space indentation and a trailing newline, as Claude
//! Code writes it; whitespace and number spellings such as `1e3` come out
//! normalised; an integer beyond 64 bits, or a decimal with more digits than
//! an `f64` holds, is rounded. An empty file counts as no settings. A plan that changes nothing has no text to write, so running
//! either command twice writes once.

use std::path::Path;

use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};

/// The settings key Claude Code reads the status line from.
pub const STATUS_LINE_KEY: &str = "statusLine";

/// The command `jot install` sets: `jot` from `PATH`, like the plugin's
/// hooks, so an upgraded or moved binary is still the one that runs.
pub const METER_COMMAND: &str = "jot meter";

/// The `type` of a status line that runs a command.
const COMMAND_TYPE: &str = "command";

/// The binary's name, as the first word of [`METER_COMMAND`].
const BINARY: &str = "jot";

/// The subcommand, as the second word of [`METER_COMMAND`].
const METER: &str = "meter";

/// What to write to the settings file and what to print.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsPlan {
    /// The settings file's new text, or `None` when nothing changes.
    pub settings: Option<String>,
    /// What to tell the user.
    pub message: String,
}

/// `jot install`: set the status line in the settings file at `path`, whose
/// text is `settings` (`None` when there is no file), to [`METER_COMMAND`].
/// A status line that already runs `jot meter` is kept as it is, with any
/// other fields it has. Someone else's is replaced only with `force`, and
/// the message then holds it, so it can be put back.
///
/// # Errors
///
/// When the settings are not a JSON object, or set someone else's status
/// line and `force` is off.
pub fn install(path: &Path, settings: Option<&str>, force: bool) -> Result<SettingsPlan> {
    let mut object = parse(path, settings)?;
    let shown = path.display();
    let replaced = match object.get(STATUS_LINE_KEY) {
        None | Some(Value::Null) => None,
        Some(current) if is_meter(current) => {
            return Ok(SettingsPlan {
                settings: None,
                message: format!("The status line is already `{METER_COMMAND}` in {shown}."),
            });
        }
        Some(current) if !force => bail!(
            "{shown} already sets the status line to {}; `jot install --force` replaces it",
            describe(current)
        ),
        Some(current) => Some(current.to_string()),
    };
    let meter = json!({ "type": COMMAND_TYPE, "command": METER_COMMAND });
    // A replaced status line keeps its place: `insert` on a present key does.
    object.insert(STATUS_LINE_KEY.to_owned(), meter);
    let message = match replaced {
        None => format!("Set the status line to `{METER_COMMAND}` in {shown}."),
        Some(old) => format!(
            "Replaced the status line in {shown} with `{METER_COMMAND}`. It was:\n\
             \"{STATUS_LINE_KEY}\": {old}"
        ),
    };
    Ok(SettingsPlan {
        settings: Some(render(object)?),
        message,
    })
}

/// `jot uninstall`: remove the status line from the settings file at
/// `path`, whose text is `settings` (`None` when there is no file), when it
/// runs `jot meter`. Someone else's status line is left as it is: that is
/// not an error, as there is no `jot meter` to remove.
///
/// # Errors
///
/// When the settings are not a JSON object.
pub fn uninstall(path: &Path, settings: Option<&str>) -> Result<SettingsPlan> {
    let mut object = parse(path, settings)?;
    let shown = path.display();
    let message = match object.get(STATUS_LINE_KEY) {
        None | Some(Value::Null) => format!("{shown} sets no status line; nothing to remove."),
        Some(current) if is_meter(current) => {
            object.shift_remove(STATUS_LINE_KEY);
            return Ok(SettingsPlan {
                settings: Some(render(object)?),
                message: format!("Removed the `{METER_COMMAND}` status line from {shown}."),
            });
        }
        Some(current) => format!(
            "The status line in {shown} is {}, not `{METER_COMMAND}`; left it as it is.",
            describe(current)
        ),
    };
    Ok(SettingsPlan {
        settings: None,
        message,
    })
}

/// The settings as an object: empty when there is no file, or only
/// whitespace in it.
fn parse(path: &Path, settings: Option<&str>) -> Result<Map<String, Value>> {
    let Some(text) = settings.filter(|text| !text.trim().is_empty()) else {
        return Ok(Map::new());
    };
    let shown = path.display();
    match serde_json::from_str(text)
        .with_context(|| format!("{shown} is not valid JSON; it was left as it is"))?
    {
        Value::Object(object) => Ok(object),
        _ => bail!("{shown} does not hold a JSON object; it was left as it is"),
    }
}

/// Whether `status_line` runs `jot meter`: a command status line whose
/// command is `jot meter`, with `jot` by name or by a path ending in it.
fn is_meter(status_line: &Value) -> bool {
    if status_line.get("type").and_then(Value::as_str) != Some(COMMAND_TYPE) {
        return false;
    }
    let Some(command) = status_line.get("command").and_then(Value::as_str) else {
        return false;
    };
    let words: Vec<&str> = command.split_whitespace().collect();
    match words.as_slice() {
        [binary, subcommand] => {
            let is_jot = *binary == BINARY || binary.ends_with(&format!("/{BINARY}"));
            is_jot && *subcommand == METER
        }
        _ => false,
    }
}

/// A status line for a message: its command when it has one, else its JSON.
fn describe(status_line: &Value) -> String {
    match status_line.get("command").and_then(Value::as_str) {
        Some(command) => format!("`{command}`"),
        None => status_line.to_string(),
    }
}

/// The settings as Claude Code writes them: two-space indentation and a
/// trailing newline.
fn render(object: Map<String, Value>) -> Result<String> {
    let mut text = serde_json::to_string_pretty(&Value::Object(object))?;
    text.push('\n');
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATH: &str = "/home/user/.claude/settings.json";

    /// Settings with keys around where the status line goes, out of
    /// alphabetical order.
    const OTHER_KEYS: &str = r#"{"theme": "dark", "model": "opus", "env": {"B": "1", "A": "2"}}"#;

    /// [`OTHER_KEYS`] with the meter after them.
    const OTHER_KEYS_WITH_METER: &str = r#"{
  "theme": "dark",
  "model": "opus",
  "env": {
    "B": "1",
    "A": "2"
  },
  "statusLine": {
    "type": "command",
    "command": "jot meter"
  }
}
"#;

    /// Only the meter.
    const ONLY_METER: &str = r#"{
  "statusLine": {
    "type": "command",
    "command": "jot meter"
  }
}
"#;

    /// Someone else's status line, between two other keys.
    const SOMEONE_ELSES: &str = r#"{"theme": "dark", "statusLine": {"type": "command", "command": "~/.claude/statusline.sh", "padding": 2}, "model": "opus"}"#;

    /// [`SOMEONE_ELSES`] with the meter in its place.
    const SOMEONE_ELSES_REPLACED: &str = r#"{
  "theme": "dark",
  "statusLine": {
    "type": "command",
    "command": "jot meter"
  },
  "model": "opus"
}
"#;

    /// The status line in [`SOMEONE_ELSES`], as JSON.
    const SOMEONE_ELSES_STATUS_LINE: &str =
        r#"{"type":"command","command":"~/.claude/statusline.sh","padding":2}"#;

    /// The meter by an absolute path, with padding, in odd formatting.
    const METER_BY_PATH: &str = r#"{ "statusLine" : { "type":"command", "command":"/usr/local/bin/jot  meter", "padding":1 } , "theme":"dark" }"#;

    fn path() -> &'static Path {
        Path::new(PATH)
    }

    fn written(plan: &SettingsPlan) -> &str {
        plan.settings.as_deref().unwrap()
    }

    #[test]
    fn no_file_gets_one_with_only_the_meter() {
        let plan = install(path(), None, false).unwrap();
        assert_eq!(written(&plan), ONLY_METER);
        assert_eq!(
            plan.message,
            format!("Set the status line to `jot meter` in {PATH}.")
        );
    }

    #[test]
    fn the_meter_goes_after_the_other_keys_in_their_order() {
        let plan = install(path(), Some(OTHER_KEYS), false).unwrap();
        assert_eq!(written(&plan), OTHER_KEYS_WITH_METER);
    }

    #[test]
    fn an_empty_file_counts_as_none() {
        for empty in ["", " \n\t\n"] {
            let plan = install(path(), Some(empty), false).unwrap();
            assert_eq!(written(&plan), ONLY_METER, "{empty:?}");
            let plan = uninstall(path(), Some(empty)).unwrap();
            assert_eq!(plan.settings, None, "{empty:?}");
        }
    }

    #[test]
    fn a_null_status_line_counts_as_none() {
        let plan = install(path(), Some(r#"{"statusLine": null}"#), false).unwrap();
        assert_eq!(written(&plan), ONLY_METER);
    }

    #[test]
    fn installing_twice_writes_once() {
        let first = install(path(), Some(OTHER_KEYS), false).unwrap();
        let second = install(path(), Some(written(&first)), false).unwrap();
        assert_eq!(second.settings, None);
        assert_eq!(
            second.message,
            format!("The status line is already `jot meter` in {PATH}.")
        );
    }

    #[test]
    fn the_meter_by_path_with_fields_is_kept_as_it_is() {
        let plan = install(path(), Some(METER_BY_PATH), true).unwrap();
        assert_eq!(plan.settings, None);
    }

    #[test]
    fn someone_elses_status_line_is_refused() {
        let err = install(path(), Some(SOMEONE_ELSES), false).unwrap_err();
        assert_eq!(
            format!("{err:#}"),
            format!(
                "{PATH} already sets the status line to `~/.claude/statusline.sh`; \
                 `jot install --force` replaces it"
            )
        );
    }

    #[test]
    fn force_replaces_it_in_place_and_says_what_it_was() {
        let plan = install(path(), Some(SOMEONE_ELSES), true).unwrap();
        assert_eq!(written(&plan), SOMEONE_ELSES_REPLACED);
        assert_eq!(
            plan.message,
            format!(
                "Replaced the status line in {PATH} with `jot meter`. It was:\n\
                 \"statusLine\": {SOMEONE_ELSES_STATUS_LINE}"
            )
        );
    }

    #[test]
    fn anything_but_jot_meter_is_someone_elses() {
        for other in [
            r#"{"statusLine": {"type": "command", "command": "jot meter --plain"}}"#,
            r#"{"statusLine": {"type": "command", "command": "notjot meter"}}"#,
            r#"{"statusLine": {"type": "static", "command": "jot meter"}}"#,
            r#"{"statusLine": "jot meter"}"#,
        ] {
            assert!(install(path(), Some(other), false).is_err(), "{other}");
        }
    }

    #[test]
    fn settings_that_are_not_an_object_are_left_alone() {
        for (text, why) in [
            ("{ // a comment\n}", "is not valid JSON"),
            ("[]", "does not hold a JSON object"),
        ] {
            for err in [
                install(path(), Some(text), true).unwrap_err(),
                uninstall(path(), Some(text)).unwrap_err(),
            ] {
                let message = format!("{err:#}");
                assert!(message.starts_with(&format!("{PATH} {why}")), "{message}");
            }
        }
    }

    #[test]
    fn uninstall_removes_the_meter_and_keeps_the_rest_in_order() {
        let plan = uninstall(path(), Some(SOMEONE_ELSES_REPLACED)).unwrap();
        assert_eq!(
            written(&plan),
            "{\n  \"theme\": \"dark\",\n  \"model\": \"opus\"\n}\n"
        );
        assert_eq!(
            plan.message,
            format!("Removed the `jot meter` status line from {PATH}.")
        );
    }

    #[test]
    fn uninstall_after_install_leaves_the_other_keys() {
        let installed = install(path(), Some(OTHER_KEYS), false).unwrap();
        let removed = uninstall(path(), Some(written(&installed))).unwrap();
        let again = install(path(), Some(written(&removed)), false).unwrap();
        assert_eq!(written(&again), OTHER_KEYS_WITH_METER);
    }

    #[test]
    fn uninstall_leaves_someone_elses_status_line() {
        let plan = uninstall(path(), Some(SOMEONE_ELSES)).unwrap();
        assert_eq!(plan.settings, None);
        assert_eq!(
            plan.message,
            format!(
                "The status line in {PATH} is `~/.claude/statusline.sh`, not `jot meter`; \
                 left it as it is."
            )
        );
    }

    #[test]
    fn uninstall_without_a_status_line_changes_nothing() {
        for settings in [None, Some(OTHER_KEYS)] {
            let plan = uninstall(path(), settings).unwrap();
            assert_eq!(plan.settings, None);
            assert_eq!(
                plan.message,
                format!("{PATH} sets no status line; nothing to remove.")
            );
        }
    }
}
