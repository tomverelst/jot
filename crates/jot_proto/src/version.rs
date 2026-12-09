//! Whether the `jot` binary and the plugin that runs it are the same
//! version, and the warning when they are not.
//!
//! The plugin wires the hooks that run `jot hook`, so the two ship together:
//! a newer plugin may wire an event the binary does not handle yet, an older
//! one may miss one the binary needs. The binary reads the plugin's version
//! from its manifest, and [`warn_once`] adds a `systemMessage` to the hook's
//! output the first time a session runs a hook with the two apart. It never
//! blocks anything.

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use crate::hook::Plan;
use crate::record::{Effect, Records};

/// Where releases and install instructions live.
const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");

/// That Claude Code process `pid` was warned the binary and the plugin
/// differ, in which session and about which versions. Keyed by the pid; a
/// new session in the process (after `/clear`) is warned again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionWarning {
    /// The session that was warned.
    pub session_id: String,
    /// The binary's version.
    pub binary: String,
    /// The plugin's version.
    pub plugin: String,
    /// When the warning was shown, in seconds since the Unix epoch.
    pub created: u64,
}

impl VersionWarning {
    /// Whether this warning is the one `other` would show: same session,
    /// same versions.
    fn covers(&self, other: &Self) -> bool {
        self.session_id == other.session_id
            && self.binary == other.binary
            && self.plugin == other.plugin
    }
}

/// What one hook run knows about the versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VersionCheck<'a> {
    /// The Claude Code process the hook runs for.
    pub pid: u32,
    /// The session the event belongs to, when it names one.
    pub session_id: Option<&'a str>,
    /// The current time, in seconds since the Unix epoch.
    pub now: u64,
    /// The binary's own version.
    pub binary: &'a str,
    /// The plugin's version, when its manifest could be read.
    pub plugin: Option<&'a str>,
}

/// The warning for a binary at `binary` run by a plugin at `plugin`, or
/// `None` when they are the same version. It says which to update, when the
/// versions say which is older.
#[must_use]
pub fn mismatch(binary: &str, plugin: &str) -> Option<String> {
    if binary == plugin {
        return None;
    }
    let fix = match order(binary, plugin) {
        Some(Ordering::Less) => format!(
            "Update the binary to {plugin}: download it from \
             {REPOSITORY}/releases/tag/v{plugin}, or run \
             `cargo install --locked --git {REPOSITORY} --tag v{plugin} jot`."
        ),
        Some(Ordering::Greater) => format!(
            "Update the plugin to {binary}: run `claude plugin marketplace update jot` and \
             `claude plugin update jot@jot`, then restart Claude Code."
        ),
        Some(Ordering::Equal) | None => {
            format!("Install the same version of both, as {REPOSITORY}#install describes.")
        }
    };
    Some(format!(
        "jot: the jot binary is {binary} but the plugin is {plugin}; they ship together. {fix}"
    ))
}

/// `plan`, plus the [`mismatch`] warning when the versions differ and this
/// session has not been shown it yet: appended to the output's
/// `systemMessage`, with an effect that records it was shown. Without a
/// session id or a plugin version there is nothing to compare or to key
/// on, and `plan` comes back as it was.
#[must_use]
pub fn warn_once(mut plan: Plan, records: &Records, check: VersionCheck<'_>) -> Plan {
    let (Some(session_id), Some(plugin)) = (check.session_id, check.plugin) else {
        return plan;
    };
    let Some(message) = mismatch(check.binary, plugin) else {
        return plan;
    };
    let warning = VersionWarning {
        session_id: session_id.to_owned(),
        binary: check.binary.to_owned(),
        plugin: plugin.to_owned(),
        created: check.now,
    };
    if records
        .live_warning(check.pid, check.now)
        .is_some_and(|shown| shown.covers(&warning))
    {
        return plan;
    }
    plan.effects.push(Effect::WarnVersion {
        pid: check.pid,
        warning,
    });
    let mut output = plan.output.take().unwrap_or_default();
    output.system_message = Some(match output.system_message.take() {
        Some(shown) => format!("{shown}\n{message}"),
        None => message,
    });
    plan.output = Some(output);
    plan
}

/// How `binary` compares to `plugin` by their numeric release parts
/// (`1.2.3` of `1.2.3-rc.1`), or `None` when either is not numeric.
fn order(binary: &str, plugin: &str) -> Option<Ordering> {
    Some(release(binary)?.cmp(&release(plugin)?))
}

