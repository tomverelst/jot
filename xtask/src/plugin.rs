//! The Claude Code plugin's manifests are well-formed and agree with each
//! other and with Cargo.toml.
//!
//! - `.claude-plugin/marketplace.json` names an owner and lists each plugin
//!   with a `source` that is a `./` path to a directory holding a plugin whose
//!   `plugin.json` has the same name.
//! - `plugin.json` has a kebab-case name, a description, and the crate's
//!   version (the plugin wires `jot hook`, so the two ship together).
//! - `hooks/hooks.json` wires each of [`REQUIRED_EVENTS`] to `jot hook`, uses
//!   only events Claude Code knows, and only `command` handlers.
//! - Every `skills/<name>/SKILL.md` has frontmatter with `name: <name>` and a
//!   `description`.
//!
//! Then `claude plugin validate --strict`, when the Claude Code CLI is on PATH.

use std::fs;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result};
use serde_json::Value;

use crate::cargo::{on_path, run};

/// The events `jot hook` handles; each must be wired.
const REQUIRED_EVENTS: &[&str] = &["UserPromptExpansion", "Stop", "SessionStart"];

/// Hook events Claude Code accepts (its hooks reference, checked against
/// Claude Code 2.1.339). A misspelled event is otherwise silently ignored.
const KNOWN_EVENTS: &[&str] = &[
    "Setup",
    "SessionStart",
    "SessionEnd",
    "InstructionsLoaded",
    "UserPromptSubmit",
    "UserPromptExpansion",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "PostToolBatch",
    "PermissionRequest",
    "PermissionDenied",
    "PreSkillShellCommand",
    "PreModelSwitch",
    "Notification",
    "Stop",
    "StopFailure",
    "SubagentStart",
    "SubagentStop",
    "TeammateIdle",
    "TaskCreated",
    "TaskCompleted",
    "PreCompact",
    "PostCompact",
    "ConfigChange",
    "CwdChanged",
    "FileChanged",
    "WorktreeCreate",
    "WorktreeRemove",
    "Elicitation",
    "ElicitationResult",
];

/// The command every hook runs.
const HOOK_COMMAND: &str = "jot hook";

/// `claude plugin validate --strict` over the marketplace and the plugin, when
/// the Claude Code CLI is installed. CI has no `claude`, so there a skip is
/// not a failure: the structural [`check`] above is what CI enforces.
pub fn claude_validate(root: &Path) -> Result<()> {
    if !on_path("claude") {
        println!("⊘ claude not installed, skipping `claude plugin validate --strict`.");
        return Ok(());
    }
    for target in [".", "./plugin"] {
        run(Command::new("claude")
            .current_dir(root)
            .args(["plugin", "validate", target, "--strict"]))?;
    }
    Ok(())
}

pub fn check(root: &Path) -> Result<Vec<String>> {
    let mut problems = Vec::new();
    let version = crate_version(&read(root, "Cargo.toml")?)
        .context("no `version` in Cargo.toml's [workspace.package]")?
        .to_owned();
    let marketplace = json(root, ".claude-plugin/marketplace.json")?;
    check_marketplace(&marketplace, &mut problems);

    for entry in marketplace
        .get("plugins")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let name = entry.get("name").and_then(Value::as_str).unwrap_or("?");
        let Some(dir) = entry
            .get("source")
            .and_then(Value::as_str)
            .and_then(|s| s.strip_prefix("./"))
        else {
            continue; // reported by check_marketplace
        };
        let plugin_root = root.join(dir);
        if !plugin_root.join(".claude-plugin/plugin.json").is_file() {
            problems.push(format!(
                "plugin `{name}`: no {dir}/.claude-plugin/plugin.json"
            ));
            continue;
        }
        let manifest = json(&plugin_root, ".claude-plugin/plugin.json")?;
        check_plugin(&manifest, name, &version, &mut problems);
        if plugin_root.join("hooks/hooks.json").is_file() {
            check_hooks(&json(&plugin_root, "hooks/hooks.json")?, &mut problems);
        } else {
            problems.push(format!("plugin `{name}`: no hooks/hooks.json"));
        }
        check_skills(&plugin_root, &mut problems)?;
    }
    Ok(problems)
}

