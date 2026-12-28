//! `jot`: compress a long Claude Code session into a short handoff brief,
//! `/clear`, and carry on in a fresh session.
//!
//! The Claude Code plugin in `plugin/` is config only; every hook it wires runs
//! `jot hook`. The work is split across crates:
//!
//! - `jot_claude_hooks`: Claude Code's hook payloads and replies, and its
//!   status line input.
//! - `jot_claude_transcript`: Claude Code's session transcripts.
//! - `jot_proto`: every decision, sans-io: event or command in, plan out.
//! - `jot_store`: the records as files.
//! - this crate: the driver, [`Jot`], which feeds the store's records and
//!   the [`Clock`]'s time to `jot_proto` and applies its plans; and the
//!   binary, which builds a `Jot`, runs one command and prints the result;
//!   [`ClaudeProcess`], the pid and start time a hook runs for; and
//!   [`read_context_use`], which reads what `jot meter` shows; and
//!   [`install()`] and [`uninstall`], which set and remove it as the status
//!   line in Claude Code's settings, with the rule that allows reading recalls.
//!
//! Errors are `anyhow` throughout: no caller branches on what went wrong. The
//! binary prints them, and a hook turns them into a message for the user.

mod clock;
mod install;
mod jot;
mod meter;
mod process;
mod tail;

pub use crate::clock::Clock;
pub use crate::install::{SettingsReport, install, uninstall};
pub use crate::jot::{Jot, run_hook};
pub use crate::meter::read_context_use;
pub use crate::process::ClaudeProcess;
