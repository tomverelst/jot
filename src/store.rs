//! Brief storage: briefs listed by worktree, waiting per Claude pid, 48h expiry.
//!
//! Layout under the root (`~/.claude/jot` unless `JOT_DIR` says otherwise):
//!
//! ```text
//! briefs/<id>.json    one brief: its text plus worktree, pid, session, level, time
//! waiting/<pid>.json  the brief the next `/clear` in Claude process <pid> loads
//! pending/<pid>.json  a `/jot` turn in flight in Claude process <pid>
//! ```
//!
//! Briefs are flat and carry their worktree, so `jot ls` filters by folder and
//! `/jot load <id>` works across processes. The Claude pid keys the waiting and
//! pending files because `/clear` keeps the process but starts a new session
//! id. Every write goes to a temporary file first and is renamed into place, so
//! a hook never reads half a file. Anything older than
//! [`EXPIRY`](crate::brief::EXPIRY) is ignored and removed by [`Store::prune`].
//!
//! This is the edge of the hook core: [`Store::load`] reads the state a
//! [`Lookup`] asks for and [`Store::apply`] carries out a plan's [`Effect`]s.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::brief::{Brief, Turn, Waiting, is_expired};
use crate::hook::{Effect, Lookup, Pending, State};

/// Environment variable that overrides the store root, for tests and trials.
pub(crate) const ROOT_ENV: &str = "JOT_DIR";

/// Length of a brief id, in base-36 digits.
const ID_LEN: usize = 6;

/// How many ids [`Store::fresh_id`] tries before it gives up.
const ID_ATTEMPTS: u32 = 64;

