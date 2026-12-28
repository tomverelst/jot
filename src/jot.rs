//! [`Jot`]: the driver. It reads every record from the store, hands them to
//! `jot_proto` with the time, applies the effects it gets back and returns
//! what to print.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use jot_claude_hooks::{Event, Output};
use jot_proto::command::{self, Listing};
use jot_proto::{
    Brief, BriefId, Effect, Inputs, Intent, Key, Records, Turn, VersionWarning, Waiting, recall,
};
use jot_store::Store;

use crate::clock::Clock;
use crate::process::ClaudeProcess;
use crate::tail::read_tail;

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

    /// Act on one hook event in the `claude` process and return the output
    /// to print, if any.
    ///
    /// # Errors
    ///
    /// When the store cannot be read or written, except for `/jot drop` and
    /// `/jot load`, which answer that with a reason in the output.
    pub fn hook(&self, claude: ClaudeProcess, mut event: Event) -> Result<Option<Output>> {
        if let Event::UserPromptExpansion(expansion) = &mut event {
            expansion.cwd = worktree_key(&expansion.cwd);
        }
        let intent = Intent::from_event(event);
        let now = self.clock.now();
        let inputs = Inputs {
            pid: claude.pid,
            process_started: claude.started,
            now: now.as_secs(),
            nanos: now.subsec_nanos(),
            binary_version: VERSION,
            plugin_version: self.plugin_version.as_deref(),
        };
        self.records()
            .and_then(|records| {
                let plan = intent.plan(&records, inputs);
                let notice = self.apply(&plan.effects)?;
                Ok(plan.output_with(notice))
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
        let (effects, mut listing) = command::list(&worktree_key(cwd), &self.records()?, now);
        let notices: Vec<String> = listing
            .notice
            .into_iter()
            .chain(self.apply(&effects)?)
            .collect();
        listing.notice = joined(&notices);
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

    /// `jot drop <id>`: delete the brief, its recall and every live waiting
    /// pointer to it. Returns what to tell the user when the recall could not
    /// be deleted; the brief is gone then too.
    ///
    /// # Errors
    ///
    /// When there is no such brief or the id is malformed.
    pub fn discard(&self, id: &str) -> Result<Option<String>> {
        let now = self.clock.now().as_secs();
        self.apply(&command::discard(id, &self.records()?, now)?)
    }

    /// Every record in the store. Recalls that cannot be listed are no
    /// error: the records say why.
    fn records(&self) -> Result<Records> {
        // Before the briefs: see `Records::recalls`.
        let recalls = self
            .store
            .list_recalls()
            .and_then(|recalls| Ok((recalls, self.store.list_unfinished_recalls()?)));
        let ((recalls, unfinished_recalls), recalls_unread) = match recalls {
            Ok(recalls) => (recalls, None),
            Err(err) => (Default::default(), Some(format!("{err:#}"))),
        };
        Ok(Records {
            briefs: self.store.list()?,
            waiting: self.store.list()?,
            pending: self.store.list()?,
            warned: self.store.list()?,
            recalls,
            unfinished_recalls,
            recalls_unread,
        })
    }

    /// Apply effects, in order. Returns what to tell the user when a recall
    /// could not be written or deleted, which stops no other effect.
    fn apply(&self, effects: &[Effect]) -> Result<Option<String>> {
        let mut notices = Vec::new();
        for effect in effects {
            match effect {
                Effect::BeginTurn { pid, turn } => self.store.write(pid, turn)?,
                Effect::SaveBrief(brief) => self.store.write(&brief.id, brief)?,
                Effect::SetWaiting { pid, waiting } => self.store.write(pid, waiting)?,
                Effect::WarnVersion { pid, warning } => self.store.write(pid, warning)?,
                Effect::SaveRecall { id, transcript } => {
                    if let Err(err) = self.save_recall(id, transcript) {
                        notices.push(recall::not_saved(&err));
                    }
                }
                Effect::Remove(Key::Recall(id)) => {
                    if let Err(err) = self.store.remove_recall(id) {
                        notices.push(recall::not_removed(&err));
                    }
                }
                Effect::Remove(Key::UnfinishedRecall { id, pid }) => {
                    if let Err(err) = self.store.remove_unfinished_recall(id, *pid) {
                        notices.push(recall::not_removed(&err));
                    }
                }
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
                Effect::RemoveWaitingIfPointsAt { pid, brief } => {
                    self.store
                        .remove_if::<Waiting>(pid, |waiting| waiting.points_at(brief))?;
                }
            }
        }
        Ok(joined(&notices))
    }

    /// Write the recall of brief `id` from the end of the transcript.
    fn save_recall(&self, id: &BriefId, transcript: &Path) -> Result<()> {
        let tail = read_tail(transcript, recall::TRANSCRIPT_BYTES)
            .with_context(|| format!("reading {}", transcript.display()))?
            .with_context(|| format!("there is no {}", transcript.display()))?;
        let text = recall::text(&tail.text, tail.is_cut)
            .with_context(|| format!("found no conversation in {}", transcript.display()))?;
        self.store.write_recall(id, &text)
    }
}

/// The notices, one per line, or `None` when there are none.
fn joined(notices: &[String]) -> Option<String> {
    (!notices.is_empty()).then(|| notices.join("\n"))
}

/// Run one hook for the `claude` process: read the payload from
/// `input`, act on it with the `Jot` that `jot` builds, and return the output
/// to print, if any. `jot` is only called for an event `jot` handles.
///
/// A hook must never break the user's session, so this never fails: an error
/// becomes a `systemMessage` the user sees, and the caller exits 0. Exit 2
/// would block the prompt and any other code is only visible in debug output.
pub fn run_hook(
    mut input: impl Read,
    claude: ClaudeProcess,
    jot: impl FnOnce() -> Result<Jot>,
) -> Option<Output> {
    let mut payload = String::new();
    let outcome = input
        .read_to_string(&mut payload)
        .context("reading the hook payload")
        .and_then(|_| Event::parse(&payload).context("parsing the hook payload"))
        .and_then(|event| match event {
            Event::Other => Ok(None),
            event => jot()?.hook(claude, event),
        });
    outcome.unwrap_or_else(|err| Some(Output::message(format!("jot: {err:#}"))))
}

/// The folder a session runs in, as the store keys it: resolved through
/// symlinks (macOS reports `/tmp` as `/private/tmp`), or as given when it
/// cannot be resolved.
fn worktree_key(cwd: &Path) -> PathBuf {
    fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_owned())
}

#[cfg(test)]
mod tests {
    use jot_proto::{BriefId, Level, StartTime};

    use super::*;

    const NOW: u64 = 1_800_000_000;
    const OTHER_PID: u32 = 4343;
    const OTHER_STARTED: StartTime = StartTime::new(1_700_000_000_000_000);
    const DROPPED_ID: &str = "old123";
    const NEW_ID: &str = "new123";

    fn id(id: &str) -> BriefId {
        id.parse().unwrap()
    }

    fn brief(id_text: &str) -> Brief {
        Brief {
            id: id(id_text),
            worktree: PathBuf::from("/work/a"),
            pid: OTHER_PID,
            session_id: "session-a".to_owned(),
            level: Level::Mid,
            created: NOW,
            text: "text".to_owned(),
        }
    }

    fn pointer_to(id_text: &str) -> Waiting {
        Waiting {
            id: id(id_text),
            process_started: OTHER_STARTED,
            created: NOW,
        }
    }

    /// Another process saves a new brief after `jot drop` read the store and
    /// before it applied the plan: its new pointer survives the drop.
    #[test]
    fn drop_keeps_a_pointer_rewritten_between_plan_and_apply() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let jot = Jot::new(Store::new(dir.path()), Clock::Fixed(NOW));
        store.write(&id(DROPPED_ID), &brief(DROPPED_ID)).unwrap();
        store.write(&OTHER_PID, &pointer_to(DROPPED_ID)).unwrap();

        let effects = command::discard(DROPPED_ID, &jot.records().unwrap(), NOW).unwrap();
        store.write(&id(NEW_ID), &brief(NEW_ID)).unwrap();
        store.write(&OTHER_PID, &pointer_to(NEW_ID)).unwrap();
        jot.apply(&effects).unwrap();

        let pointers = store.list::<Waiting>().unwrap();
        let [pointer] = pointers.as_slice() else {
            panic!("expected one pointer, got {pointers:?}");
        };
        assert_eq!(pointer.record, Ok(pointer_to(NEW_ID)));
        let briefs = store.list::<Brief>().unwrap();
        assert_eq!(
            briefs.iter().map(|stored| &stored.id).collect::<Vec<_>>(),
            [&id(NEW_ID)]
        );
    }
}
