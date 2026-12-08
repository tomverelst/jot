//! `jot`: compress a long Claude Code session into a short handoff brief,
//! `/clear`, and carry on in a fresh session.
//!
//! The Claude Code plugin in `plugin/` is config only; every hook it wires runs
//! `jot hook`, and all logic lives in this crate. The `jot` binary parses the
//! command line and prints what [`Jot`] returns.
//!
//! The crate is sans-io at its core: `hook` decides what an event does from
//! the event, the little state it needs, and the time, and returns a plan.
//! `store` is the edge that reads that state from files and applies the
//! plan, and [`Jot`] wires the two to a [`Clock`].
//!
//! Errors are `anyhow` throughout: no caller branches on what went wrong. The
//! binary prints them, and a hook turns them into a message for the user.

mod brief;
mod clock;
mod format;
mod hook;
mod jot;
mod level;
mod meter;
mod recall;
mod store;

pub use crate::brief::Brief;
pub use crate::clock::Clock;
pub use crate::format::{Listed, Listing};
pub use crate::hook::{Decision, Event, HookSpecificOutput, Output};
pub use crate::jot::{Jot, run_hook};
pub use crate::level::Level;
pub use crate::store::Store;