/// The brief store under one root directory.
#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    /// A store rooted at `root`. Nothing is created until the first write.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// `$JOT_DIR` if set, else `~/.claude/jot`.
    ///
    /// # Errors
    ///
    /// When neither is set.
    pub(crate) fn default_root() -> Result<PathBuf> {
        if let Some(dir) = std::env::var_os(ROOT_ENV).filter(|dir| !dir.is_empty()) {
            return Ok(PathBuf::from(dir));
        }
        let home = std::env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .context("HOME is not set, so the brief store has no place")?;
        Ok(Path::new(&home).join(".claude").join("jot"))
    }

    /// Read what `lookup` asks for about Claude process `pid`, as stored:
    /// expired records included, since the core decides what has expired.
    pub(crate) fn load(&self, pid: u32, lookup: &Lookup, now: u64) -> Result<State> {
        let mut state = State::default();
        match lookup {
            Lookup::Nothing => {}
            Lookup::PendingTurn => {
                if let Some(turn) = read_json::<Turn>(&self.pending_path(pid))? {
                    let brief_id = self.fresh_id(pid, now)?;
                    state.pending = Some(Pending { turn, brief_id });
                }
            }
            Lookup::Waiting => state.waiting = read_json(&self.waiting_path(pid))?,
            Lookup::WaitingBrief => {
                state.waiting = read_json::<Waiting>(&self.waiting_path(pid))?;
                if let Some(waiting) = &state.waiting {
                    state.brief = read_json(&self.brief_path(&waiting.id)?)?;
                }
            }
            Lookup::Brief(id) => state.brief = read_json(&self.brief_path(id)?)?,
        }
        Ok(state)
    }

    /// Apply a plan's effects for Claude process `pid`, in order.
    pub(crate) fn apply(&self, pid: u32, effects: &[Effect]) -> Result<()> {
        for effect in effects {
            match effect {
                Effect::BeginTurn(turn) => write_json(&self.pending_path(pid), turn)?,
                Effect::FinishTurn => {
                    remove(&self.pending_path(pid))?;
                }
                Effect::SaveBrief(brief) => write_json(&self.brief_path(&brief.id)?, brief)?,
                Effect::SetWaiting(waiting) => write_json(&self.waiting_path(pid), waiting)?,
                Effect::ClearWaiting => {
                    remove(&self.waiting_path(pid))?;
                }
                Effect::RemoveBrief(id) => {
                    remove(&self.brief_path(id)?)?;
                }
            }
        }
        Ok(())
    }

    /// The ids of every brief some Claude process will load on `/clear`.
    pub(crate) fn waiting_ids(&self, now: u64) -> Result<HashSet<String>> {
        Ok(self
            .entries::<Waiting>("waiting")?
            .into_iter()
            .filter(|waiting| !is_expired(waiting.created, now))
            .map(|waiting| waiting.id)
            .collect())
    }

    /// The brief with this id, unless it is missing or expired.
    pub(crate) fn get(&self, id: &str, now: u64) -> Result<Option<Brief>> {
        Ok(read_json::<Brief>(&self.brief_path(id)?)?
            .filter(|brief| !is_expired(brief.created, now)))
    }

    /// The unexpired briefs written in `worktree`, newest first.
    pub(crate) fn list(&self, worktree: &Path, now: u64) -> Result<Vec<Brief>> {
        let mut briefs: Vec<Brief> = self
            .entries::<Brief>("briefs")?
            .into_iter()
            .filter(|brief| brief.worktree == worktree && !is_expired(brief.created, now))
            .collect();
        briefs.sort_by(|a, b| b.created.cmp(&a.created).then_with(|| a.id.cmp(&b.id)));
        Ok(briefs)
    }

    /// Delete the brief with this id. Returns whether it existed.
    pub(crate) fn remove(&self, id: &str) -> Result<bool> {
        remove(&self.brief_path(id)?)
    }

    /// Delete every expired brief, waiting pointer and pending turn, plus any
    /// file that does not parse. A brief another process is waiting on stays
    /// until it expires itself.
    pub(crate) fn prune(&self, now: u64) -> Result<()> {
        self.prune_dir::<Brief>("briefs", now, |brief| brief.created)?;
        self.prune_dir::<Waiting>("waiting", now, |waiting| waiting.created)?;
        self.prune_dir::<Turn>("pending", now, |turn| turn.created)
    }

    fn prune_dir<T: DeserializeOwned>(
        &self,
        dir: &str,
        now: u64,
        created: impl Fn(&T) -> u64,
    ) -> Result<()> {
        for path in json_files(&self.root.join(dir))? {
            let keep = match read_json::<T>(&path) {
                Ok(Some(entry)) => !is_expired(created(&entry), now),
                Ok(None) => continue,
                Err(_) => false,
            };
            if !keep {
                remove(&path)?;
            }
        }
        Ok(())
    }

    /// Every readable entry in a subdirectory; unreadable ones are skipped,
    /// so one corrupt file never hides the rest.
    fn entries<T: DeserializeOwned>(&self, dir: &str) -> Result<Vec<T>> {
        Ok(json_files(&self.root.join(dir))?
            .into_iter()
            .filter_map(|path| read_json::<T>(&path).ok().flatten())
            .collect())
    }

    /// An id no brief has yet.
    fn fresh_id(&self, pid: u32, now: u64) -> Result<String> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.subsec_nanos());
        for attempt in 0..ID_ATTEMPTS {
            let id = brief_id(&[now, u64::from(nanos), u64::from(pid), u64::from(attempt)]);
            if !self.brief_path(&id)?.exists() {
                return Ok(id);
            }
        }
        bail!("could not find a free brief id in {}", self.root.display())
    }

    fn brief_path(&self, id: &str) -> Result<PathBuf> {
        if !is_valid_id(id) {
            bail!("`{id}` is not a brief id; `jot ls` lists them");
        }
        Ok(self.root.join("briefs").join(format!("{id}.json")))
    }

    fn waiting_path(&self, pid: u32) -> PathBuf {
        self.root.join("waiting").join(format!("{pid}.json"))
    }

    fn pending_path(&self, pid: u32) -> PathBuf {
        self.root.join("pending").join(format!("{pid}.json"))
    }
}

/// The folder a session runs in, as the store keys it: resolved through
/// symlinks (macOS reports `/tmp` as `/private/tmp`), or as given when it
/// cannot be resolved.
pub(crate) fn worktree_key(cwd: &Path) -> PathBuf {
    fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_owned())
}

