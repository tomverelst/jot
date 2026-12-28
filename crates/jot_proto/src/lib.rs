//! Every decision `jot` makes, sans-io.
//!
//! This crate holds the briefs and their levels, ids and expiry; the `/jot`
//! request and the instructions the model gets; and, for each hook event
//! and CLI command, the plan of what to change and what to print. It never
//! touches files, the environment, processes, the network, the clock or
//! the terminal: the caller passes in what it read and the time, and applies
//! the [`Effect`]s it gets back. `clippy.toml` in this crate's folder makes
//! any such call a lint error.
//!
//! A hook run, from the caller's side: read every record in the store into
//! [`Records`] (everything expires within two days, so there are few), call
//! [`Intent::plan`] with the pid and start time of the Claude Code process,
//! the time and some entropy in [`Inputs`], apply the plan's [`Effect`]s in
//! order and print its output. On an error
//! reading or applying, print what [`Intent::failure`] returns. The `jot ls`,
//! `jot show` and `jot drop` commands in [`command`] take the records too.
//! [`Inputs`] also carry the binary's and the plugin's versions: the plan
//! warns once per session when they differ. [`dirs`] picks where files are from the
//! environment the caller passes in. [`meter`] measures the context window
//! for `jot meter` from the status line's input and, when that says nothing,
//! the transcript. [`install`] sets or removes `jot meter` as the status
//! line, and the rule that allows reading recalls, in Claude Code's settings,
//! from the text the caller read.
//! [`recall`] makes the searchable copy of a brief's conversation from the
//! transcript.

mod brief;
pub mod command;
pub mod dirs;
mod hook;
pub mod install;
mod level;
pub mod meter;
pub mod recall;
mod record;
mod request;
mod version;

pub use crate::brief::{Age, Brief, BriefId, InvalidId, StartTime, Turn, Waiting};
pub use crate::hook::{Inputs, Intent, Plan};
pub use crate::level::{Level, NotALevel};
pub use crate::record::{Effect, Key, Kind, Recall, Record, Records, Stored, UnfinishedRecall};
pub use crate::version::VersionWarning;