fn check_marketplace(marketplace: &Value, problems: &mut Vec<String>) {
    if !marketplace
        .get("name")
        .and_then(Value::as_str)
        .is_some_and(is_kebab)
    {
        problems.push("marketplace.json: `name` must be a kebab-case string".to_owned());
    }
    if marketplace
        .get("owner")
        .and_then(|o| o.get("name"))
        .and_then(Value::as_str)
        .is_none()
    {
        problems.push("marketplace.json: `owner.name` is required".to_owned());
    }
    let plugins = marketplace.get("plugins").and_then(Value::as_array);
    if plugins.is_none_or(Vec::is_empty) {
        problems.push("marketplace.json: `plugins` must list at least one plugin".to_owned());
    }
    for (i, entry) in plugins.into_iter().flatten().enumerate() {
        if entry.get("name").and_then(Value::as_str).is_none() {
            problems.push(format!("marketplace.json: plugins[{i}] has no `name`"));
        }
        let source = entry.get("source").and_then(Value::as_str);
        if !source.is_some_and(|s| s.starts_with("./") && !s.contains("..")) {
            problems.push(format!(
                "marketplace.json: plugins[{i}].source must be a `./` path inside the repository"
            ));
        }
        if entry.get("version").is_some() {
            problems.push(format!(
                "marketplace.json: plugins[{i}] sets `version`; keep it in plugin.json only"
            ));
        }
    }
}

fn check_plugin(manifest: &Value, listed_as: &str, version: &str, problems: &mut Vec<String>) {
    let name = manifest.get("name").and_then(Value::as_str);
    if !name.is_some_and(is_kebab) {
        problems.push("plugin.json: `name` must be a kebab-case string".to_owned());
    } else if name != Some(listed_as) {
        problems.push(format!(
            "plugin.json: name {name:?} but marketplace.json lists `{listed_as}`"
        ));
    }
    if manifest
        .get("description")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty)
    {
        problems.push("plugin.json: `description` is required".to_owned());
    }
    let declared = manifest.get("version").and_then(Value::as_str);
    if declared != Some(version) {
        problems.push(format!(
            "plugin.json: version {declared:?} but Cargo.toml has `{version}`; they ship together"
        ));
    }
}

fn check_hooks(hooks: &Value, problems: &mut Vec<String>) {
    let Some(events) = hooks.get("hooks").and_then(Value::as_object) else {
        problems.push("hooks.json: no top-level `hooks` object".to_owned());
        return;
    };
    for event in REQUIRED_EVENTS {
        if !events.contains_key(*event) {
            problems.push(format!("hooks.json: `{event}` is not wired"));
        }
    }
    for (event, groups) in events {
        if !KNOWN_EVENTS.contains(&event.as_str()) {
            problems.push(format!(
                "hooks.json: `{event}` is not a Claude Code hook event"
            ));
        }
        let groups = groups.as_array().map_or(&[][..], Vec::as_slice);
        if groups.is_empty() {
            problems.push(format!("hooks.json: `{event}` has no matcher groups"));
        }
        for group in groups {
            let handlers = group
                .get("hooks")
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice);
            if handlers.is_empty() {
                problems.push(format!(
                    "hooks.json: a `{event}` group has no `hooks` array"
                ));
            }
            for handler in handlers {
                if handler.get("type").and_then(Value::as_str) != Some("command") {
                    problems.push(format!(
                        "hooks.json: a `{event}` handler is not `type: command`"
                    ));
                }
                if handler.get("command").and_then(Value::as_str) != Some(HOOK_COMMAND) {
                    problems.push(format!(
                        "hooks.json: a `{event}` handler does not run `{HOOK_COMMAND}`"
                    ));
                }
            }
        }
    }
}

fn check_skills(plugin_root: &Path, problems: &mut Vec<String>) -> Result<()> {
    let skills = plugin_root.join("skills");
    if !skills.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(&skills).context("listing skills/")? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let dir = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path().join("SKILL.md");
        let Ok(text) = fs::read_to_string(&path) else {
            problems.push(format!("skill `{dir}`: no SKILL.md"));
            continue;
        };
        check_skill(&dir, &text, problems);
    }
    Ok(())
}

fn check_skill(dir: &str, text: &str, problems: &mut Vec<String>) {
    let Some(frontmatter) = frontmatter(text) else {
        problems.push(format!("skill `{dir}`: SKILL.md has no `---` frontmatter"));
        return;
    };
    let field = |key: &str| {
        frontmatter.lines().find_map(|line| {
            let value = line.strip_prefix(key)?.strip_prefix(':')?.trim();
            Some(value.trim_matches('"'))
        })
    };
    if field("name") != Some(dir) {
        problems.push(format!("skill `{dir}`: frontmatter `name` must be `{dir}`"));
    }
    if field("description").is_none_or(str::is_empty) {
        problems.push(format!(
            "skill `{dir}`: frontmatter `description` is required"
        ));
    }
}