/// Ids are lowercase base-36 only, so a typed id can never name a path
/// outside `briefs/`.
fn is_valid_id(id: &str) -> bool {
    (1..=16).contains(&id.len())
        && id
            .chars()
            .all(|c| c.is_ascii_digit() || c.is_ascii_lowercase())
}

/// FNV-1a over the seeds, as [`ID_LEN`] base-36 digits.
fn brief_id(seeds: &[u64]) -> String {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;
    let mut hash = OFFSET;
    for byte in seeds.iter().flat_map(|seed| seed.to_le_bytes()) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(PRIME);
    }
    let mut id = String::with_capacity(ID_LEN);
    for _ in 0..ID_LEN {
        let digit = u32::try_from(hash % 36).unwrap_or(0);
        id.push(char::from_digit(digit, 36).unwrap_or('0'));
        hash /= 36;
    }
    id
}

fn json_files(dir: &Path) -> Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err).with_context(|| format!("listing {}", dir.display())),
    };
    let mut files = Vec::new();
    for entry in entries {
        let path = entry
            .with_context(|| format!("listing {}", dir.display()))?
            .path();
        if path.extension() == Some(OsStr::new("json")) {
            files.push(path);
        }
    }
    Ok(files)
}

/// The parsed file, or `None` when it does not exist.
fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err).with_context(|| format!("reading {}", path.display())),
    };
    serde_json::from_str(&text)
        .map(Some)
        .with_context(|| format!("parsing {}", path.display()))
}

/// Write to a sibling temporary file, then rename it over `path`.
fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let dir = path
        .parent()
        .with_context(|| format!("{} has no parent directory", path.display()))?;
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let text = serde_json::to_string_pretty(value)?;
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
    fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))
}

