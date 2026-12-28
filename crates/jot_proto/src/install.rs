//! `jot install` and `jot uninstall`: set or remove, in Claude Code's user
//! settings, `jot meter` as the status line and the permission rule that lets
//! Claude read recalls without asking.
//!
//! The caller reads the settings file (`None` when it does not exist), calls
//! [`install`] or [`uninstall`] with the [`recall_rule`] of its store, writes
//! [`SettingsPlan::settings`] when it is there, and prints the rest of the
//! plan. Nothing here touches the file.
//!
//! The two settings are independent: what stands in the way of one does not
//! stop the other. Settings that do not have the shape Claude Code expects
//! are refused whole.
//!
//! The settings are JSON. The rest of the file is kept, in its key order, and
//! written back with two-space indentation and a trailing newline, as Claude
//! Code writes it; whitespace and number spellings such as `1e3` come out
//! normalised; an integer beyond 64 bits, or a decimal with more digits than
//! an `f64` holds, is rounded. An empty file counts as no settings. A plan
//! that changes nothing has no text to write, so running either command twice
//! writes once.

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

/// The settings key of the permission rules.
const PERMISSIONS_KEY: &str = "permissions";

/// The key under [`PERMISSIONS_KEY`] of the rules for what runs without
/// asking.
const ALLOW_KEY: &str = "allow";

/// How every [`recall_rule`] starts: `//` anchors a path at the root of the
/// file system, where one `/` would anchor it at the settings file's folder.
const RULE_START: &str = "Read(/";

/// How every [`recall_rule`] ends.
const RULE_END: &str = "/**)";

/// The recall folder's name, the last part of the path in a
/// [`recall_rule`].
const RECALL_FOLDER: &str = "/recall";

/// The characters that make a path in a rule mean more than that path:
/// Claude Code reads it as a gitignore pattern. Its documentation does not
/// say how to write one of these as itself, so a folder with one gets no
/// rule. Parentheses it documents as standing for themselves.
const PATTERN_CHARS: &[char] = &['*', '?', '[', ']', '{', '}', '\\'];

/// What to write to the settings file and what to print.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsPlan {
    /// The settings file's new text, or `None` when nothing changes.
    pub settings: Option<String>,
    /// What to tell the user, one message per item, once the text is written.
    pub done: Vec<String>,
    /// What was asked for and is not done, and why. The rest is.
    pub refused: Vec<String>,
}

/// The permission rule that lets Claude Code read everything in the folder of
/// recalls without asking: with its file tools, and with shell commands it
/// knows only read, such as `grep`.
///
/// `folder` must be absolute and resolved through symlinks: Claude Code
/// resolves the path it is about to read, and a rule that goes through a
/// symlink does not match that.
///
/// # Errors
///
/// When the path cannot be written in a rule as just itself.
pub fn recall_rule(folder: &Path) -> Result<String> {
    let shown = folder.display();
    let path = folder
        .to_str()
        .with_context(|| format!("{shown} is not valid UTF-8"))?;
    if !path.starts_with('/') {
        bail!("{shown} is not an absolute path");
    }
    if let Some(special) = path
        .chars()
        .find(|c| PATTERN_CHARS.contains(c) || c.is_control())
    {
        bail!(
            "{shown} contains {special:?}, which a permission rule may take for more than this \
             folder"
        );
    }
    Ok(format!("{RULE_START}{path}{RULE_END}"))
}

