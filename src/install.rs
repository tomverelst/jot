//! `jot install` and `jot uninstall`: read Claude Code's settings file, let
//! [`jot_proto::install`] decide, write what it returns and hand back what to
//! print.

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use anyhow::{Context, Result, bail};
use jot_proto::install::{self, SettingsPlan};

/// The owner's write bit in a file's mode.
const OWNER_WRITE: u32 = 0o200;

/// `jot install`: set `jot meter` as the status line in the settings file at
/// `settings`; with `force`, over someone else's. Returns what to print.
///
/// # Errors
///
/// When the file cannot be read or written, its folder does not exist, or
/// the plan refuses.
pub fn install(settings: &Path, force: bool) -> Result<String> {
    let text = read_settings(settings)?;
    let plan = install::install(settings, text.as_deref(), force)?;
    apply(settings, plan)
}

/// `jot uninstall`: remove the `jot meter` status line from the settings
/// file at `settings`. Returns what to print.
///
/// # Errors
///
/// When the file cannot be read or written, or does not hold a JSON object.
pub fn uninstall(settings: &Path) -> Result<String> {
    let text = read_settings(settings)?;
    let plan = install::uninstall(settings, text.as_deref())?;
    apply(settings, plan)
}

/// The settings file's text, or `None` when there is none.
fn read_settings(settings: &Path) -> Result<Option<String>> {
    match fs::read_to_string(settings) {
        Ok(text) => Ok(Some(text)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err).with_context(|| format!("reading {}", settings.display())),
    }
}

/// Write the plan's settings, if any, and return its message. A missing
/// folder is not created: it more likely means `$CLAUDE_CONFIG_DIR` names
/// the wrong place than that Claude Code has never run.
fn apply(settings: &Path, plan: SettingsPlan) -> Result<String> {
    if let Some(text) = plan.settings {
        if let Some(folder) = settings.parent().filter(|folder| !folder.is_dir()) {
            bail!(
                "{} does not exist; is Claude Code's configuration folder somewhere else?",
                folder.display()
            );
        }
        if is_read_only(settings)? {
            bail!(
                "{} is read-only; jot left it as it is. Make it writable to let jot change it",
                settings.display()
            );
        }
        jot_store::replace_file(settings, &text)?;
    }
    Ok(plan.message)
}

/// Whether the file at `settings` exists and its owner may not write it: the
/// user made it read-only, which `jot` respects. A symlink is judged by the
/// file it points to.
fn is_read_only(settings: &Path) -> Result<bool> {
    match fs::metadata(settings) {
        Ok(meta) => Ok(meta.permissions().mode() & OWNER_WRITE == 0),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err).with_context(|| format!("reading {}", settings.display())),
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    /// Settings with an odd layout and no status line.
    const ODD_LAYOUT: &str = "{ \"theme\":\"dark\" }";

    /// [`ODD_LAYOUT`] with the meter.
    const ODD_LAYOUT_WITH_METER: &str = r#"{
  "theme": "dark",
  "statusLine": {
    "type": "command",
    "command": "jot meter"
  }
}
"#;

    /// The meter in an odd layout.
    const METER_ODD_LAYOUT: &str =
        r#"{"statusLine":{"type":"command","command":"jot meter"},"theme":"dark"}"#;

    fn settings_in(dir: &TempDir) -> std::path::PathBuf {
        dir.path().join("settings.json")
    }

    #[test]
    fn install_writes_and_uninstall_removes() {
        let dir = tempfile::tempdir().unwrap();
        let settings = settings_in(&dir);
        fs::write(&settings, ODD_LAYOUT).unwrap();
        install(&settings, false).unwrap();
        assert_eq!(
            fs::read_to_string(&settings).unwrap(),
            ODD_LAYOUT_WITH_METER
        );
        uninstall(&settings).unwrap();
        assert_eq!(
            fs::read_to_string(&settings).unwrap(),
            "{\n  \"theme\": \"dark\"\n}\n"
        );
    }

    #[test]
    fn a_plan_that_changes_nothing_leaves_the_file_byte_for_byte() {
        let dir = tempfile::tempdir().unwrap();
        let settings = settings_in(&dir);
        fs::write(&settings, METER_ODD_LAYOUT).unwrap();
        install(&settings, false).unwrap();
        assert_eq!(fs::read_to_string(&settings).unwrap(), METER_ODD_LAYOUT);
        fs::write(&settings, ODD_LAYOUT).unwrap();
        uninstall(&settings).unwrap();
        assert_eq!(fs::read_to_string(&settings).unwrap(), ODD_LAYOUT);
    }

    /// Read-only for everyone.
    const READ_ONLY: u32 = 0o444;

    fn install_without_force(settings: &Path) -> Result<String> {
        install(settings, false)
    }

    #[test]
    fn a_read_only_file_is_left_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let settings = settings_in(&dir);
        for (before, run) in [
            (
                ODD_LAYOUT,
                install_without_force as fn(&Path) -> Result<String>,
            ),
            (METER_ODD_LAYOUT, uninstall),
        ] {
            fs::write(&settings, before).unwrap();
            fs::set_permissions(&settings, fs::Permissions::from_mode(READ_ONLY)).unwrap();
            let err = run(&settings).unwrap_err();
            assert!(err.to_string().contains("is read-only"), "{err:#}");
            assert_eq!(fs::read_to_string(&settings).unwrap(), before);
            fs::remove_file(&settings).unwrap();
        }
    }

    #[test]
    fn a_missing_folder_is_not_created() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("no-such-config");
        let err = install(&folder.join("settings.json"), false).unwrap_err();
        assert!(
            err.to_string().starts_with(&folder.display().to_string()),
            "{err:#}"
        );
        assert!(!folder.exists());
    }

    #[test]
    fn uninstall_without_a_file_creates_none() {
        let dir = tempfile::tempdir().unwrap();
        let settings = settings_in(&dir);
        uninstall(&settings).unwrap();
        assert!(!settings.exists());
    }
}
