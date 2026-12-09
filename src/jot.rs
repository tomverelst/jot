//! [`Jot`]: the store, the hook core and a clock, wired together.

use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::brief::{Brief, ListedBrief, Listing};
use crate::clock::Clock;
use crate::hook::{Event, Inputs, Intent, Output};
use crate::store::{Store, worktree_key};

/// Environment variable Claude Code sets for its hooks to the pid of the
/// Claude Code process.
const CLAUDE_PID_ENV: &str = "CLAUDE_PID";

/// Every operation `jot` offers, over one store and one clock.
#[derive(Debug, Clone)]
pub struct Jot {
    store: Store,
    clock: Clock,
}

impl Jot {
    /// `jot` over `store`, telling time by `clock`.
    #[must_use]
    pub fn new(store: Store, clock: Clock) -> Self {
        Self { store, clock }
    }

    /// `jot` as the process environment sets it up: the default store and
    /// the system clock.
    ///
    /// # Errors
    ///
    /// When neither `JOT_DIR` nor `HOME` names a place for the store.
    pub fn from_env() -> Result<Self> {
        Ok(Self::new(Store::new(Store::default_root()?), Clock::System))
    }

    /// Act on one hook event in Claude Code process `pid` and return the
    /// output to print, if any.
    ///
    /// # Errors
    ///
    /// When the store cannot be read or written, except for `/jot drop` and
    /// `/jot load`, which answer that with a reason in the output.
    pub fn hook(&self, pid: u32, event: Event) -> Result<Option<Output>> {
        let mut intent = Intent::from_event(event);
        if let Intent::Write { worktree, .. } = &mut intent {
            *worktree = worktree_key(worktree);
        }
        let now = self.clock.now();
        if intent.prunes() {
            self.store.prune(now)?;
        }
        self.plan_and_apply(&intent, pid, now)
            .or_else(|err| intent.failure(err))
    }

    /// Load what `intent` needs, plan, apply the effects, return the output.
    fn plan_and_apply(&self, intent: &Intent, pid: u32, now: u64) -> Result<Option<Output>> {
        let state = self.store.load(pid, &intent.lookup())?;
        let new_id = self.store.fresh_id(pid, now)?;
        let plan = intent.plan(state, Inputs { pid, now, new_id });
        self.store.apply(pid, &plan.effects)?;
        Ok(plan.output)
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
            .map(|brief| ListedBrief {
                waiting: waiting.contains(&brief.id),
                brief,
            })
            .collect();
        Ok(Listing {
            worktree,
            listed_at: now,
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
/// The hook runs for the Claude process in `$CLAUDE_PID`, which Claude Code
/// sets for its hooks, falling back to the parent process: the hook's shell
/// execs `jot hook`, so that is Claude Code too.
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
            event => jot()?.hook(claude_pid(), event),
        });
    outcome.unwrap_or_else(|err| Some(Output::message(format!("jot: {err:#}"))))
}

/// The Claude Code process this hook runs for.
fn claude_pid() -> u32 {
    std::env::var(CLAUDE_PID_ENV)
        .ok()
        .and_then(|pid| pid.trim().parse().ok())
        .unwrap_or_else(std::os::unix::process::parent_id)
}
