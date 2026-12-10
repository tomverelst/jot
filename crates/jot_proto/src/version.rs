//! Whether the `jot` binary and the plugin that runs it are the same
//! version, and the warning when they are not.
//!
//! The plugin wires the hooks that run `jot hook`, so the two ship together:
//! a newer plugin may wire an event the binary does not handle yet, an older
//! one may miss one the binary needs. The caller passes both versions in
//! [`Inputs`], and [`Intent::plan`](crate::Intent::plan) ends with
//! [`warn_once`]: a `systemMessage` the first time a session runs a hook with
//! the two apart. It never blocks anything.

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use crate::hook::{Inputs, Plan};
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

/// The warning for a binary at `binary` run by a plugin at `plugin`, or
/// `None` when they are the same version. It says which to update, when the
/// versions say which is older.
fn mismatch(binary: &str, plugin: &str) -> Option<String> {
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
/// `systemMessage`, with an effect, last, that records it was shown.
/// Without a session id or a plugin version there is nothing to compare or
/// to key on, and `plan` comes back as it was.
pub(crate) fn warn_once(
    mut plan: Plan,
    records: &Records,
    session_id: Option<&str>,
    inputs: Inputs<'_>,
) -> Plan {
    let (Some(session_id), Some(plugin)) = (session_id, inputs.plugin_version) else {
        return plan;
    };
    let binary = inputs.binary_version;
    let Some(message) = mismatch(binary, plugin) else {
        return plan;
    };
    let warning = VersionWarning {
        session_id: session_id.to_owned(),
        binary: binary.to_owned(),
        plugin: plugin.to_owned(),
        created: inputs.now,
    };
    if records
        .live_warning(inputs.pid, inputs.now)
        .is_some_and(|shown| shown.covers(&warning))
    {
        return plan;
    }
    plan.effects.push(Effect::WarnVersion {
        pid: inputs.pid,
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
    use jot_claude_hooks::{Event, Output, SessionSource, SessionStart, Stop};

    use super::*;
    use crate::brief::EXPIRY;
    use crate::hook::Intent;
    use crate::record::Stored;

    const OLD: &str = "0.1.0";
    const NEW: &str = "0.2.0";
    const NEWER: &str = "0.3.0";
    const PID: u32 = 4242;
    const NOW: u64 = 1_800_000_000;
    const SESSION: &str = "bb9ea4b7-b092-4c84-8211-f5f4c83e378e";
    const CLEARED_SESSION: &str = "b7e328a0-1170-45a9-8afb-85703e72b91d";
    const PROMPT_ID: &str = "5040fff0-ae2c-4e21-a7dc-d1140ff1bfc9";
    /// Why a pending turn could not be read.
    const CORRUPT: &str = "parsing /store/pending/4242.json: EOF";

    /// The warning for a binary at `OLD` and a plugin at `NEW`.
    const OLD_BINARY: &str = "jot: the jot binary is 0.1.0 but the plugin is 0.2.0; they ship \
         together. Update the binary to 0.2.0: download it from \
         https://github.com/tomverelst/jot/releases/tag/v0.2.0, or run `cargo install --locked \
         --git https://github.com/tomverelst/jot --tag v0.2.0 jot`.";

    /// The warning for a binary at `NEW` and a plugin at `OLD`.
    const OLD_PLUGIN: &str = "jot: the jot binary is 0.2.0 but the plugin is 0.1.0; they ship \
         together. Update the plugin to 0.2.0: run `claude plugin marketplace update jot` and \
         `claude plugin update jot@jot`, then restart Claude Code.";

    /// A hook in `SESSION` of process `PID` at `NOW`, with these versions.
    fn inputs<'a>(binary: &'a str, plugin: Option<&'a str>) -> Inputs<'a> {
        Inputs {
            pid: PID,
            process_started: None,
            now: NOW,
            nanos: 0,
            binary_version: binary,
            plugin_version: plugin,
        }
    }

    /// A turn's `Stop` with no `/jot` turn pending: on its own, no plan.
    fn stop() -> Intent {
        Intent::from_event(Event::Stop(Stop {
            session_id: SESSION.to_owned(),
            prompt_id: Some(PROMPT_ID.to_owned()),
            last_assistant_message: Some("done".to_owned()),
        }))
    }

    /// The record a warning about a binary at `OLD` and a plugin at `plugin`
    /// leaves.
    fn warning(session_id: &str, plugin: &str, created: u64) -> VersionWarning {
        VersionWarning {
            session_id: session_id.to_owned(),
            binary: OLD.to_owned(),
            plugin: plugin.to_owned(),
            created,
        }
    }

    fn warned(record: Result<VersionWarning, String>) -> Records {
        Records {
            warned: vec![Stored { id: PID, record }],
            ..Records::default()
        }
    }

    /// The plan of `stop()` when it warns about `OLD` and `NEW`, with
    /// `message` shown.
    fn warned_plan(message: &str) -> Plan {
        Plan {
            effects: vec![Effect::WarnVersion {
                pid: PID,
                warning: warning(SESSION, NEW, NOW),
            }],
            output: Some(Output::message(message)),
        }
    }

    #[test]
    fn equal_versions_say_nothing() {
        assert_eq!(
            stop().plan(&Records::default(), inputs(OLD, Some(OLD))),
            Plan::default()
        );
    }

    #[test]
    fn an_older_binary_is_told_to_update_the_binary() {
        assert_eq!(
            stop().plan(&Records::default(), inputs(OLD, Some(NEW))),
            warned_plan(OLD_BINARY)
        );
    }

    #[test]
    fn an_older_plugin_is_told_to_update_the_plugin() {
        let plan = stop().plan(&Records::default(), inputs(NEW, Some(OLD)));
        assert_eq!(plan.output, Some(Output::message(OLD_PLUGIN)));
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
        for (binary, plugin) in [("0.2.0-rc.1", NEW), ("dev", OLD)] {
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
    fn a_session_already_warned_is_not_warned_again() {
        let records = warned(Ok(warning(SESSION, NEW, NOW - 1)));
        assert_eq!(
            stop().plan(&records, inputs(OLD, Some(NEW))),
            Plan::default()
        );
    }

    #[test]
    fn a_new_session_an_expired_or_unreadable_record_or_new_versions_warn_again() {
        for records in [
            warned(Ok(warning(CLEARED_SESSION, NEW, NOW))),
            warned(Ok(warning(SESSION, NEW, NOW - EXPIRY.as_secs()))),
            warned(Err("parsing warned/4242.json: EOF".to_owned())),
            warned(Ok(warning(SESSION, NEWER, NOW))),
        ] {
            assert_eq!(
                stop().plan(&records, inputs(OLD, Some(NEW))),
                warned_plan(OLD_BINARY),
                "{records:?}"
            );
        }
    }

    #[test]
    fn the_session_after_clear_is_warned_again() {
        let clear = Intent::from_event(Event::SessionStart(SessionStart {
            session_id: Some(CLEARED_SESSION.to_owned()),
            source: SessionSource::Clear,
        }));
        let records = warned(Ok(warning(SESSION, NEW, NOW)));
        assert_eq!(
            clear.plan(&records, inputs(OLD, Some(NEW))),
            Plan {
                effects: vec![Effect::WarnVersion {
                    pid: PID,
                    warning: warning(CLEARED_SESSION, NEW, NOW),
                }],
                output: Some(Output::message(OLD_BINARY)),
            }
        );
    }

    #[test]
    fn the_warning_follows_a_message_the_plan_already_shows() {
        let records = Records {
            pending: vec![Stored {
                id: PID,
                record: Err(CORRUPT.to_owned()),
            }],
            ..Records::default()
        };
        assert_eq!(
            stop().plan(&records, inputs(OLD, Some(NEW))),
            warned_plan(&format!("jot: {CORRUPT}\n{OLD_BINARY}"))
        );
    }

    #[test]
    fn the_warning_never_blocks() {
        let drop = Intent::Drop {
            session_id: SESSION.to_owned(),
        };
        let plan = drop.plan(&Records::default(), inputs(OLD, Some(NEW)));
        let output = plan.output.unwrap();
        assert_eq!(
            output,
            Output {
                system_message: Some(OLD_BINARY.to_owned()),
                ..Output::block("jot: no brief is waiting; the next /clear is a normal clear.")
            },
            "/jot drop blocks on its own; the warning adds no block"
        );
        let warned_only = stop().plan(&Records::default(), inputs(OLD, Some(NEW)));
        assert_eq!(warned_only.output.unwrap().decision, None);
    }

    #[test]
    fn an_unknown_plugin_version_or_session_leaves_the_plan_alone() {
        assert_eq!(
            stop().plan(&Records::default(), inputs(OLD, None)),
            Plan::default()
        );
        let clear_without_session = Intent::from_event(Event::SessionStart(SessionStart {
            session_id: None,
            source: SessionSource::Clear,
        }));
        assert_eq!(
            clear_without_session.plan(&Records::default(), inputs(OLD, Some(NEW))),
            Plan::default()
        );
        let ignored = Intent::from_event(Event::Other);
        assert_eq!(
            ignored.plan(&Records::default(), inputs(OLD, Some(NEW))),
            Plan::default()
        );
    }
}
