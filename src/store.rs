//! Brief storage, keyed by worktree and Claude pid, with a 48h expiry.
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
//! a hook never reads half a file. Anything older than [`EXPIRY`] is ignored
//! and removed by [`Store::prune`].

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::level::Level;

/// How long a brief, a waiting pointer or a pending turn lives.
pub const EXPIRY: Duration = Duration::from_secs(48 * 60 * 60);

/// Environment variable that overrides the store root, for tests and trials.
pub const ROOT_ENV: &str = "JOT_DIR";

/// Length of a brief id, in base-36 digits.
const ID_LEN: usize = 6;

/// A saved brief.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Brief {
    /// Short id the user types, as in `/jot load <id>`.
    pub id: String,
    /// The folder the session ran in.
    pub worktree: PathBuf,
    /// The Claude Code process that wrote it.
    pub pid: u32,
    /// The session that wrote it.
    pub session_id: String,
    /// The level it was written at.
    pub level: Level,
    /// When it was saved, in seconds since the Unix epoch.
    pub created: u64,
    /// The brief itself, in Markdown.
    pub text: String,
}

/// A brief before it is saved and given an id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    /// The folder the session ran in.
    pub worktree: PathBuf,
    /// The Claude Code process that wrote it.
    pub pid: u32,
    /// The session that wrote it.
    pub session_id: String,
    /// The level it was written at.
    pub level: Level,
    /// The brief itself, in Markdown.
    pub text: String,
}

/// A `/jot` turn in flight: set when the command expands, taken when the turn
/// stops, so only that turn's final message is saved as the brief.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Turn {
    /// The prompt the turn answers; the `Stop` payload carries the same id.
    pub prompt_id: String,
    /// The session the turn runs in.
    pub session_id: String,
    /// The folder the session runs in.
    pub worktree: PathBuf,
    /// The level the user asked for.
    pub level: Level,
    /// When the turn began, in seconds since the Unix epoch.
    pub created: u64,
}

