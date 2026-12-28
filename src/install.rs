//! `jot install` and `jot uninstall`: read Claude Code's settings file, find
//! where the store keeps its recalls, let [`jot_proto::install`] decide,
//! write what it returns in one go and hand back what to print.

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use anyhow::{Context, Result, bail};
use jot_proto::install::{self, SettingsPlan};
use jot_store::Store;

/// The owner's write bit in a file's mode.
const OWNER_WRITE: u32 = 0o200;

/// What `jot install` or `jot uninstall` did, to print.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsReport {
    /// What is done, or was so already; one message per item.
    pub done: Vec<String>,
    /// What was asked for and is not done, and why.
    pub refused: Vec<String>,
}

/// `jot install`: in the settings file at `settings`, set `jot meter` as the
/// status line (with `force`, over someone else's) and allow Claude Code to
/// read the recalls in `store` without asking.
///
/// # Errors
///
/// When the file cannot be read or written, its folder does not exist, or
/// it does not hold settings of the shape expected. Then neither is set.
pub fn install(settings: &Path, store: &Store, force: bool) -> Result<SettingsReport> {
    let text = read_settings(settings)?;
    let plan = install::install(settings, text.as_deref(), recall_rule(store), force)?;
    apply(settings, plan)
}

/// `jot uninstall`: remove both from the settings file at `settings`, as far
/// as they are `jot`'s.
///
/// # Errors
///
/// As for [`install()`].
pub fn uninstall(settings: &Path, store: &Store) -> Result<SettingsReport> {
    let text = read_settings(settings)?;
    // Without a rule for this store, `jot install` added none.
    let rule = recall_rule(store).ok();
    let plan = install::uninstall(settings, text.as_deref(), rule.as_deref())?;
    apply(settings, plan)
}

/// The rule that allows reading the recalls in `store`.
fn recall_rule(store: &Store) -> Result<String> {
    install::recall_rule(&store.resolved_recall_folder()?)
}

/// The settings file's text, or `None` when there is none.
fn read_settings(settings: &Path) -> Result<Option<String>> {
    match fs::read_to_string(settings) {
        Ok(text) => Ok(Some(text)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err).with_context(|| format!("reading {}", settings.display())),
    }
}

/// Write the plan's settings, if any, and return what to print. A missing
/// folder is not created: it more likely means `$CLAUDE_CONFIG_DIR` names
/// the wrong place than that Claude Code has never run.
fn apply(settings: &Path, plan: SettingsPlan) -> Result<SettingsReport> {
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
    Ok(SettingsReport {
        done: plan.done,
        refused: plan.refused,
    })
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

    /// The meter in an odd layout.
    const METER_ODD_LAYOUT: &str =
        r#"{"statusLine":{"type":"command","command":"jot meter"},"theme":"dark"}"#;

    /// A store in `dir`, which `jot install` does not create.
    fn store_in(dir: &TempDir) -> Store {
        Store::new(dir.path().join("jot"))
    }

    fn settings_in(dir: &TempDir) -> std::path::PathBuf {
        dir.path().join("settings.json")
    }

    #[test]
    fn install_writes_and_uninstall_removes() {
        let dir = tempfile::tempdir().unwrap();
        let settings = settings_in(&dir);
        fs::write(&settings, ODD_LAYOUT).unwrap();
        let store = store_in(&dir);
        install(&settings, &store, false).unwrap();
        let installed = fs::read_to_string(&settings).unwrap();
        assert!(installed.contains("jot meter"), "{installed}");
        assert!(installed.contains("/jot/recall/**)"), "{installed}");
        assert!(!dir.path().join("jot").exists());

        install(&settings, &store, false).unwrap();
        assert_eq!(fs::read_to_string(&settings).unwrap(), installed);

        uninstall(&settings, &store).unwrap();
        let removed = fs::read_to_string(&settings).unwrap();
        assert!(!removed.contains("jot"), "{removed}");
        assert!(removed.contains("dark"), "{removed}");
    }

    #[test]
    fn a_plan_that_changes_nothing_leaves_the_file_byte_for_byte() {
        let dir = tempfile::tempdir().unwrap();
        let settings = settings_in(&dir);
        let rule = recall_rule(&store_in(&dir)).unwrap();
        let installed = METER_ODD_LAYOUT.replacen(
            '{',
            &format!("{{\"permissions\":{{\"allow\":[\"{rule}\"]}},"),
            1,
        );
        fs::write(&settings, &installed).unwrap();
        install(&settings, &store_in(&dir), false).unwrap();
        assert_eq!(fs::read_to_string(&settings).unwrap(), installed);
        fs::write(&settings, ODD_LAYOUT).unwrap();
        uninstall(&settings, &store_in(&dir)).unwrap();
        assert_eq!(fs::read_to_string(&settings).unwrap(), ODD_LAYOUT);
    }

    /// Read-only for everyone.
    const READ_ONLY: u32 = 0o444;

    fn install_without_force(settings: &Path, store: &Store) -> Result<SettingsReport> {
        install(settings, store, false)
    }

    #[test]
    fn a_read_only_file_is_left_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let settings = settings_in(&dir);
        for (before, run) in [
            (
                ODD_LAYOUT,
                install_without_force as fn(&Path, &Store) -> Result<SettingsReport>,
            ),
            (METER_ODD_LAYOUT, uninstall),
        ] {
            fs::write(&settings, before).unwrap();
            fs::set_permissions(&settings, fs::Permissions::from_mode(READ_ONLY)).unwrap();
            let err = run(&settings, &store_in(&dir)).unwrap_err();
            assert!(err.to_string().contains("is read-only"), "{err:#}");
            assert_eq!(fs::read_to_string(&settings).unwrap(), before);
            fs::remove_file(&settings).unwrap();
        }
    }

    #[test]
    fn a_missing_folder_is_not_created() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("no-such-config");
        let err = install(&folder.join("settings.json"), &store_in(&dir), false).unwrap_err();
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
        uninstall(&settings, &store_in(&dir)).unwrap();
        assert!(!settings.exists());
    }
}