/// `jot install`: in the settings file at `path`, whose text is `settings`
/// (`None` when there is no file), set the status line to [`METER_COMMAND`]
/// and allow `rule`, the [`recall_rule`] or why there is none.
///
/// A status line that already runs `jot meter` is kept as it is, with any
/// other fields it has. Someone else's is replaced only with `force`, and
/// the message then holds it, so it can be put back; without, it is refused.
/// The rule goes after the ones already there, unless it is one of them.
///
/// # Errors
///
/// When the settings are not a JSON object, or their permissions are not of
/// the shape Claude Code expects.
pub fn install(
    path: &Path,
    settings: Option<&str>,
    rule: Result<String>,
    force: bool,
) -> Result<SettingsPlan> {
    let mut object = parse(path, settings)?;
    let mut done = Vec::new();
    let mut refused = Vec::new();
    let sets_meter = match set_meter(path, &mut object, force) {
        Ok(StatusLine {
            is_changed,
            message,
        }) => {
            done.push(message);
            is_changed
        }
        Err(err) => {
            refused.push(format!("{err:#}"));
            false
        }
    };
    let shown = path.display();
    let adds_rule = match rule {
        Ok(rule) => {
            let is_new = !allowed(&object).any(|allowed| *allowed == rule);
            let what = if is_new { "Added" } else { "There is already" };
            done.push(format!(
                "{what} the permission rule `{rule}` in {shown}: Claude Code does not ask \
                 before it reads the recalls."
            ));
            done.extend(other_recall_rules(path, &object, Some(&rule)));
            if is_new {
                add_rule(&mut object, rule);
            }
            is_new
        }
        Err(why) => {
            refused.push(format!(
                "no permission rule was added, so Claude Code may ask before it reads a \
                 recall: {why:#}"
            ));
            false
        }
    };
    Ok(SettingsPlan {
        settings: (sets_meter || adds_rule)
            .then(|| render(object))
            .transpose()?,
        done,
        refused,
    })
}

/// `jot uninstall`: from the settings file at `path`, whose text is
/// `settings` (`None` when there is no file), remove the status line when it
/// runs `jot meter`, and `rule`, the [`recall_rule`] `jot install` adds now
/// (`None` when it would add none).
///
/// Someone else's status line is left as it is: that is not an error, as
/// there is no `jot meter` to remove. So is a rule for another recall
/// folder, which may be one the store was in before, or not `jot`'s at all;
/// the user is told of it.
///
/// # Errors
///
/// When the settings are not a JSON object, or their permissions are not of
/// the shape Claude Code expects.
pub fn uninstall(path: &Path, settings: Option<&str>, rule: Option<&str>) -> Result<SettingsPlan> {
    let mut object = parse(path, settings)?;
    let status_line = remove_meter(path, &mut object);
    let mut done = vec![status_line.message];
    let shown = path.display();
    let removed = rule.filter(|rule| remove_rule(&mut object, rule));
    if let Some(rule) = removed {
        done.push(format!(
            "Removed the permission rule `{rule}` from {shown}."
        ));
        if allowed(&object).next().is_none() {
            done.push(format!(
                "`{PERMISSIONS_KEY}.{ALLOW_KEY}` in {shown} is empty now. It was left, as jot \
                 cannot tell whether it was there before; it allows nothing."
            ));
        }
    }
    done.extend(other_recall_rules(path, &object, rule));
    Ok(SettingsPlan {
        settings: (status_line.is_changed || removed.is_some())
            .then(|| render(object))
            .transpose()?,
        done,
        refused: Vec::new(),
    })
}

/// What became of the status line.
struct StatusLine {
    is_changed: bool,
    message: String,
}