fn frontmatter(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("---\n")?;
    let end = rest.find("\n---")?;
    rest.get(..end)
}

/// The `version` under `[workspace.package]`.
pub fn crate_version(manifest: &str) -> Option<&str> {
    let section = manifest.split("[workspace.package]").nth(1)?;
    let section = section.split("\n[").next()?;
    section.lines().find_map(|line| {
        let value = line
            .trim()
            .strip_prefix("version")?
            .trim_start()
            .strip_prefix('=')?;
        Some(value.trim().trim_matches('"'))
    })
}

fn is_kebab(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && !name.ends_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn read(root: &Path, path: &str) -> Result<String> {
    fs::read_to_string(root.join(path)).with_context(|| format!("reading {path}"))
}

fn json(root: &Path, path: &str) -> Result<Value> {
    serde_json::from_str(&read(root, path)?).with_context(|| format!("parsing {path}"))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    const MARKETPLACE: &str = include_str!("../../.claude-plugin/marketplace.json");
    const PLUGIN: &str = include_str!("../../plugin/.claude-plugin/plugin.json");
    const HOOKS: &str = include_str!("../../plugin/hooks/hooks.json");
    const SKILL: &str = include_str!("../../plugin/skills/jot/SKILL.md");

    fn parse(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn real_tree_passes() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        assert_eq!(check(root).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn marketplace_source_outside_repo() {
        let mut marketplace = parse(MARKETPLACE);
        marketplace["plugins"][0]["source"] = json!("../elsewhere");
        let mut problems = Vec::new();
        check_marketplace(&marketplace, &mut problems);
        assert!(
            problems.iter().any(|p| p.contains("source must be")),
            "{problems:?}"
        );
    }

    #[test]
    fn plugin_version_drift() {
        let mut problems = Vec::new();
        check_plugin(&parse(PLUGIN), "jot", "9.9.9", &mut problems);
        assert!(problems.iter().any(|p| p.contains("9.9.9")), "{problems:?}");
    }

    #[test]
    fn plugin_name_differs_from_listing() {
        let mut problems = Vec::new();
        check_plugin(&parse(PLUGIN), "other", "0.1.0", &mut problems);
        assert!(
            problems.iter().any(|p| p.contains("lists `other`")),
            "{problems:?}"
        );
    }

    #[test]
    fn misspelled_hook_event() {
        let hooks = HOOKS.replacen("\"Stop\"", "\"OnStop\"", 1);
        assert_ne!(hooks, HOOKS);
        let mut problems = Vec::new();
        check_hooks(&parse(&hooks), &mut problems);
        assert!(
            problems.iter().any(|p| p.contains("`OnStop` is not")),
            "{problems:?}"
        );
        assert!(
            problems.iter().any(|p| p.contains("`Stop` is not wired")),
            "{problems:?}"
        );
    }

    #[test]
    fn hook_runs_something_else() {
        let hooks = HOOKS.replacen("\"jot hook\"", "\"jot hooks\"", 1);
        assert_ne!(hooks, HOOKS);
        let mut problems = Vec::new();
        check_hooks(&parse(&hooks), &mut problems);
        assert!(
            problems.iter().any(|p| p.contains("does not run")),
            "{problems:?}"
        );
    }

    #[test]
    fn skill_name_mismatch() {
        let mut problems = Vec::new();
        check_skill("other", SKILL, &mut problems);
        assert!(
            problems.iter().any(|p| p.contains("must be `other`")),
            "{problems:?}"
        );
    }

    #[test]
    fn skill_without_frontmatter() {
        let mut problems = Vec::new();
        check_skill("jot", "# jot\n", &mut problems);
        assert!(
            problems.iter().any(|p| p.contains("no `---` frontmatter")),
            "{problems:?}"
        );
    }

    #[test]
    fn reads_workspace_version() {
        let manifest =
            "[workspace]\n[workspace.package]\nversion = \"1.2.3\"\n[package]\nversion = \"0\"\n";
        assert_eq!(crate_version(manifest), Some("1.2.3"));
    }
}
