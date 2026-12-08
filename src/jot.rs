//! [`Jot`]: the store, the hook core and a clock, wired for one Claude Code
//! process.

use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::brief::Brief;
use crate::clock::Clock;
use crate::format::{Listed, Listing};
use crate::hook::{Event, Intent, Output};
use crate::store::{Store, worktree_key};

/// Environment variable Claude Code sets for its hooks to the pid of the
/// Claude Code process.
const CLAUDE_PID_ENV: &str = "CLAUDE_PID";

/// `jot` for one Claude Code process: every operation the CLI offers.
#[derive(Debug, Clone)]
pub struct Jot {
    store: Store,
    pid: u32,
    clock: Clock,
}

impl Jot {
    /// `jot` over `store`, for Claude process `pid`, telling time by `clock`.
    #[must_use]
    pub fn new(store: Store, pid: u32, clock: Clock) -> Self {
        Self { store, pid, clock }
    }

    /// `jot` as the process environment sets it up: the default store, the
    /// Claude pid and the system clock.
    ///
    /// The Claude process is `$CLAUDE_PID`, which Claude Code sets for its
    /// hooks, falling back to the parent process: the hook's shell execs
    /// `jot hook`, so that is Claude Code too.
    ///
    /// # Errors
    ///
    /// When neither `JOT_DIR` nor `HOME` names a place for the store.
    pub fn from_env() -> Result<Self> {
        let pid = std::env::var(CLAUDE_PID_ENV)
            .ok()
            .and_then(|pid| pid.trim().parse().ok())
            .unwrap_or_else(std::os::unix::process::parent_id);
        Ok(Self::new(
            Store::new(Store::default_root()?),
            pid,
            Clock::System,
        ))
    }

    /// Act on one hook event and return the output to print, if any.
    ///
    /// # Errors
    ///
    /// When the store cannot be read or written, except for `/jot drop` and
    /// `/jot load`, which answer that with a reason in the output.
    pub fn hook(&self, event: Event) -> Result<Option<Output>> {
        let mut intent = Intent::from_event(event);
        if let Intent::Write { worktree, .. } = &mut intent {
            *worktree = worktree_key(worktree);
        }
        let now = self.clock.now();
        if intent.prunes() {
            self.store.prune(now)?;
        }
        let planned = self
            .store
            .load(self.pid, &intent.lookup(), now)
            .and_then(|state| {
                let plan = intent.plan(state, self.pid, now);
                self.store.apply(self.pid, &plan.effects)?;
                Ok(plan.output)
            });
        planned.or_else(|err| intent.failure(err))
    }

    /// `jot ls`: the briefs written in `cwd`, newest first.
    ///
    /// # Errors
    ///
    /// When the store cannot be read or pruned.
    pub fn list(&self, cwd: &Path) -> Result<Listing> {
        let now = self.clock.now();
        self.store.prune(now)?;
        let worktree = worktree_key(cwd);
        let waiting = self.store.waiting_ids(now)?;
        let briefs = self
            .store
            .list(&worktree, now)?
            .into_iter()
            .map(|brief| Listed {
                waiting: waiting.contains(&brief.id),
                brief,
            })
            .collect();
        Ok(Listing {
            worktree,
            now,
            briefs,
        })
    }

    /// `jot show <id>`: the brief.
    ///
    /// # Errors
    ///
    /// When there is no such unexpired brief or the id is malformed.
    pub fn show(&self, id: &str) -> Result<Brief> {
        self.store
            .get(id, self.clock.now())?
            .with_context(|| format!("no brief `{id}`; `jot ls` lists this folder's briefs"))
    }

    /// `jot drop <id>`: delete the brief.
    ///
    /// # Errors
    ///
    /// When there is no such brief or the id is malformed.
    pub fn discard(&self, id: &str) -> Result<()> {
        if !self.store.remove(id)? {
            bail!("no brief `{id}`; `jot ls` lists this folder's briefs");
        }
        Ok(())
    }
}

/// Run one hook: read the payload from `input`, act on it with the `Jot`
/// that `jot` builds, and return the output to print, if any. `jot` is only
/// called for an event `jot` handles.
///
/// A hook must never break the user's session, so this never fails: an error
/// becomes a `systemMessage` the user sees, and the caller exits 0. Exit 2
/// would block the prompt and any other code is only visible in debug output.
pub fn run_hook(mut input: impl Read, jot: impl FnOnce() -> Result<Jot>) -> Option<Output> {
    let mut payload = String::new();
    let outcome = input
        .read_to_string(&mut payload)
        .context("reading the hook payload")
        .and_then(|_| Event::parse(&payload))
        .and_then(|event| match event {
            Event::Other => Ok(None),
            event => jot()?.hook(event),
        });
    outcome.unwrap_or_else(|err| Some(Output::message(format!("jot: {err:#}"))))
}