/// Set the status line to [`METER_COMMAND`]; see [`install`].
///
/// # Errors
///
/// When it is someone else's and `force` is off.
fn set_meter(path: &Path, object: &mut Map<String, Value>, force: bool) -> Result<StatusLine> {
    let shown = path.display();
    let replaced = match object.get(STATUS_LINE_KEY) {
        None | Some(Value::Null) => None,
        Some(current) if is_meter(current) => {
            return Ok(StatusLine {
                is_changed: false,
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
    Ok(StatusLine {
        is_changed: true,
        message,
    })
}

/// Remove the status line when it runs `jot meter`.
fn remove_meter(path: &Path, object: &mut Map<String, Value>) -> StatusLine {
    let shown = path.display();
    let message = match object.get(STATUS_LINE_KEY) {
        None | Some(Value::Null) => format!("{shown} sets no status line; nothing to remove."),
        Some(current) if is_meter(current) => {
            object.shift_remove(STATUS_LINE_KEY);
            return StatusLine {
                is_changed: true,
                message: format!("Removed the `{METER_COMMAND}` status line from {shown}."),
            };
        }
        Some(current) => format!(
            "The status line in {shown} is {}, not `{METER_COMMAND}`; left it as it is.",
            describe(current)
        ),
    };
    StatusLine {
        is_changed: false,
        message,
    }
}

/// The rules in `permissions.allow`; none when either key is absent.
fn allowed(object: &Map<String, Value>) -> impl Iterator<Item = &Value> {
    object
        .get(PERMISSIONS_KEY)
        .and_then(|permissions| permissions.get(ALLOW_KEY))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

/// Add `rule` after the rules in `permissions.allow`, making either key when
/// it is absent. [`parse`] has checked what is there.
fn add_rule(object: &mut Map<String, Value>, rule: String) {
    let allow = object
        .entry(PERMISSIONS_KEY)
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .map(|permissions| permissions.entry(ALLOW_KEY).or_insert_with(|| json!([])))
        .and_then(Value::as_array_mut);
    if let Some(allow) = allow {
        allow.push(Value::String(rule));
    }
}

/// Remove `rule` from `permissions.allow`. Returns whether it was there.
fn remove_rule(object: &mut Map<String, Value>, rule: &str) -> bool {
    let Some(allow) = object
        .get_mut(PERMISSIONS_KEY)
        .and_then(|permissions| permissions.get_mut(ALLOW_KEY))
        .and_then(Value::as_array_mut)
    else {
        return false;
    };
    let before = allow.len();
    allow.retain(|allowed| *allowed != rule);
    allow.len() < before
}

/// Tells of the rules, other than `rule`, that allow reading a folder called
/// `recall`: `jot install` may have added them for a store that has moved
/// since. `None` when there are none.
fn other_recall_rules(
    path: &Path,
    object: &Map<String, Value>,
    rule: Option<&str>,
) -> Option<String> {
    let others: Vec<String> = allowed(object)
        .filter_map(Value::as_str)
        .filter(|allowed| Some(*allowed) != rule)
        .filter(|allowed| {
            allowed.starts_with(&format!("{RULE_START}/"))
                && allowed.ends_with(&format!("{RECALL_FOLDER}{RULE_END}"))
        })
        .map(|allowed| format!("  {allowed}"))
        .collect();
    (!others.is_empty()).then(|| {
        format!(
            "Left in {shown}, as jot cannot tell whether it added them for an earlier place of \
             its store; remove them by hand if so:\n{others}",
            shown = path.display(),
            others = others.join("\n")
        )
    })
}

/// The settings as an object: empty when there is no file, or only
/// whitespace in it.
///
/// # Errors
///
/// When they are not a JSON object, or `permissions` is there and not an
/// object, or `permissions.allow` is there and not an array.
fn parse(path: &Path, settings: Option<&str>) -> Result<Map<String, Value>> {
    let Some(text) = settings.filter(|text| !text.trim().is_empty()) else {
        return Ok(Map::new());
    };
    let shown = path.display();
    match serde_json::from_str(text)
        .with_context(|| format!("{shown} is not valid JSON; it was left as it is"))?
    {
        Value::Object(object) => {
            check_permissions(&object).with_context(|| format!("{shown} was left as it is"))?;
            Ok(object)
        }
        _ => bail!("{shown} does not hold a JSON object; it was left as it is"),
    }
}

fn check_permissions(object: &Map<String, Value>) -> Result<()> {
    let Some(permissions) = object.get(PERMISSIONS_KEY) else {
        return Ok(());
    };
    let Some(permissions) = permissions.as_object() else {
        bail!("`{PERMISSIONS_KEY}` is not an object");
    };
    if permissions
        .get(ALLOW_KEY)
        .is_some_and(|allow| !allow.is_array())
    {
        bail!("`{PERMISSIONS_KEY}.{ALLOW_KEY}` is not an array");
    }
    Ok(())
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
  },
  "permissions": {
    "allow": [
      "Read(//home/user/.claude/jot/recall/**)"
    ]
  }
}
"#;

    /// Only the meter.
    const ONLY_METER: &str = r#"{
  "statusLine": {
    "type": "command",
    "command": "jot meter"
  },
  "permissions": {
    "allow": [
      "Read(//home/user/.claude/jot/recall/**)"
    ]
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
  "model": "opus",
  "permissions": {
    "allow": [
      "Read(//home/user/.claude/jot/recall/**)"
    ]
  }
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

    /// The folder of recalls, and the rule for it.
    const FOLDER: &str = "/home/user/.claude/jot/recall";
    const RULE: &str = "Read(//home/user/.claude/jot/recall/**)";
    /// The rule for a folder the store was in before.
    const OLD_RULE: &str = "Read(//old/place/recall/**)";

    /// `jot install` with the rule for [`FOLDER`].
    fn install(path: &Path, settings: Option<&str>, force: bool) -> Result<SettingsPlan> {
        super::install(path, settings, recall_rule(Path::new(FOLDER)), force)
    }

    /// `jot uninstall` with the rule for [`FOLDER`].
    fn uninstall(path: &Path, settings: Option<&str>) -> Result<SettingsPlan> {
        super::uninstall(path, settings, Some(RULE))
    }

    /// The plan's text as JSON.
    fn json_of(plan: &SettingsPlan) -> Value {
        serde_json::from_str(written(plan)).unwrap()
    }

    fn written(plan: &SettingsPlan) -> &str {
        plan.settings.as_deref().unwrap()
    }

    #[test]
    fn no_file_gets_one_with_only_the_meter() {
        let plan = install(path(), None, false).unwrap();
        assert_eq!(written(&plan), ONLY_METER);
        assert_eq!(
            plan.done,
            [
                format!("Set the status line to `jot meter` in {PATH}."),
                format!(
                    "Added the permission rule `{RULE}` in {PATH}: Claude Code does not ask \
                     before it reads the recalls."
                ),
            ]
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
            second.done,
            [
                format!("The status line is already `jot meter` in {PATH}."),
                format!(
                    "There is already the permission rule `{RULE}` in {PATH}: Claude Code does not ask before it reads the recalls."
                ),
            ]
        );
    }

    #[test]
    fn the_meter_by_path_with_fields_is_kept_as_it_is() {
        let plan = install(path(), Some(METER_BY_PATH), true).unwrap();
        let before: Value = serde_json::from_str(METER_BY_PATH).unwrap();
        assert_eq!(json_of(&plan)[STATUS_LINE_KEY], before[STATUS_LINE_KEY]);
    }

    #[test]
    fn someone_elses_status_line_is_refused_and_the_rule_still_added() {
        let plan = install(path(), Some(SOMEONE_ELSES), false).unwrap();
        assert_eq!(
            plan.refused,
            [format!(
                "{PATH} already sets the status line to `~/.claude/statusline.sh`; \
                 `jot install --force` replaces it"
            )]
        );
        let mut expected: Value = serde_json::from_str(SOMEONE_ELSES).unwrap();
        expected[PERMISSIONS_KEY] = json!({ ALLOW_KEY: [RULE] });
        assert_eq!(json_of(&plan), expected);

        let again = install(path(), Some(written(&plan)), false).unwrap();
        assert_eq!(again.settings, None);
        assert_eq!(again.refused, plan.refused, "still said");
    }

    #[test]
    fn force_replaces_it_in_place_and_says_what_it_was() {
        let plan = install(path(), Some(SOMEONE_ELSES), true).unwrap();
        assert_eq!(written(&plan), SOMEONE_ELSES_REPLACED);
        assert_eq!(
            plan.done[0],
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
            let plan = install(path(), Some(other), false).unwrap();
            assert_eq!(plan.refused.len(), 1, "{other}");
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
            json_of(&plan).to_string(),
            r#"{"theme":"dark","model":"opus","permissions":{"allow":[]}}"#
        );
        assert_eq!(
            plan.done,
            [
                format!("Removed the `jot meter` status line from {PATH}."),
                format!("Removed the permission rule `{RULE}` from {PATH}."),
                format!(
                    "`permissions.allow` in {PATH} is empty now. It was left, as jot cannot \
                     tell whether it was there before; it allows nothing."
                ),
            ]
        );
    }

    #[test]
    fn uninstall_after_install_leaves_the_other_keys() {
        let installed = install(path(), Some(OTHER_KEYS), false).unwrap();
        let removed = uninstall(path(), Some(written(&installed))).unwrap();
        let again = install(path(), Some(written(&removed)), false).unwrap();
        assert_eq!(json_of(&again), json_of(&installed));
    }

    #[test]
    fn uninstall_leaves_someone_elses_status_line() {
        let plan = uninstall(path(), Some(SOMEONE_ELSES)).unwrap();
        assert_eq!(plan.settings, None);
        assert_eq!(
            plan.done[0],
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
                plan.done,
                [format!("{PATH} sets no status line; nothing to remove.")]
            );
        }
    }

    /// Settings with the meter, other permissions and rules around where
    /// jot's goes.
    const OTHER_RULES: &str = r#"{"permissions": {"deny": ["Read(./.env)"], "allow": ["Bash(ls *)", "Read(//old/place/recall/**)"], "defaultMode": "plan"}, "statusLine": {"type": "command", "command": "jot meter"}, "model": "opus"}"#;

    #[test]
    fn the_rule_goes_after_the_others_and_leaves_with_nothing_else_changed() {
        let installed = install(path(), Some(OTHER_RULES), false).unwrap();
        let before: Value = serde_json::from_str(OTHER_RULES).unwrap();
        assert_eq!(
            json_of(&installed).to_string(),
            before.to_string().replace(
                &format!("\"{OLD_RULE}\""),
                &format!("\"{OLD_RULE}\",\"{RULE}\"")
            ),
            "every other key and rule in its place"
        );

        let removed = uninstall(path(), Some(written(&installed))).unwrap();
        let rules = &json_of(&removed)[PERMISSIONS_KEY];
        assert_eq!(*rules, before[PERMISSIONS_KEY]);
    }

    #[test]
    fn a_rule_for_another_recall_folder_is_left_and_named() {
        for plan in [
            install(path(), Some(OTHER_RULES), false).unwrap(),
            uninstall(path(), Some(OTHER_RULES)).unwrap(),
            super::uninstall(path(), Some(OTHER_RULES), None).unwrap(),
        ] {
            let told = plan.done.last().unwrap();
            assert!(told.starts_with(&format!("Left in {PATH}")), "{told}");
            assert!(told.ends_with(&format!("\n  {OLD_RULE}")), "{told}");
            assert!(written(&plan).contains(OLD_RULE));
        }
    }

    #[test]
    fn a_folder_without_a_rule_still_gets_the_status_line() {
        let no_rule = recall_rule(Path::new("/odd*/recall"));
        let plan = super::install(path(), None, no_rule, false).unwrap();
        assert_eq!(json_of(&plan)[STATUS_LINE_KEY]["command"], METER_COMMAND);
        assert_eq!(json_of(&plan).get(PERMISSIONS_KEY), None);
        let [refused] = plan.refused.as_slice() else {
            panic!("{:?}", plan.refused);
        };
        assert!(
            refused.starts_with("no permission rule was added"),
            "{refused}"
        );
    }

    #[test]
    fn permissions_of_another_shape_are_refused_whole() {
        for (text, why) in [
            (r#"{"permissions": []}"#, "`permissions` is not an object"),
            (r#"{"permissions": null}"#, "`permissions` is not an object"),
            (
                r#"{"permissions": {"allow": "Read"}}"#,
                "`permissions.allow` is not an array",
            ),
            (
                r#"{"permissions": {"allow": null}}"#,
                "`permissions.allow` is not an array",
            ),
        ] {
            for err in [
                install(path(), Some(text), true).unwrap_err(),
                uninstall(path(), Some(text)).unwrap_err(),
            ] {
                assert_eq!(
                    format!("{err:#}"),
                    format!("{PATH} was left as it is: {why}")
                );
            }
        }
    }

    #[test]
    fn a_rule_is_only_for_a_path_that_stands_for_itself() {
        assert_eq!(recall_rule(Path::new(FOLDER)).unwrap(), RULE);
        assert_eq!(
            recall_rule(Path::new("/a b (2024)/é/recall")).unwrap(),
            "Read(//a b (2024)/é/recall/**)"
        );
        for odd in [
            "/a*/recall",
            "/a?/recall",
            "/[ab]/recall",
            "/a]/recall",
            "/{a,b}/recall",
            r"/a\/recall",
            "/a\n/recall",
            "relative/recall",
        ] {
            assert!(recall_rule(Path::new(odd)).is_err(), "{odd:?}");
        }
    }
}
