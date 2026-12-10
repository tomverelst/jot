//! `jot`'s store: each record a JSON file under one root folder.
//!
//! ```text
//! briefs/<id>.json    Kind::Brief, by brief id
//! pending/<pid>.json  Kind::Pending, by Claude Code pid
//! waiting/<pid>.json  Kind::Waiting, by Claude Code pid
//! warned/<pid>.json   Kind::VersionWarning, by Claude Code pid
//! ```
//!
//! What each record holds, who writes, reads and deletes it, and when it expires are described once, in the module doc of `crates/jot_proto/src/record.rs`.
//!
//! This is the file adapter only. It lists, writes and removes the records
//! `jot_proto` defines, by their kind and id; what has expired, what a
//! corrupt record means and which ids are valid are `jot_proto`'s calls.
//! Every write goes to a temporary file first and is renamed into place, so
//! a reader never sees half a record.

use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use jot_proto::{Kind, Record, Stored};

/// The extension of a record file.
const EXTENSION: &str = "json";

/// The records under one root folder.
#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    /// A store rooted at `root`. Nothing is created until the first write.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Every record of this kind, in no particular order. A file whose name
    /// is not an id is not a record and is left out; a record that cannot be
    /// read or parsed is listed with why.
    ///
    /// # Errors
    ///
    /// When the folder cannot be listed.
    pub fn list<R: Record>(&self) -> Result<Vec<Stored<R>>> {
        let dir = self.dir::<R>();
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(err).with_context(|| format!("listing {}", dir.display())),
        };
        let mut records = Vec::new();
        for entry in entries {
            let path = entry
                .with_context(|| format!("listing {}", dir.display()))?
                .path();
            if path.extension() != Some(OsStr::new(EXTENSION)) {
                continue;
            }
            let Some(id) = path
                .file_stem()
                .and_then(OsStr::to_str)
                .and_then(|stem| stem.parse::<R::Id>().ok())
            else {
                continue;
            };
            match read_json::<R>(&path) {
                // Removed since the folder was listed.
                Ok(None) => {}
                Ok(Some(record)) => records.push(Stored {
                    id,
                    record: Ok(record),
                }),
                Err(err) => records.push(Stored {
                    id,
                    record: Err(format!("{err:#}")),
                }),
            }
        }
        Ok(records)
    }

    /// Write the record under this id, replacing any there.
    ///
    /// # Errors
    ///
    /// When the folder or the file cannot be written.
    pub fn write<R: Record>(&self, id: &R::Id, record: &R) -> Result<()> {
        write_json(&self.path::<R>(id), record)
    }

    /// Delete the record with this id. Returns whether it existed.
    ///
    /// # Errors
    ///
    /// When the file exists but cannot be removed.
    pub fn remove<R: Record>(&self, id: &R::Id) -> Result<bool> {
        let path = self.path::<R>(id);
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
            Err(err) => Err(err).with_context(|| format!("removing {}", path.display())),
        }
    }

    /// Delete the record with this id only if, read again now, it is
    /// readable and `still` holds for it. Returns whether it was removed. A
    /// missing record, or one that cannot be read or parsed, is left alone
    /// for a prune. There is no lock: a write that lands between this read
    /// and the removal is still lost.
    ///
    /// # Errors
    ///
    /// When the file was read and matches but cannot be removed.
    pub fn remove_if<R: Record>(&self, id: &R::Id, still: impl FnOnce(&R) -> bool) -> Result<bool> {
        let path = self.path::<R>(id);
        let Ok(text) = fs::read_to_string(&path) else {
            return Ok(false);
        };
        match serde_json::from_str::<R>(&text) {
            Ok(record) if still(&record) => self.remove::<R>(id),
            Ok(_) | Err(_) => Ok(false),
        }
    }

    fn dir<R: Record>(&self) -> PathBuf {
        self.root.join(match R::KIND {
            Kind::Brief => "briefs",
            Kind::Waiting => "waiting",
            Kind::Pending => "pending",
            Kind::VersionWarning => "warned",
        })
    }

    fn path<R: Record>(&self, id: &R::Id) -> PathBuf {
        self.dir::<R>().join(format!("{id}.{EXTENSION}"))
    }
}

