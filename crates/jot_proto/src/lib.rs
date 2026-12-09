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
//! A hook run, from the caller's side:
//!
//! 1. [`Intent::from_event`] on the parsed event.
//! 2. When [`Intent::prunes`], list the store into a [`Snapshot`] and apply
//!    [`Snapshot::prune`].
//! 3. Read what [`Intent::lookup`] names into a [`State`].
//! 4. Pick the first of [`BriefId::candidates`] the store has no brief under.
//! 5. Apply the [`Plan`] from [`Intent::plan`] and print its output; on an
//!    error in steps 3 to 5, print what [`Intent::failure`] returns.

mod brief;
pub mod command;
mod hook;
mod level;
mod record;
mod request;

pub use crate::brief::{Age, Brief, BriefId, InvalidId, Turn, Waiting};
pub use crate::hook::{Inputs, Intent, Lookup, Plan, State};
pub use crate::level::{Level, NotALevel};
pub use crate::record::{Effect, Key, Kind, Record, Snapshot, Stored};
