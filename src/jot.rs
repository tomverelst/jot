//! [`Jot`]: the driver. It reads every record from the store, hands them to
//! `jot_proto` with the time, applies the effects it gets back and returns
//! what to print.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use jot_claude_hooks::{Event, Output};
use jot_proto::command::{self, Listing};
use jot_proto::version::{self, VersionCheck};
use jot_proto::{Brief, Effect, Inputs, Intent, Key, Records, Turn, VersionWarning, Waiting};
use jot_store::Store;

use crate::clock::Clock;

/// This binary's version, which the plugin's should equal.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Every operation `jot` offers, over one store and one clock.
#[derive(Debug, Clone)]
pub struct Jot {
    store: Store,
    clock: Clock,
    plugin_version: Option<String>,
}

impl Jot {
    /// `jot` over `store`, telling time by `clock`.
    #[must_use]
    pub fn new(store: Store, clock: Clock) -> Self {
        Self {
            store,
            clock,
            plugin_version: None,
        }
    }

    /// The same `jot`, run by a plugin at `version`: a hook warns once per
    /// session when it differs from this binary's.
    #[must_use]
    pub fn with_plugin_version(self, version: Option<String>) -> Self {
        Self {
            plugin_version: version,
            ..self
        }
    }

    /// Act on one hook event in Claude Code process `pid` and return the
    /// output to print, if any.
    ///
    /// # Errors
    ///
    /// When the store cannot be read or written, except for `/jot drop` and
    /// `/jot load`, which answer that with a reason in the output.
    pub fn hook(&self, pid: u32, mut event: Event) -> Result<Option<Output>> {
        if let Event::UserPromptExpansion(expansion) = &mut event {
            expansion.cwd = worktree_key(&expansion.cwd);
        }
        let session_id = event.session_id().map(str::to_owned);
        let intent = Intent::from_event(event);
        let now = self.clock.now();
        let inputs = Inputs {
            pid,
            now: now.as_secs(),
            nanos: now.subsec_nanos(),
        };
        let check = VersionCheck {
            pid,
            session_id: session_id.as_deref(),
            now: inputs.now,
            binary: VERSION,
            plugin: self.plugin_version.as_deref(),
        };
        self.records()
            .and_then(|records| {
                let plan = version::warn_once(intent.plan(&records, inputs), &records, check);
                self.apply(&plan.effects)?;
                Ok(plan.output)
            })
            .or_else(|err| intent.failure(err))
    }

    /// `jot ls`: the briefs written in `cwd`, newest first.
    ///
    /// # Errors
    ///
    /// When the store cannot be read or pruned.
    pub fn list(&self, cwd: &Path) -> Result<Listing> {
        let now = self.clock.now().as_secs();
        let (effects, listing) = command::list(&worktree_key(cwd), &self.records()?, now);
        self.apply(&effects)?;
        Ok(listing)
    }

    /// `jot show <id>`: the brief.
    ///
    /// # Errors
    ///
    /// When there is no such unexpired brief or the id is malformed.
    pub fn show(&self, id: &str) -> Result<Brief> {
        command::show(id, &self.records()?, self.clock.now().as_secs())
    }

    /// `jot drop <id>`: delete the brief.
    ///
    /// # Errors
    ///
    /// When there is no such brief or the id is malformed.
    pub fn discard(&self, id: &str) -> Result<()> {
        self.apply(&[command::discard(id, &self.records()?)?])
    }

    /// Every record in the store.
    fn records(&self) -> Result<Records> {
        Ok(Records {
            briefs: self.store.list()?,
            waiting: self.store.list()?,
            pending: self.store.list()?,
            warned: self.store.list()?,
        })
    }

    /// Apply effects, in order.
    fn apply(&self, effects: &[Effect]) -> Result<()> {
        for effect in effects {
            match effect {
                Effect::BeginTurn { pid, turn } => self.store.write(pid, turn)?,
                Effect::SaveBrief(brief) => self.store.write(&brief.id, brief)?,
                Effect::SetWaiting { pid, waiting } => self.store.write(pid, waiting)?,
                Effect::WarnVersion { pid, warning } => self.store.write(pid, warning)?,
                Effect::Remove(Key::Brief(id)) => {
                    self.store.remove::<Brief>(id)?;
                }
                Effect::Remove(Key::Waiting(pid)) => {
                    self.store.remove::<Waiting>(pid)?;
                }
                Effect::Remove(Key::Pending(pid)) => {
                    self.store.remove::<Turn>(pid)?;
                }
                Effect::Remove(Key::VersionWarning(pid)) => {
                    self.store.remove::<VersionWarning>(pid)?;
                }
            }
        }
        Ok(())
    }
}

/// Run one hook for Claude Code process `pid`: read the payload from
/// `input`, act on it with the `Jot` that `jot` builds, and return the output
/// to print, if any. `jot` is only called for an event `jot` handles.
///
/// A hook must never break the user's session, so this never fails: an error
/// becomes a `systemMessage` the user sees, and the caller exits 0. Exit 2
/// would block the prompt and any other code is only visible in debug output.
pub fn run_hook(
    mut input: impl Read,
    pid: u32,
    jot: impl FnOnce() -> Result<Jot>,
) -> Option<Output> {
    let mut payload = String::new();
    let outcome = input
        .read_to_string(&mut payload)
        .context("reading the hook payload")
        .and_then(|_| Event::parse(&payload).context("parsing the hook payload"))
        .and_then(|event| match event {
            Event::Other => Ok(None),
            event => jot()?.hook(pid, event),
        });
    outcome.unwrap_or_else(|err| Some(Output::message(format!("jot: {err:#}"))))
}

/// The folder a session runs in, as the store keys it: resolved through
/// symlinks (macOS reports `/tmp` as `/private/tmp`), or as given when it
/// cannot be resolved.
fn worktree_key(cwd: &Path) -> PathBuf {
    fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_owned())
}