/// Delete a file. Returns whether it existed.
fn remove(path: &Path) -> Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err).with_context(|| format!("removing {}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::level::Level;

    const PID: u32 = 4242;
    const OTHER_PID: u32 = 4343;
    const NOW: u64 = 1_800_000_000;
    const HOUR: u64 = 60 * 60;
    const WORKTREE: &str = "/work/a";
    const OTHER_WORKTREE: &str = "/work/b";

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        (dir, store)
    }

    /// Save a brief under a fresh id, as a `Stop` plan does.
    fn save(store: &Store, worktree: &str, text: &str, created: u64) -> Brief {
        let brief = Brief {
            id: store.fresh_id(PID, created).unwrap(),
            worktree: PathBuf::from(worktree),
            pid: PID,
            session_id: "session-a".to_owned(),
            level: Level::Mid,
            created,
            text: text.to_owned(),
        };
        store
            .apply(PID, &[Effect::SaveBrief(brief.clone())])
            .unwrap();
        brief
    }

    fn turn(prompt_id: &str, created: u64) -> Turn {
        Turn {
            prompt_id: prompt_id.to_owned(),
            session_id: "session-a".to_owned(),
            worktree: PathBuf::from(WORKTREE),
            level: Level::Light,
            created,
        }
    }

    fn set_waiting(brief: &Brief, created: u64) -> Effect {
        Effect::SetWaiting(Waiting {
            id: brief.id.clone(),
            created,
        })
    }

    #[test]
    fn saved_brief_reads_back_by_id() {
        let (_dir, store) = store();
        let brief = save(&store, WORKTREE, "the brief", NOW);
        assert_eq!(brief.id.len(), ID_LEN);
        assert!(is_valid_id(&brief.id));
        assert_eq!(store.get(&brief.id, NOW).unwrap(), Some(brief));
    }

    #[test]
    fn brief_expires_after_48_hours() {
        let (_dir, store) = store();
        let brief = save(&store, WORKTREE, "old", NOW);
        assert!(store.get(&brief.id, NOW + 47 * HOUR).unwrap().is_some());
        assert_eq!(store.get(&brief.id, NOW + 48 * HOUR).unwrap(), None);
    }

    #[test]
    fn list_holds_only_this_worktree_newest_first() {
        let (_dir, store) = store();
        let older = save(&store, WORKTREE, "older", NOW);
        let newer = save(&store, WORKTREE, "newer", NOW + 10);
        save(&store, OTHER_WORKTREE, "elsewhere", NOW);
        let ids: Vec<String> = store
            .list(Path::new(WORKTREE), NOW + 20)
            .unwrap()
            .into_iter()
            .map(|brief| brief.id)
            .collect();
        assert_eq!(ids, [newer.id, older.id]);
    }

    #[test]
    fn nothing_to_look_up_touches_nothing() {
        let (dir, store) = store();
        assert_eq!(
            store.load(PID, &Lookup::Nothing, NOW).unwrap(),
            State::default()
        );
        store.apply(PID, &[]).unwrap();
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn waiting_brief_loads_for_the_same_pid_until_cleared() {
        let (_dir, store) = store();
        let brief = save(&store, WORKTREE, "text", NOW);
        store.apply(PID, &[set_waiting(&brief, NOW)]).unwrap();
        assert_eq!(
            store.waiting_ids(NOW).unwrap(),
            HashSet::from([brief.id.clone()])
        );

        assert_eq!(
            store.load(OTHER_PID, &Lookup::WaitingBrief, NOW).unwrap(),
            State::default()
        );
        let state = store.load(PID, &Lookup::WaitingBrief, NOW).unwrap();
        assert_eq!(
            state.waiting.map(|waiting| waiting.id),
            Some(brief.id.clone())
        );
        assert_eq!(state.brief, Some(brief.clone()));

        store.apply(PID, &[Effect::ClearWaiting]).unwrap();
        assert_eq!(
            store.load(PID, &Lookup::WaitingBrief, NOW).unwrap(),
            State::default()
        );
        assert!(
            store.get(&brief.id, NOW).unwrap().is_some(),
            "the brief stays for `jot ls`"
        );
    }

    #[test]
    fn dropping_the_waiting_brief_deletes_it() {
        let (_dir, store) = store();
        let brief = save(&store, WORKTREE, "text", NOW);
        store.apply(PID, &[set_waiting(&brief, NOW)]).unwrap();
        let state = store.load(PID, &Lookup::Waiting, NOW).unwrap();
        assert_eq!(
            state.waiting.map(|waiting| waiting.id),
            Some(brief.id.clone())
        );
        assert_eq!(state.brief, None, "only the pointer is read");

        store
            .apply(
                PID,
                &[Effect::ClearWaiting, Effect::RemoveBrief(brief.id.clone())],
            )
            .unwrap();
        assert_eq!(store.get(&brief.id, NOW).unwrap(), None);
        assert_eq!(
            store.load(PID, &Lookup::Waiting, NOW).unwrap(),
            State::default()
        );
    }

    #[test]
    fn pending_turn_loads_with_a_free_brief_id_until_finished() {
        let (_dir, store) = store();
        assert_eq!(
            store.load(PID, &Lookup::PendingTurn, NOW).unwrap(),
            State::default(),
            "no turn, no id"
        );
        store
            .apply(PID, &[Effect::BeginTurn(turn("prompt-1", NOW))])
            .unwrap();
        let pending = store
            .load(PID, &Lookup::PendingTurn, NOW)
            .unwrap()
            .pending
            .unwrap();
        assert_eq!(pending.turn, turn("prompt-1", NOW));
        assert!(is_valid_id(&pending.brief_id));
        assert!(!store.brief_path(&pending.brief_id).unwrap().exists());
        assert_eq!(
            store.load(OTHER_PID, &Lookup::PendingTurn, NOW).unwrap(),
            State::default()
        );

        store.apply(PID, &[Effect::FinishTurn]).unwrap();
        assert!(!store.pending_path(PID).exists());
        assert_eq!(
            store.load(PID, &Lookup::PendingTurn, NOW).unwrap(),
            State::default()
        );
    }

    #[test]
    fn load_returns_expired_records_for_the_core_to_judge() {
        let (_dir, store) = store();
        let brief = save(&store, WORKTREE, "old", NOW);
        store
            .apply(
                PID,
                &[
                    set_waiting(&brief, NOW),
                    Effect::BeginTurn(turn("prompt-1", NOW)),
                ],
            )
            .unwrap();
        let later = NOW + 48 * HOUR;
        let by_id = store.load(PID, &Lookup::Brief(brief.id.clone()), later);
        assert_eq!(by_id.unwrap().brief, Some(brief));
        let waiting = store.load(PID, &Lookup::WaitingBrief, later).unwrap();
        assert!(waiting.waiting.is_some());
        let pending = store.load(PID, &Lookup::PendingTurn, later).unwrap();
        assert!(pending.pending.is_some());
    }

    #[test]
    fn ids_that_could_escape_the_store_are_rejected() {
        let (_dir, store) = store();
        for id in ["../secrets", "a/b", "", "ABC", "x.json"] {
            assert!(store.get(id, NOW).is_err(), "{id:?} was accepted");
            assert!(store.remove(id).is_err(), "{id:?} was accepted");
            let lookup = Lookup::Brief(id.to_owned());
            assert!(
                store.load(PID, &lookup, NOW).is_err(),
                "{id:?} was accepted"
            );
        }
    }

    #[test]
    fn prune_removes_expired_and_corrupt_files_only() {
        let (dir, store) = store();
        let old = save(&store, WORKTREE, "old", NOW);
        let fresh = save(&store, WORKTREE, "fresh", NOW + 47 * HOUR);
        store.apply(PID, &[set_waiting(&old, NOW)]).unwrap();
        let fresh_waiting_pid = PID + 1;
        store
            .apply(fresh_waiting_pid, &[set_waiting(&fresh, NOW + 47 * HOUR)])
            .unwrap();
        store
            .apply(OTHER_PID, &[Effect::BeginTurn(turn("interrupted", NOW))])
            .unwrap();
        let fresh_turn_pid = OTHER_PID + 1;
        let fresh_turn = turn("in-flight", NOW + 47 * HOUR);
        store
            .apply(fresh_turn_pid, &[Effect::BeginTurn(fresh_turn)])
            .unwrap();
        fs::write(dir.path().join("briefs/garbage.json"), "{not json").unwrap();
        fs::write(dir.path().join("pending/9.json"), "{not json").unwrap();

        store.prune(NOW + 48 * HOUR).unwrap();

        assert!(!store.brief_path(&old.id).unwrap().exists());
        assert!(store.brief_path(&fresh.id).unwrap().exists());
        assert!(!store.waiting_path(PID).exists());
        assert!(!store.pending_path(OTHER_PID).exists());
        assert!(!dir.path().join("briefs/garbage.json").exists());
        assert!(!dir.path().join("pending/9.json").exists());
        assert!(
            store.waiting_path(fresh_waiting_pid).exists(),
            "a fresh waiting pointer stays"
        );
        assert!(
            store.pending_path(fresh_turn_pid).exists(),
            "a fresh pending turn stays"
        );
    }

    #[test]
    fn a_corrupt_brief_does_not_hide_the_others() {
        let (dir, store) = store();
        let brief = save(&store, WORKTREE, "fine", NOW);
        fs::write(dir.path().join("briefs/zzzzzz.json"), "{not json").unwrap();
        assert_eq!(store.list(Path::new(WORKTREE), NOW).unwrap(), [brief]);
    }

    #[test]
    fn empty_store_reads_as_empty() {
        let (_dir, store) = store();
        assert_eq!(store.list(Path::new(WORKTREE), NOW).unwrap(), []);
        assert!(store.waiting_ids(NOW).unwrap().is_empty());
        store.prune(NOW).unwrap();
    }

    #[test]
    fn brief_ids_differ_by_seed() {
        assert_ne!(brief_id(&[1, 2]), brief_id(&[1, 3]));
        assert_eq!(brief_id(&[1, 2]), brief_id(&[1, 2]));
    }
}