/// The parsed file, or `None` when it does not exist.
fn read_json<R: Record>(path: &Path) -> Result<Option<R>> {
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
fn write_json<R: Record>(path: &Path, record: &R) -> Result<()> {
    let dir = path
        .parent()
        .with_context(|| format!("{} has no parent directory", path.display()))?;
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let text = serde_json::to_string_pretty(record)?;
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
    fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use jot_proto::{Brief, BriefId, Level, StartTime, Turn, VersionWarning, Waiting};

    use super::*;

    const PID: u32 = 4242;
    const OTHER_PID: u32 = 4343;
    const STARTED: StartTime = StartTime::new(1_700_000_000_000_000);
    const NOW: u64 = 1_800_000_000;
    const BRIEF_ID: &str = "abc123";
    const OTHER_BRIEF_ID: &str = "def456";

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        (dir, store)
    }

    fn id(id: &str) -> BriefId {
        id.parse().unwrap()
    }

    fn brief(id_text: &str) -> Brief {
        Brief {
            id: id(id_text),
            worktree: PathBuf::from("/work/a"),
            pid: PID,
            session_id: "session-a".to_owned(),
            level: Level::Mid,
            created: NOW,
            text: "the brief".to_owned(),
        }
    }

    fn turn() -> Turn {
        Turn {
            prompt_id: "prompt-1".to_owned(),
            session_id: "session-a".to_owned(),
            worktree: PathBuf::from("/work/a"),
            level: Level::Light,
            created: NOW,
        }
    }

    fn waiting() -> Waiting {
        Waiting {
            id: id(BRIEF_ID),
            process_started: STARTED,
            created: NOW,
        }
    }

    /// Whether a pointer points at `brief`.
    fn points_at(brief: &str) -> impl Fn(&Waiting) -> bool {
        let brief = id(brief);
        move |waiting| waiting.points_at(&brief)
    }

    /// The records of one kind, ordered by id.
    fn listed<R: Record>(store: &Store) -> Vec<Stored<R>>
    where
        R::Id: Ord,
    {
        let mut records = store.list::<R>().unwrap();
        records.sort_by(|a, b| a.id.cmp(&b.id));
        records
    }

    #[test]
    fn records_list_back_by_kind_and_id() {
        let (_dir, store) = store();
        let saved = brief(BRIEF_ID);
        store.write(&saved.id, &saved).unwrap();
        store.write(&PID, &waiting()).unwrap();
        store.write(&PID, &turn()).unwrap();
        store.write(&OTHER_PID, &turn()).unwrap();

        assert_eq!(
            listed::<Brief>(&store),
            [Stored {
                id: saved.id.clone(),
                record: Ok(saved),
            }]
        );
        assert_eq!(
            listed::<Waiting>(&store),
            [Stored {
                id: PID,
                record: Ok(waiting()),
            }]
        );
        assert_eq!(
            listed::<Turn>(&store),
            [PID, OTHER_PID].map(|pid| Stored {
                id: pid,
                record: Ok(turn()),
            })
        );
    }

    #[test]
    fn records_land_in_their_kinds_folder() {
        let (dir, store) = store();
        let saved = brief(BRIEF_ID);
        store.write(&saved.id, &saved).unwrap();
        store.write(&PID, &waiting()).unwrap();
        store.write(&PID, &turn()).unwrap();
        let warning = VersionWarning {
            session_id: "session-a".to_owned(),
            binary: "0.1.0".to_owned(),
            plugin: "0.2.0".to_owned(),
            created: NOW,
        };
        store.write(&PID, &warning).unwrap();
        for file in [
            format!("briefs/{BRIEF_ID}.json"),
            format!("waiting/{PID}.json"),
            format!("pending/{PID}.json"),
            format!("warned/{PID}.json"),
        ] {
            assert!(dir.path().join(&file).is_file(), "{file}");
        }
    }

    #[test]
    fn write_replaces_and_leaves_no_temporary_file() {
        let (dir, store) = store();
        store.write(&PID, &turn()).unwrap();
        let later = Turn {
            prompt_id: "prompt-2".to_owned(),
            ..turn()
        };
        store.write(&PID, &later).unwrap();
        assert_eq!(
            listed::<Turn>(&store),
            [Stored {
                id: PID,
                record: Ok(later),
            }]
        );
        let files = fs::read_dir(dir.path().join("pending")).unwrap().count();
        assert_eq!(files, 1);
    }

    #[test]
    fn remove_says_whether_the_record_existed() {
        let (_dir, store) = store();
        store.write(&PID, &waiting()).unwrap();
        assert!(store.remove::<Waiting>(&PID).unwrap());
        assert_eq!(listed::<Waiting>(&store), []);
        assert!(!store.remove::<Waiting>(&PID).unwrap());
    }

    #[test]
    fn remove_if_removes_only_a_record_that_still_matches() {
        let (dir, store) = store();
        store.write(&PID, &waiting()).unwrap();
        assert!(!store.remove_if(&PID, points_at(OTHER_BRIEF_ID)).unwrap());
        assert_eq!(
            listed::<Waiting>(&store).len(),
            1,
            "a changed pointer stays"
        );
        assert!(store.remove_if(&PID, points_at(BRIEF_ID)).unwrap());
        assert_eq!(listed::<Waiting>(&store), []);
        assert!(
            !store.remove_if(&PID, points_at(BRIEF_ID)).unwrap(),
            "a missing pointer is no error"
        );
        let corrupt = dir.path().join("waiting").join(format!("{OTHER_PID}.json"));
        fs::write(&corrupt, "{").unwrap();
        assert!(!store.remove_if(&OTHER_PID, |_: &Waiting| true).unwrap());
        assert!(corrupt.exists(), "an unparsable pointer is left to a prune");
    }

    #[test]
    fn remove_if_leaves_a_record_it_cannot_read() {
        let (dir, store) = store();
        let unreadable = dir.path().join("waiting").join(format!("{PID}.json"));
        fs::create_dir_all(&unreadable).unwrap();
        assert!(!store.remove_if(&PID, |_: &Waiting| true).unwrap());
        assert!(unreadable.exists());
    }

    #[test]
    fn a_corrupt_record_lists_with_why() {
        let (dir, store) = store();
        let saved = brief(BRIEF_ID);
        store.write(&saved.id, &saved).unwrap();
        let corrupt = dir.path().join(format!("briefs/{OTHER_BRIEF_ID}.json"));
        fs::write(&corrupt, "{not json").unwrap();

        let listed = listed::<Brief>(&store);
        assert_eq!(
            listed.first(),
            Some(&Stored {
                id: saved.id.clone(),
                record: Ok(saved),
            })
        );
        let second = listed.get(1).unwrap();
        assert_eq!(second.id, id(OTHER_BRIEF_ID));
        let why = second.record.as_ref().unwrap_err();
        assert!(
            why.starts_with(&format!("parsing {}: ", corrupt.display())),
            "{why}"
        );
    }

    #[test]
    fn files_that_are_not_records_are_not_listed() {
        let (dir, store) = store();
        store.write(&PID, &turn()).unwrap();
        let pending = dir.path().join("pending");
        fs::write(pending.join("notes.txt"), "").unwrap();
        fs::write(pending.join("not-a-pid.json"), "{}").unwrap();
        fs::write(pending.join(format!("{OTHER_PID}.tmp-1")), "{}").unwrap();
        assert_eq!(
            store.list::<Turn>().unwrap(),
            [Stored {
                id: PID,
                record: Ok(turn()),
            }]
        );
    }

    #[test]
    fn an_empty_store_lists_empty_and_creates_nothing() {
        let (dir, store) = store();
        assert_eq!(store.list::<Brief>().unwrap(), []);
        assert_eq!(store.list::<Waiting>().unwrap(), []);
        assert_eq!(store.list::<Turn>().unwrap(), []);
        assert!(!store.remove::<Turn>(&PID).unwrap());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