/// Points a Claude process at the brief its next `/clear` loads.
#[derive(Debug, Serialize, Deserialize)]
struct Waiting {
    id: String,
    worktree: PathBuf,
    created: u64,
}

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
    pub fn default_root() -> Result<PathBuf> {
        if let Some(dir) = std::env::var_os(ROOT_ENV).filter(|dir| !dir.is_empty()) {
            return Ok(PathBuf::from(dir));
        }
        let home = std::env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .context("HOME is not set, so the brief store has no place")?;
        Ok(Path::new(&home).join(".claude").join("jot"))
    }

    /// Record that a `/jot` turn began in Claude process `pid`.
    pub fn begin_turn(&self, pid: u32, turn: &Turn) -> Result<()> {
        write_json(&self.pending_path(pid), turn)
    }

    /// End the `/jot` turn in flight in `pid`, if any, and return it when the
    /// stopping turn is that one (same prompt id) and it has not expired. Any
    /// other turn stopping means the `/jot` turn was interrupted, so the record
    /// goes either way and can never claim a later turn's message. A `Stop`
    /// without a prompt id matches nothing.
    pub fn finish_turn(&self, pid: u32, prompt_id: Option<&str>, now: u64) -> Result<Option<Turn>> {
        let path = self.pending_path(pid);
        let Some(turn) = read_json::<Turn>(&path)? else {
            return Ok(None);
        };
        remove(&path)?;
        let same_turn = prompt_id == Some(turn.prompt_id.as_str());
        Ok((same_turn && !expired(turn.created, now)).then_some(turn))
    }

    /// Save a brief under a fresh id.
    pub fn save(&self, draft: Draft, now: u64) -> Result<Brief> {
        let id = self.fresh_id(draft.pid, now)?;
        let brief = Brief {
            id,
            worktree: draft.worktree,
            pid: draft.pid,
            session_id: draft.session_id,
            level: draft.level,
            created: now,
            text: draft.text,
        };
        write_json(&self.brief_path(&brief.id)?, &brief)?;
        Ok(brief)
    }

    /// Make `brief` the one the next `/clear` in Claude process `pid` loads.
    /// `worktree` is the folder that process runs in.
    pub fn set_waiting(&self, pid: u32, worktree: &Path, brief: &Brief, now: u64) -> Result<()> {
        let waiting = Waiting {
            id: brief.id.clone(),
            worktree: worktree.to_owned(),
            created: now,
        };
        write_json(&self.waiting_path(pid), &waiting)
    }

    /// The brief waiting for `pid` in `worktree`, if any; removes the pointer,
    /// so one `/clear` loads it once. The brief itself stays for `jot ls`.
    pub fn take_waiting(&self, pid: u32, worktree: &Path, now: u64) -> Result<Option<Brief>> {
        let Some(waiting) = self.waiting(pid, worktree, now)? else {
            return Ok(None);
        };
        remove(&self.waiting_path(pid))?;
        self.get(&waiting.id, now)
    }

    /// Discard the brief waiting for `pid` in `worktree`: the pointer and the
    /// brief. Returns the id of the brief it pointed at, if there was one.
    pub fn drop_waiting(&self, pid: u32, worktree: &Path, now: u64) -> Result<Option<String>> {
        let Some(waiting) = self.waiting(pid, worktree, now)? else {
            return Ok(None);
        };
        remove(&self.waiting_path(pid))?;
        self.remove(&waiting.id)?;
        Ok(Some(waiting.id))
    }

    /// The ids of every brief some Claude process will load on `/clear`.
    pub fn waiting_ids(&self, now: u64) -> Result<HashSet<String>> {
        Ok(self
            .entries::<Waiting>("waiting")?
            .into_iter()
            .filter(|(_, waiting)| !expired(waiting.created, now))
            .map(|(_, waiting)| waiting.id)
            .collect())
    }

    /// The brief with this id, unless it is missing or expired.
    pub fn get(&self, id: &str, now: u64) -> Result<Option<Brief>> {
        Ok(read_json::<Brief>(&self.brief_path(id)?)?.filter(|brief| !expired(brief.created, now)))
    }

    /// The unexpired briefs written in `worktree`, newest first.
    pub fn list(&self, worktree: &Path, now: u64) -> Result<Vec<Brief>> {
        let mut briefs: Vec<Brief> = self
            .entries::<Brief>("briefs")?
            .into_iter()
            .map(|(_, brief)| brief)
            .filter(|brief| brief.worktree == worktree && !expired(brief.created, now))
            .collect();
        briefs.sort_by(|a, b| b.created.cmp(&a.created).then_with(|| a.id.cmp(&b.id)));
        Ok(briefs)
    }

    /// Delete the brief with this id. Returns whether it existed.
    pub fn remove(&self, id: &str) -> Result<bool> {
        remove(&self.brief_path(id)?)
    }

    /// Delete every expired brief, waiting pointer and pending turn, plus any
    /// file that does not parse. A brief another process is waiting on stays
    /// until it expires itself.
    pub fn prune(&self, now: u64) -> Result<()> {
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
                Ok(Some(entry)) => !expired(created(&entry), now),
                Ok(None) => continue,
                Err(_) => false,
            };
            if !keep {
                remove(&path)?;
            }
        }
        Ok(())
    }

    fn waiting(&self, pid: u32, worktree: &Path, now: u64) -> Result<Option<Waiting>> {
        Ok(read_json::<Waiting>(&self.waiting_path(pid))?
            .filter(|waiting| waiting.worktree == worktree && !expired(waiting.created, now)))
    }

    /// Every readable entry in a subdirectory; unreadable ones are skipped,
    /// so one corrupt file never hides the rest.
    fn entries<T: DeserializeOwned>(&self, dir: &str) -> Result<Vec<(PathBuf, T)>> {
        Ok(json_files(&self.root.join(dir))?
            .into_iter()
            .filter_map(|path| match read_json::<T>(&path) {
                Ok(Some(entry)) => Some((path, entry)),
                Ok(None) | Err(_) => None,
            })
            .collect())
    }

    fn fresh_id(&self, pid: u32, now: u64) -> Result<String> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.subsec_nanos());
        for attempt in 0..64_u32 {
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
pub fn worktree_key(cwd: &Path) -> PathBuf {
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

fn expired(created: u64, now: u64) -> bool {
    now.saturating_sub(created) >= EXPIRY.as_secs()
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

    const PID: u32 = 4242;
    const OTHER_PID: u32 = 4343;
    const NOW: u64 = 1_800_000_000;
    const HOUR: u64 = 60 * 60;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        (dir, store)
    }

    fn draft(worktree: &str, text: &str) -> Draft {
        Draft {
            worktree: PathBuf::from(worktree),
            pid: PID,
            session_id: "session-a".to_owned(),
            level: Level::Mid,
            text: text.to_owned(),
        }
    }

    fn turn(prompt_id: &str) -> Turn {
        Turn {
            prompt_id: prompt_id.to_owned(),
            session_id: "session-a".to_owned(),
            worktree: PathBuf::from("/work/a"),
            level: Level::Light,
            created: NOW,
        }
    }

    #[test]
    fn saved_brief_reads_back_by_id() {
        let (_dir, store) = store();
        let brief = store.save(draft("/work/a", "the brief"), NOW).unwrap();
        assert_eq!(brief.id.len(), ID_LEN);
        assert!(is_valid_id(&brief.id));
        assert_eq!(store.get(&brief.id, NOW).unwrap(), Some(brief));
    }

    #[test]
    fn brief_expires_after_48_hours() {
        let (_dir, store) = store();
        let brief = store.save(draft("/work/a", "old"), NOW).unwrap();
        assert!(store.get(&brief.id, NOW + 47 * HOUR).unwrap().is_some());
        assert_eq!(store.get(&brief.id, NOW + 48 * HOUR).unwrap(), None);
    }

    #[test]
    fn list_holds_only_this_worktree_newest_first() {
        let (_dir, store) = store();
        let older = store.save(draft("/work/a", "older"), NOW).unwrap();
        let newer = store.save(draft("/work/a", "newer"), NOW + 10).unwrap();
        store.save(draft("/work/b", "elsewhere"), NOW).unwrap();
        let ids: Vec<String> = store
            .list(Path::new("/work/a"), NOW + 20)
            .unwrap()
            .into_iter()
            .map(|brief| brief.id)
            .collect();
        assert_eq!(ids, [newer.id, older.id]);
    }

    #[test]
    fn waiting_brief_is_taken_once_by_the_same_pid_and_worktree() {
        let (_dir, store) = store();
        let worktree = Path::new("/work/a");
        let brief = store.save(draft("/work/a", "text"), NOW).unwrap();
        store.set_waiting(PID, worktree, &brief, NOW).unwrap();
        assert_eq!(
            store.waiting_ids(NOW).unwrap(),
            HashSet::from([brief.id.clone()])
        );

        assert_eq!(store.take_waiting(OTHER_PID, worktree, NOW).unwrap(), None);
        assert_eq!(
            store.take_waiting(PID, Path::new("/work/b"), NOW).unwrap(),
            None
        );
        assert_eq!(
            store.take_waiting(PID, worktree, NOW).unwrap(),
            Some(brief.clone())
        );
        assert_eq!(store.take_waiting(PID, worktree, NOW).unwrap(), None);
        assert!(
            store.get(&brief.id, NOW).unwrap().is_some(),
            "the brief stays for `jot ls`"
        );
    }

    #[test]
    fn dropping_the_waiting_brief_deletes_it() {
        let (_dir, store) = store();
        let worktree = Path::new("/work/a");
        let brief = store.save(draft("/work/a", "text"), NOW).unwrap();
        store.set_waiting(PID, worktree, &brief, NOW).unwrap();
        assert_eq!(
            store.drop_waiting(PID, worktree, NOW).unwrap(),
            Some(brief.id.clone())
        );
        assert_eq!(store.get(&brief.id, NOW).unwrap(), None);
        assert_eq!(store.drop_waiting(PID, worktree, NOW).unwrap(), None);
    }

    #[test]
    fn finish_turn_returns_the_turn_for_the_same_prompt_once() {
        let (_dir, store) = store();
        store.begin_turn(PID, &turn("prompt-1")).unwrap();
        assert_eq!(
            store.finish_turn(PID, Some("prompt-1"), NOW).unwrap(),
            Some(turn("prompt-1"))
        );
        assert_eq!(store.finish_turn(PID, Some("prompt-1"), NOW).unwrap(), None);
    }

    #[test]
    fn stale_pending_turn_never_claims_a_later_turn() {
        let (_dir, store) = store();
        store.begin_turn(PID, &turn("interrupted-jot")).unwrap();
        assert_eq!(
            store.finish_turn(PID, Some("ordinary-turn"), NOW).unwrap(),
            None
        );
        assert!(
            !store.pending_path(PID).exists(),
            "the first later Stop clears the stale record"
        );
        assert_eq!(
            store
                .finish_turn(PID, Some("interrupted-jot"), NOW)
                .unwrap(),
            None
        );
    }

    #[test]
    fn stop_without_a_prompt_id_matches_no_turn() {
        let (_dir, store) = store();
        store.begin_turn(PID, &turn("prompt-1")).unwrap();
        assert_eq!(store.finish_turn(PID, None, NOW).unwrap(), None);
    }

    #[test]
    fn expired_pending_turn_is_not_returned() {
        let (_dir, store) = store();
        store.begin_turn(PID, &turn("prompt-1")).unwrap();
        assert_eq!(
            store
                .finish_turn(PID, Some("prompt-1"), NOW + 48 * HOUR)
                .unwrap(),
            None
        );
    }

    #[test]
    fn ids_that_could_escape_the_store_are_rejected() {
        let (_dir, store) = store();
        for id in ["../secrets", "a/b", "", "ABC", "x.json"] {
            assert!(store.get(id, NOW).is_err(), "{id:?} was accepted");
            assert!(store.remove(id).is_err(), "{id:?} was accepted");
        }
    }

    #[test]
    fn prune_removes_expired_and_corrupt_files_only() {
        let (dir, store) = store();
        let old = store.save(draft("/work/a", "old"), NOW).unwrap();
        let fresh = store
            .save(draft("/work/a", "fresh"), NOW + 47 * HOUR)
            .unwrap();
        store
            .set_waiting(PID, Path::new("/work/a"), &old, NOW)
            .unwrap();
        let fresh_waiting_pid = PID + 1;
        store
            .set_waiting(
                fresh_waiting_pid,
                Path::new("/work/a"),
                &fresh,
                NOW + 47 * HOUR,
            )
            .unwrap();
        store.begin_turn(OTHER_PID, &turn("interrupted")).unwrap();
        let mut fresh_turn = turn("in-flight");
        fresh_turn.created = NOW + 47 * HOUR;
        let fresh_turn_pid = OTHER_PID + 1;
        store.begin_turn(fresh_turn_pid, &fresh_turn).unwrap();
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
        let brief = store.save(draft("/work/a", "fine"), NOW).unwrap();
        fs::write(dir.path().join("briefs/zzzzzz.json"), "{not json").unwrap();
        assert_eq!(store.list(Path::new("/work/a"), NOW).unwrap(), [brief]);
    }

    #[test]
    fn empty_store_reads_as_empty() {
        let (_dir, store) = store();
        assert_eq!(store.list(Path::new("/work/a"), NOW).unwrap(), []);
        assert!(store.waiting_ids(NOW).unwrap().is_empty());
        store.prune(NOW).unwrap();
    }

    #[test]
    fn brief_ids_differ_by_seed() {
        assert_ne!(brief_id(&[1, 2]), brief_id(&[1, 3]));
        assert_eq!(brief_id(&[1, 2]), brief_id(&[1, 2]));
    }
}
