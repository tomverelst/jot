//! [`Jot`]: the driver. It reads what `jot_proto` asks for from the store,
//! hands it over with the time, and applies the plan it gets back.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use jot_claude_hooks::{Event, Output};
use jot_proto::command::{self, Listing};
use jot_proto::{
    Brief, BriefId, Effect, Inputs, Intent, Key, Lookup, Snapshot, State, Turn, Waiting,
};
use jot_store::Store;

use crate::clock::Clock;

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
        let intent = Intent::from_event(event);
        let now = self.clock.now();
        if intent.prunes() {
            self.prune(now.as_secs())?;
        }
        self.plan_and_apply(&intent, pid, now)
            .or_else(|err| intent.failure(err))
    }

    /// Load what `intent` needs, plan, apply the effects, return the output.
    fn plan_and_apply(&self, intent: &Intent, pid: u32, now: Duration) -> Result<Option<Output>> {
        let state = self.load(pid, &intent.lookup())?;
        let new_id = self.fresh_id(pid, now)?;
        let inputs = Inputs {
            pid,
            now: now.as_secs(),
            new_id,
        };
        let plan = intent.plan(state, inputs);
        self.apply(&plan.effects)?;
        Ok(plan.output)
    }

    /// Read what `lookup` asks for about Claude process `pid`, as stored.
    fn load(&self, pid: u32, lookup: &Lookup) -> Result<State> {
        let mut state = State::default();
        match lookup {
            Lookup::Nothing => {}
            Lookup::PendingTurn => state.pending = self.store.read::<Turn>(&pid)?,
            Lookup::Waiting => state.waiting = self.store.read::<Waiting>(&pid)?,
            Lookup::WaitingBrief => {
                state.waiting = self.store.read::<Waiting>(&pid)?;
                if let Some(waiting) = &state.waiting {
                    match self.store.read::<Brief>(&waiting.id) {
                        Ok(brief) => state.brief = brief,
                        Err(err) => state.unreadable_brief = Some(format!("{err:#}")),
                    }
                }
            }
            Lookup::Brief(id) => state.brief = self.store.read::<Brief>(id)?,
        }
        Ok(state)
    }

    /// The first candidate id no brief in the store has.
    fn fresh_id(&self, pid: u32, now: Duration) -> Result<BriefId> {
        for id in BriefId::candidates(now.as_secs(), now.subsec_nanos(), pid) {
            if !self.store.exists::<Brief>(&id)? {
                return Ok(id);
            }
        }
        bail!(
            "could not find a free brief id in {}",
            self.store.root().display()
        )
    }

    /// Apply a plan's effects, in order.
    fn apply(&self, effects: &[Effect]) -> Result<()> {
        for effect in effects {
            match effect {
                Effect::BeginTurn { pid, turn } => self.store.write(pid, turn)?,
                Effect::SaveBrief(brief) => self.store.write(&brief.id, brief)?,
                Effect::SetWaiting { pid, waiting } => self.store.write(pid, waiting)?,
                Effect::Remove(Key::Brief(id)) => {
                    self.store.remove::<Brief>(id)?;
                }
                Effect::Remove(Key::Waiting(pid)) => {
                    self.store.remove::<Waiting>(pid)?;
                }
                Effect::Remove(Key::Pending(pid)) => {
                    self.store.remove::<Turn>(pid)?;
                }
            }
        }
        Ok(())
    }

    /// Sweep out expired and corrupt records; returns the store as it was
    /// listed.
    fn prune(&self, now: u64) -> Result<Snapshot> {
        let snapshot = Snapshot {
            briefs: self.store.list()?,
            waiting: self.store.list()?,
            pending: self.store.list()?,
        };
        self.apply(&snapshot.prune(now))?;
        Ok(snapshot)
    }

    /// `jot ls`: the briefs written in `cwd`, newest first.
    ///
    /// # Errors
    ///
    /// When the store cannot be read or pruned.
    pub fn list(&self, cwd: &Path) -> Result<Listing> {
        let now = self.clock.now().as_secs();
        let snapshot = self.prune(now)?;
        Ok(command::list(&worktree_key(cwd), &snapshot, now))
    }

    /// `jot show <id>`: the brief.
    ///
    /// # Errors
    ///
    /// When there is no such unexpired brief or the id is malformed.
    pub fn show(&self, id: &str) -> Result<Brief> {
        let id: BriefId = id.parse()?;
        command::show(&id, self.store.read(&id)?, self.clock.now().as_secs())
    }

    /// `jot drop <id>`: delete the brief.
    ///
    /// # Errors
    ///
    /// When there is no such brief or the id is malformed.
    pub fn discard(&self, id: &str) -> Result<()> {
        let id: BriefId = id.parse()?;
        let effect = command::discard(&id, self.store.exists::<Brief>(&id)?)?;
        self.apply(&[effect])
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