fn release(version: &str) -> Option<Vec<u64>> {
    version
        .split(['-', '+'])
        .next()?
        .split('.')
        .map(|part| part.parse().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use jot_claude_hooks::Output;

    use super::*;
    use crate::brief::EXPIRY;
    use crate::record::{Key, Stored};

    const OLD: &str = "0.1.0";
    const NEW: &str = "0.2.0";
    const PID: u32 = 4242;
    const NOW: u64 = 1_800_000_000;
    const SESSION: &str = "bb9ea4b7-b092-4c84-8211-f5f4c83e378e";
    const CLEARED_SESSION: &str = "b7e328a0-1170-45a9-8afb-85703e72b91d";
    const SAVED: &str = "jot: saved brief abc123.";

    /// The warning for a binary at `OLD` and a plugin at `NEW`.
    const OLD_BINARY: &str = "jot: the jot binary is 0.1.0 but the plugin is 0.2.0; they ship \
         together. Update the binary to 0.2.0: download it from \
         https://github.com/tomverelst/jot/releases/tag/v0.2.0, or run `cargo install --locked \
         --git https://github.com/tomverelst/jot --tag v0.2.0 jot`.";

    /// A hook in `SESSION` of process `PID` at `NOW`, the binary at `OLD`.
    fn check(plugin: Option<&str>) -> VersionCheck<'_> {
        VersionCheck {
            pid: PID,
            session_id: Some(SESSION),
            now: NOW,
            binary: OLD,
            plugin,
        }
    }

    /// The record `check(Some(NEW))` leaves.
    fn warning(session_id: &str, created: u64) -> VersionWarning {
        VersionWarning {
            session_id: session_id.to_owned(),
            binary: OLD.to_owned(),
            plugin: NEW.to_owned(),
            created,
        }
    }

    fn warned(record: Result<VersionWarning, String>) -> Records {
        Records {
            warned: vec![Stored { id: PID, record }],
            ..Records::default()
        }
    }

    /// The plan `warn_once` makes when it warns, on top of `output`.
    fn warned_plan(output: Output) -> Plan {
        Plan {
            effects: vec![Effect::WarnVersion {
                pid: PID,
                warning: warning(SESSION, NOW),
            }],
            output: Some(output),
        }
    }

    #[test]
    fn equal_versions_say_nothing() {
        assert_eq!(mismatch(OLD, OLD), None);
    }

    #[test]
    fn an_older_binary_is_told_to_update_the_binary() {
        assert_eq!(mismatch(OLD, NEW).as_deref(), Some(OLD_BINARY));
    }

    #[test]
    fn an_older_plugin_is_told_to_update_the_plugin() {
        assert_eq!(
            mismatch(NEW, OLD).as_deref(),
            Some(
                "jot: the jot binary is 0.2.0 but the plugin is 0.1.0; they ship together. \
                 Update the plugin to 0.2.0: run `claude plugin marketplace update jot` and \
                 `claude plugin update jot@jot`, then restart Claude Code."
            )
        );
    }

    #[test]
    fn versions_without_an_order_ask_for_the_same_version_of_both() {
        let expected = |binary: &str, plugin: &str| {
            format!(
                "jot: the jot binary is {binary} but the plugin is {plugin}; they ship \
                 together. Install the same version of both, as \
                 https://github.com/tomverelst/jot#install describes."
            )
        };
        for (binary, plugin) in [("0.2.0-rc.1", "0.2.0"), ("dev", OLD)] {
            assert_eq!(
                mismatch(binary, plugin),
                Some(expected(binary, plugin)),
                "{binary} {plugin}"
            );
        }
    }

    #[test]
    fn versions_compare_by_number_not_text() {
        assert_eq!(order("0.10.0", "0.9.0"), Some(Ordering::Greater));
        assert_eq!(order("1.0.0+build", "1.0.0"), Some(Ordering::Equal));
        assert_eq!(order("1.x", "1.0"), None);
    }

    #[test]
    fn the_first_hook_of_a_session_warns_and_records_it() {
        assert_eq!(
            warn_once(Plan::default(), &Records::default(), check(Some(NEW))),
            warned_plan(Output::message(OLD_BINARY))
        );
    }

    #[test]
    fn the_warning_follows_a_message_the_plan_already_shows() {
        let plan = Plan {
            effects: Vec::new(),
            output: Some(Output::message(SAVED)),
        };
        assert_eq!(
            warn_once(plan, &Records::default(), check(Some(NEW))),
            warned_plan(Output::message(format!("{SAVED}\n{OLD_BINARY}")))
        );
    }

    #[test]
    fn a_session_already_warned_is_not_warned_again() {
        let records = warned(Ok(warning(SESSION, NOW - 1)));
        assert_eq!(
            warn_once(Plan::default(), &records, check(Some(NEW))),
            Plan::default()
        );
    }

    #[test]
    fn a_new_session_an_expired_or_unreadable_record_or_new_versions_warn_again() {
        let other_versions = VersionWarning {
            plugin: "0.3.0".to_owned(),
            ..warning(SESSION, NOW)
        };
        for records in [
            warned(Ok(warning(CLEARED_SESSION, NOW))),
            warned(Ok(warning(SESSION, NOW - EXPIRY.as_secs()))),
            warned(Err("parsing warned/4242.json: EOF".to_owned())),
            warned(Ok(other_versions)),
        ] {
            assert_eq!(
                warn_once(Plan::default(), &records, check(Some(NEW))),
                warned_plan(Output::message(OLD_BINARY)),
                "{records:?}"
            );
        }
    }

    #[test]
    fn matching_or_unknown_versions_leave_the_plan_alone() {
        let plan = Plan {
            effects: vec![Effect::Remove(Key::Waiting(PID))],
            output: Some(Output::message(SAVED)),
        };
        let no_session = VersionCheck {
            session_id: None,
            ..check(Some(NEW))
        };
        for check in [check(Some(OLD)), check(None), no_session] {
            assert_eq!(
                warn_once(plan.clone(), &Records::default(), check),
                plan,
                "{check:?}"
            );
        }
    }
}
